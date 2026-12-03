//! The Darts double-array trie inside `sys.dic` and `unk.dic`.
//!
//! Each unit is 8 bytes, `base: i32 LE` then `check: u32 LE`. From a node with base `b`, the
//! byte `c` leads to unit `b + c + 1` when that unit's `check` is `b`; the node is a key's end
//! when unit `b` has `check == b` and a negative base, whose bitwise complement is the stored
//! value.

use crate::image::{ByteImage, OutOfBounds, read_vec};
use alloc::vec::Vec;
use core::fmt;

/// Bytes per unit.
const UNIT_SIZE: usize = 8;

#[derive(Clone, Copy)]
struct Unit {
    base: i32,
    check: u32,
}

/// A trie, copied to the heap whole: a lookup step is one bounds-checked index into a slice of
/// units instead of a read through an image.
pub(crate) struct DoubleArrayTrie {
    bytes: Vec<u8>,
}

impl fmt::Debug for DoubleArrayTrie {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DoubleArrayTrie")
            .field("units", &self.units().len())
            .finish_non_exhaustive()
    }
}

impl DoubleArrayTrie {
    /// The trie in `[offset, offset + len)` of `image`; a trailing partial unit is ignored.
    ///
    /// # Errors
    ///
    /// [`OutOfBounds`] when the range runs past `image`.
    pub(crate) fn read(
        image: &dyn ByteImage,
        offset: u64,
        len: usize,
    ) -> Result<Self, OutOfBounds> {
        Ok(Self {
            bytes: read_vec(image, offset, len)?,
        })
    }

    fn units(&self) -> &[[u8; UNIT_SIZE]] {
        self.bytes.as_chunks().0
    }

    fn unit(&self, index: u32) -> Option<Unit> {
        let &[b0, b1, b2, b3, c0, c1, c2, c3] = self.units().get(usize::try_from(index).ok()?)?;
        Some(Unit {
            base: i32::from_le_bytes([b0, b1, b2, b3]),
            check: u32::from_le_bytes([c0, c1, c2, c3]),
        })
    }

    /// The value stored at the node with base `base`, when the node ends a key.
    fn value_at(&self, base: i32) -> Option<u32> {
        let at = u32::try_from(base).ok()?;
        self.unit(at)
            .filter(|unit| unit.check == at)
            // A key's end stores `-(value + 1)`: only a negative base decodes to a value.
            .and_then(|unit| u32::try_from(!unit.base).ok())
    }

    /// The base of the node `byte` leads to from the node with base `base`.
    fn child(&self, base: i32, byte: u8) -> Option<i32> {
        let at = u32::try_from(base).ok()?;
        let index = at.checked_add(u32::from(byte))?.checked_add(1)?;
        self.unit(index)
            .filter(|unit| unit.check == at)
            .map(|unit| unit.base)
    }

    /// Calls `sink(value, length)` with every stored key that is a prefix of `key`, shortest
    /// first: the key's value and its length in bytes.
    pub(crate) fn for_each_prefix(&self, key: &[u8], mut sink: impl FnMut(u32, usize)) {
        let Some(root) = self.unit(0) else {
            return;
        };
        let mut base = root.base;
        for (length, &byte) in key.iter().enumerate() {
            if let Some(value) = self.value_at(base) {
                sink(value, length);
            }
            match self.child(base, byte) {
                Some(next) => base = next,
                None => return,
            }
        }
        if let Some(value) = self.value_at(base) {
            sink(value, key.len());
        }
    }
}
