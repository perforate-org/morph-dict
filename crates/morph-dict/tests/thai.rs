//! Smoke test over the Thai dictionary `just thai` builds, when it is present.
//!
//! Set `MORPH_DICT_THAI` to the directory holding its compiled `sys.dic`, `unk.dic`,
//! `matrix.bin` and `char.bin`; without it the test passes vacuously. CI builds the dictionary
//! and sets the variable.

mod real;

use morph_dict::{DictionaryProfile, normalize};

#[test]
fn thai_segments_words() {
    let Some(analyzer) = real::open("MORPH_DICT_THAI", DictionaryProfile::thai()) else {
        return;
    };
    let analyze = |text: &str| analyzer.analyze(&normalize::prepass(text)).unwrap();
    assert_eq!(
        analyze("กรุงเทพมหานครเป็นเมืองหลวงของประเทศไทย"),
        [
            "กรุงเทพ",
            "มหานคร",
            "เป็น",
            "เมืองหลวง",
            "ของ",
            "ประเทศ",
            "ไทย"
        ]
    );
    assert_eq!(
        analyze("ปัญญาประดิษฐ์และการเรียนรู้ของเครื่อง"),
        ["ปัญญาประดิษฐ์", "และ", "การ", "เรียนรู้", "ของ", "เครื่อง"]
    );
    // The repetition sign ๆ is dropped; a word the dictionary lacks is cut into the syllables
    // it knows, the same way in a query and in a document.
    assert_eq!(analyze("เด็กๆ"), ["เด็ก"]);
    assert_eq!(
        analyze("ซาโตชินากาโมโตะ"),
        ["ซา", "โต", "ชิ", "นา", "กา", "โม", "โตะ"]
    );
    // Thai digits group into one unknown word.
    assert_eq!(analyze("ปี๒๕๖๔"), ["ปี", "๒๕๖๔"]);
}
