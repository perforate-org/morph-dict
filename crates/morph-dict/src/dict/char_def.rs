//! `char.bin`: character classes and their unknown-word rules.
//!
//! `u32 csize`, `csize` 32-byte class names, then one packed 4-byte [`CharInfo`] per UCS-2
//! code point below `0xFFFF`. The table is a hot random-access region, so it is copied to the
//! heap at open; code points past the table get the default class.

use crate::error::{DictionaryError, Error, ImageKind};
use crate::image::{ByteImage, read_u32, read_vec};
use alloc::string::String;
use alloc::vec::Vec;
use core::fmt;

/// Code points with an entry in the table.
const TABLE_SIZE: u32 = 0xFFFF;

/// Bytes per class name.
const NAME_SIZE: u64 = 32;

/// A character class: its id in `char.def`, the index of its name in `char.bin`.
///
/// The ids are the dictionary's own. ipadic numbers `KATAKANA` 7, mecab-ko-dic numbers `HANGUL`
/// 7, so a class means nothing apart from the [`CharDef`] it was read from, which names it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub(crate) struct CharCategory(u8);

impl CharCategory {
    /// Every class id a packed [`CharInfo`] can hold.
    pub(crate) fn all() -> impl Iterator<Item = Self> {
        (0..=u8::MAX).map(Self)
    }

    /// The id, as an index into per-class tables.
    pub(crate) fn index(self) -> usize {
        usize::from(self.0)
    }
}

/// One code point's class and unknown-word rules, packed as
/// `type 18 | default_type 8 | length 4 | group 1 | invoke 1` (low bits first).
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct CharInfo(u32);

impl CharInfo {
    /// The class unknown words of this character take.
    pub(crate) const fn category(self) -> CharCategory {
        CharCategory(((self.0 >> 18) & 0xFF).to_le_bytes()[0])
    }

    /// How many characters of the class an unknown word may span, one at a time.
    pub(crate) const fn length(self) -> u32 {
        (self.0 >> 26) & 0xF
    }

    /// Whether a run of the class is also one unknown-word candidate.
    pub(crate) const fn groups(self) -> bool {
        (self.0 >> 30) & 1 != 0
    }

    /// Whether unknown-word candidates are added even when the dictionary has entries.
    pub(crate) const fn invokes(self) -> bool {
        (self.0 >> 31) & 1 != 0
    }
}

pub(crate) struct CharDef {
    /// Each class's name, by id: its key in `unk.dic`.
    names: Vec<String>,
    table: Vec<u32>,
}

impl fmt::Debug for CharDef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CharDef").finish_non_exhaustive()
    }
}

impl CharDef {
    /// Copies the table out of `image`.
    ///
    /// # Errors
    ///
    /// [`Error::Dictionary`] when the image's size is not the one its header implies.
    pub(crate) fn read(image: &dyn ByteImage) -> Result<Self, Error> {
        let fault = |error| Error::dictionary(ImageKind::CharBin, error);
        let len = image.len();
        if len < 4 {
            return Err(fault(DictionaryError::TooSmall { len }));
        }
        let classes = u64::from(read_u32(image, 0)?);
        let names_end = classes.saturating_mul(NAME_SIZE).saturating_add(4);
        let table_bytes = u64::from(TABLE_SIZE).saturating_mul(4);
        let expected = names_end.saturating_add(table_bytes);
        if len != expected {
            return Err(fault(DictionaryError::SizeMismatch {
                expected,
                found: len,
            }));
        }
        let names_len = usize::try_from(names_end.saturating_sub(4))
            .map_err(|_| fault(DictionaryError::Overflow))?;
        let names = read_vec(image, 4, names_len)?
            .as_chunks::<32>()
            .0
            .iter()
            .map(class_name)
            .collect();
        let table_len =
            usize::try_from(table_bytes).map_err(|_| fault(DictionaryError::Overflow))?;
        let bytes = read_vec(image, names_end, table_len)?;
        let table = bytes
            .as_chunks::<4>()
            .0
            .iter()
            .map(|word| u32::from_le_bytes(*word))
            .collect();
        Ok(Self { names, table })
    }

    /// The name of `category`, its key in `unk.dic`; empty for an id past the names, which no
    /// key matches.
    pub(crate) fn name(&self, category: CharCategory) -> &str {
        self.names
            .get(usize::from(category.0))
            .map_or("", String::as_str)
    }

    /// The class and rules of `c`.
    pub(crate) fn info(&self, c: char) -> CharInfo {
        let code = u32::from(c);
        if code >= TABLE_SIZE {
            return CharInfo::default();
        }
        usize::try_from(code)
            .ok()
            .and_then(|code| self.table.get(code))
            .map_or_else(CharInfo::default, |&packed| CharInfo(packed))
    }

    /// The class of `c`.
    pub(crate) fn category(&self, c: char) -> CharCategory {
        self.info(c).category()
    }
}

/// A class name: the bytes before the first NUL, or nothing when they are not UTF-8 (such a
/// class finds no `unk.dic` entry and takes the fallback unknown node).
fn class_name(bytes: &[u8; 32]) -> String {
    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    bytes
        .get(..end)
        .and_then(|name| core::str::from_utf8(name).ok())
        .map_or_else(String::new, String::from)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::image::HeapImage;

    #[test]
    fn packed_fields_decode() {
        let info = CharInfo((1 << 31) | (1 << 30) | (4 << 26) | (5 << 18) | 0b101);
        assert_eq!(info.category(), CharCategory(5));
        assert_eq!(info.length(), 4);
        assert!(info.groups());
        assert!(info.invokes());
        assert_eq!(CharInfo(11 << 18).category(), CharCategory(11));
        let plain = CharInfo((1 << 31) | (5 << 18) | 1);
        assert!(!plain.groups());
    }

    /// A `char.bin` with `names` and every code point in class `class` of them.
    fn char_bin(names: &[&[u8]], class: u32) -> HeapImage {
        let mut bytes = u32::try_from(names.len()).unwrap().to_le_bytes().to_vec();
        for name in names {
            let mut field = [0_u8; 32];
            field[..name.len()].copy_from_slice(name);
            bytes.extend_from_slice(&field);
        }
        for _ in 0..TABLE_SIZE {
            bytes.extend_from_slice(&(class << 18).to_le_bytes());
        }
        HeapImage::from_vec(bytes)
    }

    #[test]
    fn classes_are_named_by_the_dictionary() {
        // mecab-ko-dic's class 7 is HANGUL where ipadic's is KATAKANA.
        let names: [&[u8]; 8] = [
            b"DEFAULT", b"SPACE", b"HANJA", b"KANJI", b"SYMBOL", b"NUMERIC", b"ALPHA", b"HANGUL",
        ];
        let chars = CharDef::read(&char_bin(&names, 7)).unwrap();
        assert_eq!(chars.name(chars.category('한')), "HANGUL");
        // An id past the names, and a name that is not UTF-8, match no `unk.dic` key.
        let past = CharDef::read(&char_bin(&names, 9)).unwrap();
        assert_eq!(past.name(past.category('a')), "");
        let broken = CharDef::read(&char_bin(&[b"DEFAULT", b"\xFF"], 1)).unwrap();
        assert_eq!(broken.name(broken.category('a')), "");
    }

    #[test]
    fn short_images_are_too_small() {
        let read = |len: usize| CharDef::read(&HeapImage::from_vec(alloc::vec![0; len])).err();
        let fault = |error| Some(Error::dictionary(ImageKind::CharBin, error));
        assert_eq!(read(3), fault(DictionaryError::TooSmall { len: 3 }));
        assert_eq!(
            read(4),
            fault(DictionaryError::SizeMismatch {
                expected: u64::from(TABLE_SIZE) * 4 + 4,
                found: 4
            })
        );
    }
}

/// Proofs over every input (`cargo kani`).
#[cfg(kani)]
mod proofs {
    use super::*;

    /// Every packed word decodes, and the fields stay in their bit widths.
    #[kani::proof]
    fn char_info_decodes_every_word() {
        let info = CharInfo(kani::any());
        assert!(info.length() < 16);
        let _category = info.category();
        let _flags = (info.groups(), info.invokes());
    }
}
