//! The hash the index keys a chunk by: 128-bit FNV-1a, written out here.
//!
//! It tells whether a text is the one a vector was made from, so that an edit re-embeds and nothing else does. It is
//! not a defence against anyone: the text is the user's own, and a collision would only keep a stale vector for a
//! block. It has to be the same on every run, machine and Rust version (the standard library's hasher promises none of
//! that, and a different value after a toolchain update would embed the whole graph again), which is why it is
//! fixed here and not borrowed. A crate for fifteen lines is a bigger liability than the lines (foundations 4.10).
//!
//! Inputs are fed as length-prefixed parts, so `("ab", "c")` and `("a", "bc")` hash differently.

use super::store::ContentHash;

const OFFSET_BASIS: u128 = 0x6c62_272e_07bb_0142_62b8_2175_6295_c58d;
const PRIME: u128 = 0x0000_0000_0100_0000_0000_0000_0000_013b;

/// A running hash. Feed it [`Hasher::part`]s and take the [`ContentHash`] with [`Hasher::finish`].
pub struct Hasher(u128);

impl Hasher {
    pub fn new() -> Hasher {
        Hasher(OFFSET_BASIS)
    }

    fn byte(&mut self, byte: u8) {
        self.0 = (self.0 ^ u128::from(byte)).wrapping_mul(PRIME);
    }

    /// One part: its length in bytes, then the bytes.
    pub fn part(&mut self, bytes: &[u8]) -> &mut Hasher {
        for byte in (bytes.len() as u64).to_le_bytes() {
            self.byte(byte);
        }
        for byte in bytes {
            self.byte(*byte);
        }
        self
    }

    /// The hash as 32 lowercase hexadecimal digits.
    pub fn finish(&self) -> ContentHash {
        ContentHash::parse(&format!("{:032x}", self.0)).expect("32 hexadecimal digits are a content hash")
    }
}

impl Default for Hasher {
    fn default() -> Self {
        Hasher::new()
    }
}

/// The hash of one text: what a chunk is keyed by, next to its block.
pub fn hash_text(text: &str) -> ContentHash {
    Hasher::new().part(text.as_bytes()).finish()
}

/// A short, fixed-length token for a page name, for [`super::reconcile`]'s change signal. 16 digits: it only has to tell one name from
/// the page's own earlier name.
pub fn name_token(name: &str) -> String {
    hash_text(name).as_str()[..16].to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_hash_is_fixed_across_runs_and_versions() {
        // 128-bit FNV-1a of the length prefix (4, as 8 little-endian bytes) and "test", checked against an independent computation: pinned, so a change is a deliberate one.
        assert_eq!(hash_text("test").as_str(), "7d5b2f0f8734002fe20a3d341d3b7e99");
        assert_eq!(hash_text("test"), hash_text("test"));
    }

    #[test]
    fn different_texts_and_different_splits_hash_differently() {
        assert_ne!(hash_text("a"), hash_text("b"));
        assert_ne!(Hasher::new().part(b"ab").part(b"c").finish(), Hasher::new().part(b"a").part(b"bc").finish());
        assert_ne!(hash_text(""), Hasher::new().finish());
        assert_eq!(hash_text("x").as_str().len(), 32);
    }

    #[test]
    fn a_name_token_is_16_digits_and_follows_the_name() {
        assert_eq!(name_token("Project Atlas").len(), 16);
        assert_ne!(name_token("Project Atlas"), name_token("Project Atlas 2"));
    }
}
