//! Smoke test over the Chinese dictionary `just chinese` builds, when it is present.
//!
//! Set `MORPH_DICT_CHINESE` to the directory holding its compiled `sys.dic`, `unk.dic`,
//! `matrix.bin` and `char.bin`; without it the test passes vacuously. CI builds the dictionary
//! and sets the variable.

mod real;

use morph_dict::{DictionaryProfile, normalize};

#[test]
fn chinese_segments_words() {
    let Some(analyzer) = real::open("MORPH_DICT_CHINESE", DictionaryProfile::chinese()) else {
        return;
    };
    let analyze = |text: &str| analyzer.analyze(&normalize::prepass(text)).unwrap();
    assert_eq!(
        analyze("我来到北京清华大学"),
        ["我", "来到", "北京", "清华大学"]
    );
    // The most probable cut, not the longest first word: 研究|生命, 南京市|长江大桥.
    assert_eq!(analyze("研究生命起源"), ["研究", "生命", "起源"]);
    assert_eq!(analyze("南京市长江大桥"), ["南京市", "长江大桥"]);
    // Traditional characters have their own entries.
    assert_eq!(
        analyze("臺灣的首都是臺北"),
        ["臺灣", "的", "首都", "是", "臺北"]
    );
    // A name the dictionary lacks falls into the characters it knows, alike in query and text.
    assert_eq!(analyze("网易杭研大厦"), ["网易", "杭", "研", "大厦"]);
}
