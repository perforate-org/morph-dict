//! Per-language unit emission.
//!
//! MeCab-format dictionaries share one structure across languages; what varies is the feature
//! layout (which comma-separated column holds the lemma) and which parts of speech an index
//! drops. A profile carries that policy, plus the bounds that keep analysis linear.

use alloc::string::String;
use alloc::vec::Vec;

/// Bytes per line beyond which analysis fails ([`crate::Error::LineTooLong`]).
const MAX_LINE_BYTES: usize = 1024 * 1024;

/// Bytes the trie walk and unknown-word grouping consume per position.
const MAX_LOOKUP_BYTES: usize = 64;

/// Unit-emission policy over a MeCab feature string.
///
/// For ipadic the layout is `品詞,品詞細分類1,品詞細分類2,品詞細分類3,活用型,活用形,基本形,読み,発音`;
/// other dictionaries carry other columns, and only the lemma column's index matters.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DictionaryProfile {
    lemma_column: Option<usize>,
    decomposition: Option<Decomposition>,
    emission: Emission,
    drop_categories: Vec<String>,
    drop_prefixes: Vec<String>,
    max_lookup_bytes: usize,
    unk_max_group_bytes: usize,
    max_line_bytes: usize,
}

impl DictionaryProfile {
    /// Japanese mecab-ipadic: column 0 (品詞) values 助詞, 助動詞, 記号, 接頭辞, 接尾辞 and フィラー
    /// are dropped, column 6 (基本形) is the lemma.
    #[must_use]
    pub fn japanese_ipadic() -> Self {
        Self {
            lemma_column: Some(6),
            decomposition: None,
            emission: Emission::Lemma,
            drop_categories: owned(&["助詞", "助動詞", "記号", "接頭辞", "接尾辞", "フィラー"]),
            drop_prefixes: Vec::new(),
            max_lookup_bytes: MAX_LOOKUP_BYTES,
            unk_max_group_bytes: MAX_LOOKUP_BYTES,
            max_line_bytes: MAX_LINE_BYTES,
        }
    }

    /// Korean mecab-ko-dic: the layout is
    /// `POS,semantic,jongseong,reading,type,first POS,last POS,analysis`. Column 3 is the
    /// written form; an entry that spans several morphemes (type `Inflect`, or a tag such as
    /// `VV+EP`) spells its morphemes out in column 7 (`가/VV/*+았/EP/*` for `갔`), and its lemma
    /// is the first of them (`가`), so 갔다 and 가서 share a term.
    ///
    /// Compound tags make exact matching unusable, so drops match the first `+`-separated subtag
    /// by prefix: particles (J), endings (E), suffixes (XSN, XSV, XSA), the copula (VCP),
    /// punctuation and symbols (SF, SE, SC, SSC, SSO, SP, SY, SW) and unanalyzed tokens (UNA,
    /// NA). Foreign words and hanja (SL, SH) carry content and are kept.
    #[must_use]
    pub fn korean_mecab_ko_dic() -> Self {
        Self {
            lemma_column: Some(3),
            decomposition: Some(Decomposition {
                type_column: 4,
                inflected: String::from("Inflect"),
                analysis_column: 7,
            }),
            emission: Emission::Lemma,
            drop_categories: Vec::new(),
            drop_prefixes: owned(&[
                "J", "E", "XSN", "XSV", "XSA", "VCP", "SF", "SE", "SC", "SSC", "SSO", "SP", "SY",
                "SW", "UNA", "NA",
            ]),
            max_lookup_bytes: MAX_LOOKUP_BYTES,
            unk_max_group_bytes: MAX_LOOKUP_BYTES,
            max_line_bytes: MAX_LINE_BYTES,
        }
    }

    /// Thai, over the dictionary `just thai` builds (`dicts/thai`): the `PyThaiNLP` word list
    /// and the Thai National Corpus frequencies as one part of speech, costed as a unigram
    /// language model. Thai does not inflect, so every kept morpheme is its own surface. The
    /// feature is the class alone, `WORD` or `SYMBOL`; the signs ฯ, ๆ, ฿, ๏, ๚ and ๛ are
    /// `SYMBOL` entries and are dropped.
    ///
    /// A Thai character takes three bytes, so the 64-byte trie walk spans 21 characters, more
    /// than any entry the build keeps.
    #[must_use]
    pub fn thai() -> Self {
        Self::surface_words()
    }

    /// Chinese, over the dictionary `just chinese` builds (`dicts/chinese`): jieba's word list
    /// (`dict.txt.big`, Simplified and Traditional) as one part of speech, costed as a unigram
    /// language model from jieba's counts. Chinese does not inflect, so every kept morpheme is
    /// its own surface; the feature is the class alone, `WORD` (or `SYMBOL` for an unknown
    /// space, dropped).
    ///
    /// An ideograph takes three bytes, so the 64-byte trie walk spans 21 of them, more than any
    /// entry the build keeps.
    #[must_use]
    pub fn chinese() -> Self {
        Self::surface_words()
    }

    /// A dictionary of one part of speech whose features are a class, `WORD` or `SYMBOL`: every
    /// kept morpheme its own surface, `SYMBOL` dropped (the Thai and Chinese builds).
    fn surface_words() -> Self {
        Self {
            lemma_column: None,
            decomposition: None,
            emission: Emission::Lemma,
            drop_categories: owned(&["SYMBOL"]),
            drop_prefixes: Vec::new(),
            max_lookup_bytes: MAX_LOOKUP_BYTES,
            unk_max_group_bytes: MAX_LOOKUP_BYTES,
            max_line_bytes: MAX_LINE_BYTES,
        }
    }

    /// The same profile with another line bound.
    #[must_use]
    pub const fn with_max_line_bytes(mut self, max_line_bytes: usize) -> Self {
        self.max_line_bytes = max_line_bytes;
        self
    }

    /// The same profile emitting `emission`'s forms of each kept morpheme.
    #[must_use]
    pub const fn with_emission(mut self, emission: Emission) -> Self {
        self.emission = emission;
        self
    }

    /// Which forms of a kept morpheme become units.
    #[must_use]
    pub const fn emission(&self) -> Emission {
        self.emission
    }

    /// The feature column emitted as the lemma; `None` emits every kept surface as is.
    #[must_use]
    pub const fn lemma_column(&self) -> Option<usize> {
        self.lemma_column
    }

    /// The lemma of a morpheme with feature string `feature`: the first morpheme of its analysis
    /// when the dictionary decomposes the entry, else the lemma column; `None` when that holds
    /// `*` or nothing, or the profile has no lemma column.
    pub(crate) fn lemma<'f>(&self, feature: &'f str) -> Option<&'f str> {
        let column = |index: usize| feature.split(',').nth(index);
        self.decomposition
            .as_ref()
            .and_then(|decomposition| decomposition.first_morpheme(feature))
            .or_else(|| self.lemma_column.and_then(column))
            .filter(|lemma| *lemma != "*" && !lemma.is_empty())
    }

    /// The common-prefix search bound: the trie walk consumes at most this many bytes of the
    /// remaining input per position (clamped to a character boundary), which keeps a long line
    /// linear. No ipadic surface is longer.
    #[must_use]
    pub const fn max_lookup_bytes(&self) -> usize {
        self.max_lookup_bytes
    }

    /// The bound on one unknown-word run of a grouping class (MeCab's max-grouping-size,
    /// tightened so the lattice stays linear).
    #[must_use]
    pub const fn unk_max_group_bytes(&self) -> usize {
        self.unk_max_group_bytes
    }

    /// The longest line analysis accepts; a longer one is [`crate::Error::LineTooLong`].
    #[must_use]
    pub const fn max_line_bytes(&self) -> usize {
        self.max_line_bytes
    }

    /// Whether units whose first feature column is `category` are dropped: an exact match in
    /// the drop set, or a prefix match of its first `+`-separated subtag.
    #[must_use]
    pub fn drops(&self, category: &str) -> bool {
        if self.drop_categories.iter().any(|c| c == category) {
            return true;
        }
        let subtag = category.split('+').next().unwrap_or(category);
        self.drop_prefixes
            .iter()
            .any(|p| subtag.starts_with(p.as_str()))
    }
}

/// Where a dictionary spells out an entry that spans several morphemes.
///
/// mecab-ko-dic stores contracted and inflected forms as single entries (`갔` for `가` + `았`)
/// whose analysis column lists the morphemes as `form/POS/semantic`, joined by `+`. The lemma
/// of such an entry is its first morpheme's form: the stem of a verb, the noun before a
/// particle.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Decomposition {
    /// The column naming the entry's type.
    type_column: usize,
    /// The type of an inflected entry.
    inflected: String,
    /// The column holding the morphemes.
    analysis_column: usize,
}

impl Decomposition {
    /// The first morpheme's form when the entry is inflected or its part of speech joins several
    /// tags with `+`; `None` otherwise, and when the analysis column is missing or empty.
    fn first_morpheme<'f>(&self, feature: &'f str) -> Option<&'f str> {
        let column = |index: usize| feature.split(',').nth(index);
        let several = column(0).is_some_and(|category| category.contains('+'));
        let inflected = column(self.type_column) == Some(self.inflected.as_str());
        if !(several || inflected) {
            return None;
        }
        column(self.analysis_column)?
            .split('+')
            .next()?
            .split('/')
            .next()
            .filter(|form| !form.is_empty())
    }
}

/// Which forms of a kept morpheme become index units.
///
/// The lemma conflates inflections (住んで and 住む both index as 住む), but the dictionary's
/// segmentation of a query and of a document can disagree, and a lemma the dictionary guesses
/// wrong loses the match outright. Emitting the surface as well keeps the literal form findable
/// at the cost of more postings.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Emission {
    /// The lemma, or the surface when the lemma column holds `*` or nothing.
    #[default]
    Lemma,
    /// The surface only: the text as the dictionary segmented it.
    Surface,
    /// The lemma, then the surface when it differs from the lemma, so a morpheme whose two forms
    /// agree still counts once.
    LemmaAndSurface,
}

fn owned(items: &[&str]) -> Vec<String> {
    items.iter().map(|&item| String::from(item)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ipadic_drops_by_exact_category() {
        let profile = DictionaryProfile::japanese_ipadic();
        assert!(profile.drops("助詞"));
        assert!(!profile.drops("名詞"));
        assert!(!profile.drops("助詞+X"));
    }

    #[test]
    fn ko_dic_drops_by_subtag_prefix() {
        let profile = DictionaryProfile::korean_mecab_ko_dic();
        assert!(profile.drops("JKS"));
        assert!(profile.drops("EC+JX"));
        assert!(profile.drops("ETM+NNG+JC"));
        assert!(!profile.drops("NNG"));
        assert!(!profile.drops("VV+EC"));
        assert!(!profile.drops("SL"));
        assert!(profile.drops("VCP+EC"));
        assert!(!profile.drops("VCN"));
    }

    #[test]
    fn ko_dic_lemma_is_the_first_morpheme_of_a_decomposed_entry() {
        let profile = DictionaryProfile::korean_mecab_ko_dic();
        assert_eq!(
            profile.lemma("VV+EP,*,T,갔,Inflect,VV,EP,가/VV/*+았/EP/*"),
            Some("가")
        );
        assert_eq!(
            profile.lemma("VA+ETM,*,T,아름다운,Inflect,VA,ETM,아름답/VA/*+ᆫ/ETM/*"),
            Some("아름답")
        );
        // A single-tag inflected entry: the canonical form.
        assert_eq!(
            profile.lemma("NNB,*,F,거,Inflect,NNB,NNB,것/NNB/*"),
            Some("것")
        );
        // A multi-tag pre-analysis: the first morpheme.
        assert_eq!(
            profile.lemma(
                "NNG+VCP+EC,*,F,고양이로소이다,Preanalysis,NNG,EC,고양이/NNG/*+/VCP/*+로소이다/EC/*"
            ),
            Some("고양이")
        );
        // A compound or a single-tag pre-analysis stays whole.
        assert_eq!(
            profile.lemma("NNP,지명,T,대한민국,Compound,*,*,대한/NNG/*+민국/NNG/*"),
            Some("대한민국")
        );
        assert_eq!(
            profile
                .lemma("NNP,*,T,월드와이드웹,Preanalysis,NNG,NNG,월드/NNG/*+와이드/NNG/*+웹/NNG/*"),
            Some("월드와이드웹")
        );
        assert_eq!(profile.lemma("NNG,*,F,학교,*,*,*,*"), Some("학교"));
        // An empty analysis falls back to the reading; a placeholder reading to the surface.
        assert_eq!(profile.lemma("VV+EP,*,T,갔,Inflect,VV,EP,"), Some("갔"));
        assert_eq!(profile.lemma("SL,*,*,*,*,*,*,*"), None);
    }

    #[test]
    fn thai_keeps_surfaces_and_drops_symbols() {
        let profile = DictionaryProfile::thai();
        assert!(profile.drops("SYMBOL"));
        assert!(!profile.drops("WORD"));
        assert!(!profile.drops(""));
        assert_eq!(profile.lemma("WORD"), None);
    }

    #[test]
    fn chinese_is_thai_shaped() {
        assert_eq!(DictionaryProfile::chinese(), DictionaryProfile::thai());
    }

    #[test]
    fn ipadic_lemma_is_column_six() {
        let profile = DictionaryProfile::japanese_ipadic();
        assert_eq!(
            profile.lemma("動詞,自立,*,*,五段・ラ行,連用タ接続,走る,ハシッ,ハシッ"),
            Some("走る")
        );
        assert_eq!(profile.lemma("名詞,一般,*,*,*,*,*,ネコ,ネコ"), None);
        // A `+` in an ipadic category decomposes nothing: ipadic has no decomposition.
        assert_eq!(
            profile.lemma("名詞+X,一般,*,*,*,*,猫,ネコ,ネコ"),
            Some("猫")
        );
    }
}
