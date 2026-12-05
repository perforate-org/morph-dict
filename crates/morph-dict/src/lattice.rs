//! The lattice: every candidate segmentation of one line, as a DAG of word nodes.
//!
//! Nodes are stored flat, in the order they are built: BOS first, then the candidates starting
//! at each character in text order, EOS last. Each byte offset heads a list of the nodes that
//! end there (MeCab's `end_node_list`), so the nodes a node can follow are the ones ending at
//! its start. Candidates are the dictionary entries whose surface is a prefix of the rest of the
//! line, plus MeCab's unknown-word candidates (see [`Lattice::build`]).
//!
//! A node is a span of the line and its word parameters, with no owned data and no borrow, so
//! the storage outlives any one line: [`Buffers`] keeps it between lines and between calls, and
//! a lattice costs no allocation once the buffers have grown.

use crate::dict::{CharCategory, DictEntry, Dictionary};
use crate::error::Error;
use crate::profile::DictionaryProfile;
use alloc::vec::Vec;

/// The word id of nodes with no dictionary token (BOS, EOS, the fallback unknown node).
const NO_WORD: u32 = u32::MAX;

/// The end of a list of nodes.
const NO_NODE: u32 = u32::MAX;

/// The cost of the fallback unknown node, used when `unk.dic` has no entry for a class.
const FALLBACK_UNKNOWN_COST: i16 = 10_000;

/// The node capacity [`Buffers::trim`] keeps (2 MiB of nodes): enough for the paragraphs an
/// index sees, without pinning the memory of the longest line ever analyzed.
const RETAINED_NODES: usize = 1 << 16;

/// Where a node's feature string comes from.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Feature {
    /// Read from `sys.dic` by word id, and only for the chosen path.
    Dictionary,
    /// None: BOS, EOS and unknown-word entries.
    Empty,
    /// `未知語,` and the class name: the fallback unknown node.
    Fallback(CharCategory),
}

/// One candidate word: a span of the line and its word parameters.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Node {
    start: usize,
    len: usize,
    word_id: u32,
    left_id: u16,
    right_id: u16,
    wcost: i16,
    feature: Feature,
    /// The node built before this one that ends where this one ends, or [`NO_NODE`].
    earlier_same_end: u32,
}

impl Node {
    const fn boundary(position: usize) -> Self {
        Self {
            start: position,
            len: 0,
            word_id: NO_WORD,
            left_id: 0,
            right_id: 0,
            wcost: 0,
            feature: Feature::Empty,
            earlier_same_end: NO_NODE,
        }
    }

    /// The node for `entry` at byte `start` of `text`, when its span is not empty and lies on
    /// character boundaries inside `text`.
    fn from_entry(text: &str, start: usize, entry: &DictEntry, feature: Feature) -> Option<Self> {
        let end = start.checked_add(entry.length())?;
        let surface = text.get(start..end).filter(|surface| !surface.is_empty())?;
        Some(Self {
            start,
            len: surface.len(),
            word_id: entry.word_id(),
            left_id: entry.left_id(),
            right_id: entry.right_id(),
            wcost: entry.wcost(),
            feature,
            earlier_same_end: NO_NODE,
        })
    }

    /// The bytes of its line the node covers.
    pub(crate) const fn span(&self) -> core::ops::Range<usize> {
        self.start..self.end()
    }

    /// Its first byte.
    pub(crate) const fn start(&self) -> usize {
        self.start
    }

    /// One past its last byte.
    const fn end(&self) -> usize {
        self.start.saturating_add(self.len)
    }

    /// Its dictionary token, or [`u32::MAX`].
    pub(crate) const fn word_id(&self) -> u32 {
        self.word_id
    }

    /// Left context id.
    pub(crate) const fn left_id(&self) -> u16 {
        self.left_id
    }

    /// Right context id.
    pub(crate) const fn right_id(&self) -> u16 {
        self.right_id
    }

    /// Word cost.
    pub(crate) const fn wcost(&self) -> i16 {
        self.wcost
    }

    /// Where its feature string comes from.
    pub(crate) const fn feature(&self) -> Feature {
        self.feature
    }
}

/// Whether any node starts at a position yet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Found {
    Nothing,
    Entries,
}

impl Found {
    const fn or(self, other: Self) -> Self {
        match self {
            Self::Nothing => other,
            Self::Entries => Self::Entries,
        }
    }
}

/// The storage lattices are built in, kept between lines and calls.
#[derive(Debug, Default)]
pub(crate) struct Buffers {
    nodes: Vec<Node>,
    last_ending: Vec<u32>,
    scratch: Scratch,
}

impl Buffers {
    /// Gives back the memory of a line far longer than usual.
    pub(crate) fn trim(&mut self) {
        trim(&mut self.nodes, RETAINED_NODES);
        trim(&mut self.last_ending, RETAINED_NODES);
    }
}

/// Empties `buffer` and lowers its capacity to `max` when it has grown past it.
pub(crate) fn trim<T>(buffer: &mut Vec<T>, max: usize) {
    if buffer.capacity() > max {
        buffer.clear();
        buffer.shrink_to(max);
    }
}

/// Scratch buffers reused across positions.
#[derive(Debug, Default)]
struct Scratch {
    lookup: Vec<DictEntry>,
    unknown: Vec<DictEntry>,
    ends: Vec<usize>,
}

/// The lattice of one line, built in borrowed [`Buffers`].
#[derive(Debug)]
pub(crate) struct Lattice<'t, 'b> {
    text: &'t str,
    /// BOS, the candidates in build order, EOS.
    nodes: &'b [Node],
    /// For each byte offset `0..=len`, the last node built that ends there, or [`NO_NODE`].
    last_ending: &'b [u32],
}

/// The nodes ending at byte `end`, the last built first.
fn ending_at<'n>(
    nodes: &'n [Node],
    last_ending: &[u32],
    end: usize,
) -> impl Iterator<Item = (u32, &'n Node)> {
    let indexed = |index: u32| {
        let node = nodes.get(usize::try_from(index).ok()?)?;
        Some((index, node))
    };
    let last = last_ending.get(end).copied().unwrap_or(NO_NODE);
    core::iter::successors(indexed(last), move |&(_, node)| {
        indexed(node.earlier_same_end)
    })
}

/// One build: the line, the dictionary and the lattice under construction.
struct Builder<'t, 'd, 'b> {
    text: &'t str,
    dict: &'d Dictionary,
    profile: &'d DictionaryProfile,
    nodes: &'b mut Vec<Node>,
    last_ending: &'b mut Vec<u32>,
}

impl<'t, 'b> Lattice<'t, 'b> {
    /// Builds the lattice of `text` (one line) in `buffers`.
    ///
    /// At each character, the dictionary entries whose surface is a prefix of the rest of the
    /// line (bounded by [`DictionaryProfile::max_lookup_bytes`]) become nodes. Unknown-word
    /// candidates are added, as MeCab's tokenizer does, when there are no entries or when the
    /// character's class invokes them anyway. An entry with an empty surface never becomes a
    /// node.
    ///
    /// # Errors
    ///
    /// [`Error::LineTooLong`] past [`DictionaryProfile::max_line_bytes`].
    pub(crate) fn build(
        text: &'t str,
        dict: &Dictionary,
        profile: &DictionaryProfile,
        buffers: &'b mut Buffers,
    ) -> Result<Self, Error> {
        if text.len() > profile.max_line_bytes() {
            return Err(Error::LineTooLong {
                len: text.len(),
                max: profile.max_line_bytes(),
            });
        }
        let Buffers {
            nodes,
            last_ending,
            scratch,
        } = buffers;
        nodes.clear();
        last_ending.clear();
        last_ending.resize(text.len().saturating_add(1), NO_NODE);
        let mut builder = Builder {
            text,
            dict,
            profile,
            nodes,
            last_ending,
        };
        // BOS ends at offset 0, where the first candidates start.
        builder.push(Node::boundary(0));
        for (pos, c) in text.char_indices() {
            builder.add_position(pos, c, scratch);
        }
        // EOS follows the nodes ending at the line's end; nothing follows it.
        builder.nodes.push(Node::boundary(text.len()));
        Ok(Self {
            text,
            nodes: buffers.nodes.as_slice(),
            last_ending: buffers.last_ending.as_slice(),
        })
    }

    /// The nodes, BOS first and EOS last, the rest in build order.
    pub(crate) const fn nodes(&self) -> &'b [Node] {
        self.nodes
    }

    /// The nodes ending at byte `end`, as indices into [`Self::nodes`], the last built first.
    pub(crate) fn ending_at(&self, end: usize) -> impl Iterator<Item = (u32, &'b Node)> {
        ending_at(self.nodes, self.last_ending, end)
    }

    /// The text `node` spans.
    pub(crate) fn surface(&self, node: &Node) -> &'t str {
        self.text.get(node.start..node.end()).unwrap_or_default()
    }
}

impl Builder<'_, '_, '_> {
    /// Adds `node` and links it into the list of its end.
    fn push(&mut self, mut node: Node) {
        let (Ok(index), Some(last)) = (
            u32::try_from(self.nodes.len()),
            self.last_ending.get_mut(node.end()),
        ) else {
            return;
        };
        node.earlier_same_end = *last;
        *last = index;
        self.nodes.push(node);
    }

    /// The rest of the line from `pos`, cut at the first character boundary at or past
    /// `max_lookup_bytes`.
    fn lookup_key(&self, pos: usize) -> &str {
        let rest = self.text.get(pos..).unwrap_or_default();
        let mut bound = self.profile.max_lookup_bytes().min(rest.len());
        // At most three steps: `rest.len()` is a boundary.
        while !rest.is_char_boundary(bound) {
            bound = bound.saturating_add(1);
        }
        rest.get(..bound).unwrap_or(rest)
    }

    fn add_position(&mut self, pos: usize, c: char, scratch: &mut Scratch) {
        self.dict
            .lookup_into(self.lookup_key(pos), &mut scratch.lookup);
        for entry in &scratch.lookup {
            if let Some(node) = Node::from_entry(self.text, pos, entry, Feature::Dictionary) {
                self.push(node);
            }
        }
        let found = if scratch.lookup.is_empty() {
            Found::Nothing
        } else {
            Found::Entries
        };
        if found == Found::Nothing || self.dict.char_info(c).invokes() {
            self.add_unknown(pos, c, found, scratch);
        }
    }

    /// MeCab's unknown-word candidates at `pos` (`Tokenizer::lookup`): the whole run of its class
    /// when the class groups (bounded by `unk_max_group_bytes`), the runs of 1 to `length`
    /// characters, and the single character only when nothing else starts at `pos`. A class
    /// that groups with length 0 (numbers in ipadic and mecab-ko-dic) thus offers its run
    /// alone, so a number is not split into digits.
    fn add_unknown(&mut self, pos: usize, c: char, found: Found, scratch: &mut Scratch) {
        let Scratch {
            unknown: unk, ends, ..
        } = scratch;
        let info = self.dict.char_info(c);
        let category = info.category();
        let first_end = pos.saturating_add(c.len_utf8());
        let mut found = found;

        if info.groups() {
            let run_end = self.run_end(first_end, category, pos);
            self.dict
                .unknown_into(category, run_end.saturating_sub(pos), unk);
            found = found.or(self.add_unknown_entries(pos, unk));
        }

        // The ends of the runs of 1 to `length` characters of the class.
        ends.clear();
        ends.extend(
            core::iter::successors(Some(first_end), |&end| {
                self.next_of(end, category)
                    .map(|next| end.saturating_add(next.len_utf8()))
            })
            .take(usize::try_from(info.length()).unwrap_or(usize::MAX)),
        );
        for &end in ends.iter() {
            self.dict
                .unknown_into(category, end.saturating_sub(pos), unk);
            found = found.or(self.add_unknown_entries(pos, unk));
        }

        if found == Found::Nothing {
            self.dict.unknown_into(category, c.len_utf8(), unk);
            if unk.is_empty() {
                self.add_fallback(pos, first_end, category);
            } else {
                let _single = self.add_unknown_entries(pos, unk);
            }
        }
    }

    /// The character at `at` when it is of `category`.
    fn next_of(&self, at: usize, category: CharCategory) -> Option<char> {
        self.text
            .get(at..)
            .and_then(|rest| rest.chars().next())
            .filter(|&next| self.dict.char_category(next) == category)
    }

    /// The end of the run of `category` that starts at `pos` (its first character ends at
    /// `first_end`), capped at `pos + unk_max_group_bytes` on a character boundary.
    fn run_end(&self, first_end: usize, category: CharCategory, pos: usize) -> usize {
        // Walk no further than the cap, so a long run costs the cap per position, not its length.
        let cap = pos.saturating_add(self.profile.unk_max_group_bytes());
        let mut run_end = first_end;
        for next in self.text.get(first_end..).unwrap_or_default().chars() {
            let after = run_end.saturating_add(next.len_utf8());
            if after > cap || self.dict.char_category(next) != category {
                break;
            }
            run_end = after;
        }
        run_end
    }

    /// The node for a class `unk.dic` has no entry for.
    fn add_fallback(&mut self, pos: usize, end: usize, category: CharCategory) {
        if let Some(surface) = self.text.get(pos..end) {
            self.push(Node {
                start: pos,
                len: surface.len(),
                word_id: NO_WORD,
                left_id: 0,
                right_id: 0,
                wcost: FALLBACK_UNKNOWN_COST,
                feature: Feature::Fallback(category),
                earlier_same_end: NO_NODE,
            });
        }
    }

    /// Adds each unknown entry whose span no node at `start` covers yet; whether it added any.
    fn add_unknown_entries(&mut self, start: usize, entries: &[DictEntry]) -> Found {
        let mut found = Found::Nothing;
        for entry in entries {
            let Some(node) = Node::from_entry(self.text, start, entry, Feature::Empty) else {
                continue;
            };
            let taken = ending_at(self.nodes, self.last_ending, node.end())
                .any(|(_, other)| other.start == start);
            if !taken {
                self.push(node);
                found = Found::Entries;
            }
        }
        found
    }
}
