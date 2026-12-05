//! Canonical Japanese text normalization, shared by index and query.
//!
//! Two pure, deterministic steps, kept SEPARATE because they apply at different
//! pipeline stages:
//!
//! 1. [`prepass`] — runs BEFORE tokenization: NFKC → Unicode lowercase →
//!    variation-selector strip. The strip is safe pre-tokenization: no ipadic
//!    surface (entry text) contains a variation selector (verified by scanning every
//!    valid-UTF-8 field of the built ipadic images). Without the strip, 葛󠄀-style
//!    sequences (base + U+E0100) survive NFKC, ride into analysis, break
//!    dictionary/token identity, and drop recall for 人名/地名/official text.
//! 2. [`fold_unit`] / [`fold_units`] — the kana counter-variant unification
//!    ヶ (U+30F6) / ヵ (U+30F5) → ケ (U+30B1) — applied to EMITTED UNITS ONLY,
//!    never to pre-mecab input. ipadic surfaces contain ヶ (茅ヶ崎, 関ヶ原), so
//!    folding pre-tokenization would rewrite the input away from the dictionary
//!    and damage Viterbi matching; folding the emitted lemma/surface units
//!    instead preserves dictionary fidelity while unifying the index/query space.
//!
//! Index/query parity is structural: both sides run the same `analyze` entry
//! points, so both fold identically through these functions. Folding is
//! idempotent and adds no error paths (fail-closed posture unchanged).

use alloc::string::String;
use alloc::vec::Vec;
use core::ops::Range;
use unicode_normalization::UnicodeNormalization;

/// Whole-text pre-pass (runs BEFORE tokenization): NFKC → Unicode lowercase →
/// variation-selector strip. Pure and deterministic.
///
/// The NFKC and lowercase order matches the documented v1 pipeline (lowercasing
/// after NFKC); the strip runs last so a selector is removed whether it arrived in
/// the input or survived normalization. The per-character cost on selector-free
/// text is one scan (no reallocation).
#[must_use]
pub fn prepass(text: &str) -> String {
    // ASCII is NFKC-stable, lowercases within ASCII and holds no variation selector, so the
    // pipeline reduces to an ASCII lowercase: one pass instead of the NFKC decomposition and
    // recomposition tables.
    if text.is_ascii() {
        return text.to_ascii_lowercase();
    }
    prepass_unicode(text)
}

/// [`prepass`] through the full pipeline, whatever the text.
fn prepass_unicode(text: &str) -> String {
    let normalized = text.nfkc().collect::<String>().to_lowercase();
    if normalized.chars().any(is_variation_selector) {
        normalized
            .chars()
            .filter(|c| !is_variation_selector(*c))
            .collect()
    } else {
        normalized
    }
}

/// [`prepass`] that also says where each part of its output came from in `text`: what a
/// highlighter needs to mark the source of an analyzed unit.
///
/// The text splits before every character that normalization never joins to what precedes it
/// (its decomposition starts with a starter whose NFC quick check is `Yes`); each such chunk normalizes on its
/// own, so the output is exactly [`prepass`]'s, and every output byte maps back to its chunk.
/// A chunk is usually one character; a base with its combining marks, or halfwidth ﾊﾟ, is one
/// chunk.
#[must_use]
pub fn prepass_located(text: &str) -> Prepassed {
    if text.is_ascii() {
        return Prepassed {
            text: text.to_ascii_lowercase(),
            origins: Origins::Same,
        };
    }
    let mut chunker = Chunker {
        text,
        normalized: String::with_capacity(text.len()),
        starts: Vec::new(),
        open: None,
    };
    for (at, c) in text.char_indices() {
        match chunk_kind(c) {
            Some(next) => chunker.start(at, next),
            None => chunker.join(at),
        }
    }
    let Chunker {
        normalized, starts, ..
    } = chunker.finish();
    let (text_out, chunks) = lowercase_and_strip(&normalized, &starts);
    Prepassed {
        text: text_out,
        origins: Origins::Chunks {
            chunks,
            source_len: text.len(),
        },
    }
}

/// What kind of chunk `c` starts, or `None` when normalization may join it to what precedes it.
fn chunk_kind(c: char) -> Option<Pending> {
    if c.is_ascii() {
        Some(Pending::Ascii)
    } else if is_stable(c) {
        Some(Pending::Stable)
    } else if starts_chunk(c) {
        Some(Pending::Mixed)
    } else {
        None
    }
}

/// [`prepass_located`]'s pass over its text: the chunk still open, and the chunks closed so far,
/// normalized into `normalized`.
struct Chunker<'t> {
    text: &'t str,
    normalized: String,
    /// Where each chunk starts in `normalized` and in `text`.
    starts: Vec<Chunk>,
    open: Option<(usize, Pending)>,
}

impl Chunker<'_> {
    /// A character at `at` that starts a chunk of kind `next` (an ASCII run grows instead).
    fn start(&mut self, at: usize, next: Pending) {
        self.open = match self.open {
            Some((start, Pending::Ascii)) if next == Pending::Ascii => {
                Some((start, Pending::Ascii))
            }
            Some((start, pending)) => {
                self.close(start..at, pending);
                Some((at, next))
            }
            None => Some((at, next)),
        };
    }

    /// A character at `at` that joins what precedes it: an ASCII run gives up only its last
    /// character.
    fn join(&mut self, at: usize) {
        self.open = match self.open {
            Some((start, Pending::Ascii)) if at.saturating_sub(start) > 1 => {
                let last = at.saturating_sub(1);
                self.close(start..last, Pending::Ascii);
                Some((last, Pending::Mixed))
            }
            Some((start, _)) => Some((start, Pending::Mixed)),
            None => Some((at, Pending::Mixed)),
        };
    }

    fn close(&mut self, source: Range<usize>, pending: Pending) {
        push_chunk(
            &mut self.normalized,
            &mut self.starts,
            self.text,
            source,
            pending,
        );
    }

    /// Closes the open chunk.
    fn finish(mut self) -> Self {
        if let Some((start, pending)) = self.open.take() {
            self.close(start..self.text.len(), pending);
        }
        self
    }
}

/// The output of [`prepass_located`]: the prepassed text and where its parts came from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Prepassed {
    text: String,
    origins: Origins,
}

/// How the prepassed text maps back to its source.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Origins {
    /// Byte for byte (ASCII, which only lowercases).
    Same,
    /// Chunk by chunk, in order.
    Chunks {
        chunks: Vec<Chunk>,
        source_len: usize,
    },
}

/// Where one chunk starts in the output and in the source, and how its bytes map.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Chunk {
    out: usize,
    source: usize,
    map: ChunkMap,
}

/// How the bytes of a chunk map to its source.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ChunkMap {
    /// Byte for byte: ASCII, which only lowercases.
    Linear,
    /// As a whole: any part of the output came from the whole chunk.
    Whole,
}

/// A chunk being gathered: what its characters need.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Pending {
    /// ASCII only: NFKC leaves it alone, one chunk however long.
    Ascii,
    /// One character NFKC leaves alone.
    Stable,
    /// Characters NFKC must see together.
    Mixed,
}

impl Prepassed {
    /// The prepassed text, equal to [`prepass`] of the source.
    #[must_use]
    pub fn text(&self) -> &str {
        &self.text
    }

    /// The source bytes that `out`, a byte range of [`Self::text`], came from: from the start
    /// of the chunk holding its first byte to the end of the chunk holding its last. An empty
    /// range maps to an empty range at its chunk's start.
    #[must_use]
    pub fn source_span(&self, out: Range<usize>) -> Range<usize> {
        match &self.origins {
            Origins::Same => out,
            Origins::Chunks { chunks, source_len } => {
                let holding = |at: usize| chunks.partition_point(|chunk| chunk.out <= at);
                let start_index = holding(out.start).saturating_sub(1);
                let start = chunks.get(start_index).map_or(0, |chunk| match chunk.map {
                    ChunkMap::Linear => chunk
                        .source
                        .saturating_add(out.start.saturating_sub(chunk.out)),
                    ChunkMap::Whole => chunk.source,
                });
                if out.end <= out.start {
                    return start..start;
                }
                let last_index = holding(out.end.saturating_sub(1));
                let end = match chunks.get(last_index.saturating_sub(1)) {
                    Some(chunk) if chunk.map == ChunkMap::Linear => chunk
                        .source
                        .saturating_add(out.end.saturating_sub(chunk.out)),
                    _ => chunks
                        .get(last_index)
                        .map_or(*source_len, |next| next.source),
                };
                start..end.max(start)
            }
        }
    }
}

/// Whether NFKC leaves `c` alone and never joins it to what precedes it.
fn is_stable(c: char) -> bool {
    unicode_normalization::char::canonical_combining_class(c) == 0
        && unicode_normalization::is_nfkc_quick(core::iter::once(c))
            == unicode_normalization::IsNormalized::Yes
}

/// Whether normalization never joins `c` to the characters before it: its decomposition starts
/// with a starter that composes with nothing before it (so canonical reordering and composition
/// both stop there).
fn starts_chunk(c: char) -> bool {
    core::iter::once(c).nfkd().next().is_some_and(|first| {
        unicode_normalization::char::canonical_combining_class(first) == 0
            && unicode_normalization::is_nfc_quick(core::iter::once(first))
                == unicode_normalization::IsNormalized::Yes
    })
}

/// Appends the NFKC form of `text[range]`, gathered as `pending`, to `normalized` and records
/// where it starts.
fn push_chunk(
    normalized: &mut String,
    starts: &mut Vec<Chunk>,
    text: &str,
    range: Range<usize>,
    pending: Pending,
) {
    let source = range.start;
    let piece = text.get(range).unwrap_or_default();
    starts.push(Chunk {
        out: normalized.len(),
        source,
        map: match pending {
            Pending::Ascii => ChunkMap::Linear,
            Pending::Stable | Pending::Mixed => ChunkMap::Whole,
        },
    });
    match pending {
        Pending::Ascii | Pending::Stable => normalized.push_str(piece),
        // Through `&mut Chars`, a monomorphization of its own: sharing `prepass`'s would change
        // how that hot loop compiles (canbench: +4% instructions on 1 MiB of CJK indexing).
        Pending::Mixed => normalized.extend(piece.chars().by_ref().nfkc()),
    }
}

/// Lowercases `normalized` and strips its variation selectors as [`prepass`] does, moving each
/// chunk's output start along.
fn lowercase_and_strip(normalized: &str, starts: &[Chunk]) -> (String, Vec<Chunk>) {
    // The whole-string lowercase, for its one context-dependent mapping (a final Σ becomes ς);
    // every other character lowercases to `char::to_lowercase`, which has the same length in
    // characters, so the two walk in step.
    let lowered = normalized.to_lowercase();
    let mut lowered_chars = lowered.chars();
    let mut out = String::with_capacity(lowered.len());
    let mut chunks = Vec::with_capacity(starts.len());
    let mut next = starts.iter().peekable();
    for (at, c) in normalized.char_indices() {
        while let Some(chunk) = next.next_if(|chunk| chunk.out <= at) {
            chunks.push(Chunk {
                out: out.len(),
                ..*chunk
            });
        }
        for lower in lowered_chars.by_ref().take(c.to_lowercase().count()) {
            if !is_variation_selector(lower) {
                out.push(lower);
            }
        }
    }
    // Every chunk is pushed above: none is empty, and NFKC never normalizes text to nothing, so
    // each starts at a character of `normalized`.
    (out, chunks)
}

/// Folds the kana counter variants ヶ (U+30F6) and ヵ (U+30F5) to ケ (U+30B1), in place.
///
/// Applied to EMITTED UNITS ONLY (see
/// the module docs for why this must never run pre-tokenization). Idempotent;
/// no-op allocation-wise on units without a variant.
pub fn fold_unit(unit: &mut String) {
    if unit.contains(['ヶ', 'ヵ']) {
        *unit = unit.replace(['ヶ', 'ヵ'], "ケ");
    }
}

/// Folds the kana counter variants across emitted units, in place.
pub fn fold_units(units: &mut [String]) {
    for unit in units {
        fold_unit(unit);
    }
}

/// Whether `c` is a variation selector the pre-pass strips.
///
/// These are the general block U+FE00..=U+FE0F, the Mongolian free variation selectors U+180B..=U+180D and
/// U+180F, and the ideographic block U+E0100..=U+E01EF. U+180E is deliberately
/// NOT a variation selector any more (repurposed to a format character in
/// Unicode 6.3) and is not stripped.
#[must_use]
pub const fn is_variation_selector(c: char) -> bool {
    matches!(
        c,
        '\u{FE00}'..='\u{FE0F}' | '\u{180B}'..='\u{180D}' | '\u{180F}' | '\u{E0100}'..='\u{E01EF}'
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::borrow::ToOwned;
    use alloc::vec;

    proptest::proptest! {
        /// The ASCII shortcut is the full pipeline's answer on every ASCII text.
        #[test]
        fn ascii_prepass_equals_the_full_pipeline(text in "[\\x00-\\x7F]{0,64}") {
            proptest::prop_assert_eq!(prepass(&text), prepass_unicode(&text));
        }
    }

    proptest::proptest! {
        /// The located prepass outputs exactly the prepass, and its spans are ordered,
        /// inside the source and on character boundaries.
        #[test]
        fn located_prepass_equals_prepass(text in "\\PC{0,24}|[\u{FF8A}\u{FF9F}\u{FF9E}\u{FF76}\u{337F}\u{03A3}\u{03C3}a-zA-Z \u{0301}\u{0308}\u{E0100}\u{FE0F}\u{1100}-\u{1112}\u{1161}-\u{1175}\u{11A8}-\u{11C2}\u{AC00}-\u{D7A3}]{0,24}") {
            let located = prepass_located(&text);
            proptest::prop_assert_eq!(located.text(), prepass(&text));
            let out = located.text();
            let mut last = 0;
            for (at, c) in out.char_indices() {
                let span = located.source_span(at..at.saturating_add(c.len_utf8()));
                proptest::prop_assert!(span.start <= span.end && span.end <= text.len());
                proptest::prop_assert!(span.start >= last);
                proptest::prop_assert!(text.is_char_boundary(span.start) && text.is_char_boundary(span.end));
                proptest::prop_assert!(span.start < span.end);
                last = span.start;
            }
        }
    }

    #[test]
    fn located_prepass_maps_back_to_the_source() {
        let source = |text: &str, out: &str| {
            let located = prepass_located(text);
            let at = located.text().find(out).expect("present");
            let span = located.source_span(at..at + out.len());
            text.get(span).unwrap().to_owned()
        };
        assert_eq!(source("Ｈｅｌｌｏ Ｗｏｒｌｄ", "world"), "Ｗｏｒｌｄ");
        assert_eq!(source("東京ﾊﾟﾈﾙ展", "パネ"), "ﾊﾟﾈ");
        assert_eq!(source("当社は㍿です", "株式"), "㍿");
        assert_eq!(source("葛\u{E0100}飾区", "葛飾"), "葛\u{E0100}飾");
        assert_eq!(source("ΟΔΟΣ ok", "οδος"), "ΟΔΟΣ");
        assert_eq!(source("abc DEF", "def"), "DEF");
        // An ASCII run maps byte for byte; a combining mark takes only the letter before it.
        assert_eq!(source("Hello 世界 World", "orl"), "orl");
        assert_eq!(source("cafe\u{301} ok", "é"), "e\u{301}");
        assert_eq!(source("cafe\u{301} ok", "caf"), "caf");
        assert_eq!(prepass_located("ΟΔΟΣ").text(), "οδος");
    }

    // -- prepass: NFKC + lowercase parity with the former duplicated copies -------------------

    /// IVS-free text is byte-identical to the deleted per-copy behavior
    /// (NFKC + lowercase, nothing else). The analyzer fixtures pin the same
    /// property at the emission level.
    #[test]
    fn prepass_is_nfkc_lowercase_on_selector_free_text() {
        assert_eq!(prepass("Ｈｅｌｌｏ Ｗｏｒｌｄ"), "hello world");
        // Composition crosses characters (the analyzer's whole-segment contract).
        assert_eq!(prepass("ﾊﾟﾈﾙ"), "パネル");
        assert_eq!(prepass("㍿"), "株式会社");
        assert_eq!(prepass("ﬁn"), "fin");
        assert_eq!(prepass("ＦＵＬＬＴＥＸＴ ①②"), "fulltext 12");
        assert_eq!(prepass("走った。"), "走った。");
    }

    #[test]
    fn prepass_strips_variation_selectors() {
        // Ideographic VS (U+E0100..=U+E01EF): the 人名/地名 hazard.
        assert_eq!(prepass("葛\u{E0100}"), "葛");
        assert_eq!(prepass("葛\u{E0101}飾"), "葛飾");
        assert_eq!(prepass("邊\u{E01EF}"), "邊");
        // General VS block (a base that NFKC leaves alone, so the strip is the only
        // actor): ☂ + VS16.
        assert_eq!(prepass("☂\u{FE0F}"), "☂");
        // Mongolian free variation selectors.
        assert_eq!(prepass("\u{1820}\u{180B}"), "\u{1820}");
        assert_eq!(prepass("\u{1820}\u{180D}"), "\u{1820}");
        assert_eq!(prepass("\u{1820}\u{180F}"), "\u{1820}");
        // Multiple selectors and both edges of the text.
        assert_eq!(prepass("\u{E0100}葛\u{FE0F}\u{E0100}"), "葛");
    }

    #[test]
    fn prepass_keeps_mongolian_vowel_separator() {
        // U+180E was a variation selector until Unicode 6.3 and is now a format
        // character — the strip must NOT remove it (boundary pin).
        assert_eq!(prepass("\u{1820}\u{180E}"), "\u{1820}\u{180E}");
    }

    #[test]
    fn prepass_is_idempotent() {
        let fixtures = [
            "",
            "Ｈｅｌｌｏ ①②",
            "ﾊﾟﾈﾙ ㍿",
            "葛\u{E0100}飾区",
            "\u{1820}\u{180B}\u{180E}",
            "3ヶ月 ３ケ月 16ヵ所",
        ];
        for fixture in fixtures {
            let once = prepass(fixture);
            assert_eq!(
                prepass(&once),
                once,
                "prepass must be idempotent on {fixture:?}"
            );
        }
    }

    // -- fold: the kana counter-variant matrix ------------------------------------------------

    #[test]
    fn fold_unifies_counter_kana_variants() {
        let fold = |s: &str| {
            let mut unit = s.to_owned();
            fold_unit(&mut unit);
            unit
        };
        assert_eq!(fold("ヶ"), "ケ");
        assert_eq!(fold("ヵ"), "ケ");
        assert_eq!(fold("ケ"), "ケ"); // already the target
        assert_eq!(fold("一ヶ月"), "一ケ月");
        assert_eq!(fold("16ヵ所"), "16ケ所");
        assert_eq!(fold("茅ヶ崎"), "茅ケ崎");
        assert_eq!(fold("3ヶ月ヵ所"), "3ケ月ケ所");
    }

    #[test]
    fn fold_does_not_touch_non_counter_kana() {
        let fold = |s: &str| {
            let mut unit = s.to_owned();
            fold_unit(&mut unit);
            unit
        };
        // The v1 boundary: hiragana か and the voiced/other katakana stay put —
        // unconditional か→ケ would merge the particle か (deferred).
        assert_eq!(fold("か"), "か");
        assert_eq!(fold("か月"), "か月");
        assert_eq!(fold("カ"), "カ");
        assert_eq!(fold("が"), "が");
        assert_eq!(fold("ガ"), "ガ");
        assert_eq!(fold("走った"), "走った");
    }

    #[test]
    fn fold_is_idempotent() {
        let fixtures = [
            "",
            "ヶ",
            "ヵ",
            "ケ",
            "3ヶ月",
            "16ヵ所",
            "茅ヶ崎",
            "か月",
            "ヶヶ",
        ];
        for fixture in fixtures {
            let mut once = fixture.to_owned();
            fold_unit(&mut once);
            let mut twice = once.clone();
            fold_unit(&mut twice);
            assert_eq!(twice, once, "fold must be idempotent on {fixture:?}");
        }
    }

    #[test]
    fn fold_units_folds_every_emitted_unit() {
        let mut units = vec!["3".to_owned(), "ヶ月".to_owned(), "か月".to_owned()];
        fold_units(&mut units);
        assert_eq!(units, ["3", "ケ月", "か月"]);
    }

    /// The composed pipeline (prepass then fold) unifies the fullwidth/kana
    /// counter spellings: ３ヶ月 and ３ケ月 and 3ヶ月 all land on the same string.
    #[test]
    fn prepass_then_fold_composes_fullwidth_and_kana_chain() {
        let chain = |s: &str| {
            let mut unit = prepass(s);
            fold_unit(&mut unit);
            unit
        };
        assert_eq!(chain("３ヶ月"), "3ケ月");
        assert_eq!(chain("３ケ月"), "3ケ月");
        assert_eq!(chain("3ヶ月"), "3ケ月");
        // The v1 boundary survives the chain.
        assert_eq!(chain("３か月"), "3か月");
    }
}
