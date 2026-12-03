//! Opens a real compiled dictionary named by an environment variable, for the smoke tests that
//! run only when the dictionary is present.

use morph_dict::{Analyzer, ByteImage, DictionaryProfile, HeapImage, container};
extern crate alloc;

use alloc::sync::Arc;

/// The analyzer under `profile` over the compiled `sys.dic`, `unk.dic`, `matrix.bin` and
/// `char.bin` in the directory `variable` names, or `None` when it is unset.
#[expect(
    clippy::unwrap_used,
    reason = "a named dictionary that fails to open fails the test"
)]
pub(crate) fn open(variable: &str, profile: DictionaryProfile) -> Option<Analyzer> {
    let Ok(dir) = std::env::var(variable) else {
        eprintln!("{variable} unset: skipped");
        return None;
    };
    let images: Vec<(&str, Vec<u8>)> = ["sys.dic", "unk.dic", "matrix.bin", "char.bin"]
        .into_iter()
        .map(|name| (name, std::fs::read(format!("{dir}/{name}")).unwrap()))
        .collect();
    let image: Arc<dyn ByteImage> =
        Arc::new(HeapImage::from_vec(container::build(&images).unwrap()));
    Some(Analyzer::open(&image, profile).unwrap())
}
