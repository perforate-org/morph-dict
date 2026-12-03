//! The analyzer: a dictionary opened from a container, and a profile that decides which units
//! an index sees.

use crate::container::{self, ContainerEntry};
use crate::dict::Dictionary;
use crate::error::Error;
use crate::image::ByteImage;
use crate::lattice::{self, Lattice};
use crate::profile::{DictionaryProfile, Emission};
use crate::viterbi::{self, Morpheme};
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::fmt;

/// A dictionary and its unit-emission profile. Cloning shares the dictionary.
#[derive(Clone)]
pub struct Analyzer {
    dictionary: Arc<Dictionary>,
    profile: DictionaryProfile,
}

impl fmt::Debug for Analyzer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Analyzer")
            .field("profile", &self.profile)
            .finish_non_exhaustive()
    }
}

impl Analyzer {
    /// Checks a container's structure (magic, table, entry ranges) without opening it. Cheap:
    /// header and table reads only.
    ///
    /// # Errors
    ///
    /// [`Error::Container`] when the container is malformed.
    pub fn validate_container(container: &dyn ByteImage) -> Result<Vec<ContainerEntry>, Error> {
        container::validate(container)
    }

    /// Opens the dictionary in `container` with the residency split: the connection matrix, the
    /// character table, `unk.dic`'s index and `sys.dic`'s header, trie and word parameters are
    /// copied to the heap; `sys.dic`'s feature strings stay behind `container`, which the analyzer
    /// keeps a reference to.
    ///
    /// # Errors
    ///
    /// [`Error::Container`] for a malformed container or a missing image, [`Error::Dictionary`]
    /// for a malformed image.
    pub fn open(container: &Arc<dyn ByteImage>, profile: DictionaryProfile) -> Result<Self, Error> {
        let entries = container::validate(container.as_ref())?;
        let dictionary = Arc::new(Dictionary::open(container, &entries)?);
        Ok(Self {
            dictionary,
            profile,
        })
    }

    /// The analyzer's profile.
    #[must_use]
    pub const fn profile(&self) -> &DictionaryProfile {
        &self.profile
    }

    /// Segments `text` line by line: the morphemes of each line's minimum-cost path. Blank
    /// lines, and lines no path crosses, yield nothing.
    ///
    /// # Errors
    ///
    /// [`Error::LineTooLong`] for a line past [`DictionaryProfile::max_line_bytes`];
    /// [`Error::OutOfBounds`] when the dictionary cannot be read.
    pub fn morphemes(&self, text: &str) -> Result<Vec<Morpheme>, Error> {
        let mut out = Vec::new();
        self.for_each_morpheme(text, &mut Workspace::new(), |surface, feature| {
            out.push(Morpheme::new(String::from(surface), String::from(feature)));
        })?;
        Ok(out)
    }

    /// Calls `sink(surface, feature)` for each morpheme of each line's minimum-cost path, as
    /// [`Self::morphemes`] lists them, building every lattice in `workspace`.
    fn for_each_morpheme(
        &self,
        text: &str,
        workspace: &mut Workspace,
        mut sink: impl FnMut(&str, &str),
    ) -> Result<(), Error> {
        let Workspace {
            lattice,
            viterbi,
            feature,
        } = workspace;
        for line in text.lines().filter(|line| !line.trim().is_empty()) {
            let lattice = Lattice::build(line, &self.dictionary, &self.profile, lattice)?;
            let Some(path) = viterbi::best_path(&lattice, &self.dictionary, viterbi) else {
                continue;
            };
            for node in path
                .iter()
                .filter_map(|&index| lattice.nodes().get(usize::try_from(index).ok()?))
            {
                viterbi::feature_into(node, &self.dictionary, feature)?;
                // A feature that is not UTF-8 reads as empty.
                sink(
                    lattice.surface(node),
                    core::str::from_utf8(feature).unwrap_or_default(),
                );
            }
        }
        workspace.trim();
        Ok(())
    }

    /// The index units of `text`: for each morpheme whose part of speech the profile keeps, the
    /// forms its [`Emission`] names, in input order. The lemma is the profile's (the first
    /// morpheme of a decomposed entry, else the lemma column); one holding `*` or nothing falls
    /// back to the surface. Whitespace-only surfaces are skipped, which makes
    /// [`Emission::Lemma`] and [`Emission::Surface`] analysis idempotent over its own space-joined
    /// output.
    ///
    /// # Errors
    ///
    /// As [`Self::morphemes`].
    pub fn analyze(&self, text: &str) -> Result<Vec<String>, Error> {
        self.analyze_in(text, &mut Workspace::new())
    }

    /// [`Self::analyze`], building its lattices in `workspace`: a caller that analyzes many
    /// short texts (one script run at a time) and keeps one workspace allocates nothing per
    /// call but the units themselves.
    ///
    /// # Errors
    ///
    /// As [`Self::morphemes`].
    pub fn analyze_in(&self, text: &str, workspace: &mut Workspace) -> Result<Vec<String>, Error> {
        let mut units = Vec::new();
        self.for_each_morpheme(text, workspace, |surface, feature| {
            self.push_units(surface, feature, &mut units);
        })?;
        Ok(units)
    }

    fn push_units(&self, surface: &str, feature: &str, units: &mut Vec<String>) {
        if surface.trim().is_empty() {
            return;
        }
        let category = feature.split(',').next().unwrap_or("*");
        if self.profile.drops(category) {
            return;
        }
        let lemma = self.profile.lemma(feature);
        match (self.profile.emission(), lemma) {
            (Emission::Lemma, Some(lemma)) => units.push(String::from(lemma)),
            (Emission::LemmaAndSurface, Some(lemma)) => {
                units.push(String::from(lemma));
                if lemma != surface {
                    units.push(String::from(surface));
                }
            }
            (Emission::Lemma | Emission::LemmaAndSurface, None) | (Emission::Surface, _) => {
                units.push(String::from(surface));
            }
        }
    }
}

/// The buffers analysis builds its lattices in, kept between calls by [`Analyzer::analyze_in`].
///
/// Its contents between calls mean nothing; only its capacity is kept, and a line far longer
/// than usual gives its memory back when the call ends.
#[derive(Default)]
pub struct Workspace {
    lattice: lattice::Buffers,
    viterbi: viterbi::Buffers,
    feature: Vec<u8>,
}

impl Workspace {
    /// An empty workspace; it grows to the texts it is used for.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    fn trim(&mut self) {
        self.lattice.trim();
        self.viterbi.trim();
    }
}

impl fmt::Debug for Workspace {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Workspace").finish_non_exhaustive()
    }
}
