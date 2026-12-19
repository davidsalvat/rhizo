//! Little-endian fields of a fixed-size record, read from bytes of any
//! alignment (change `aligned-decode-aarch64`).
//!
//! AArch64 kernels are built with strict alignment, so a `u64` read from a
//! `&[u8]` compiles to eight byte loads. [`Words`] copies the record once
//! into an 8-byte aligned buffer, then reads each field with one load. On
//! AArch64 the copy is a call, so it is the kernel's `memcpy` (unaligned
//! word loads, which normal memory allows) rather than inlined byte moves
//! the compiler would turn back into byte loads of the source; elsewhere
//! it is inlined, and the compiler reads the fields from the source
//! directly, as it did before. Safe code only: the values are those of
//! `from_le_bytes` on the same bytes, for every input.

/// A copy of an `N`-byte record, 8-byte aligned.
#[derive(Debug)]
#[repr(C, align(8))]
pub struct Words<const N: usize>([u8; N]);

impl<const N: usize> Words<N> {
    /// A copy of `b`.
    #[cfg_attr(target_arch = "aarch64", inline(never))]
    #[cfg_attr(not(target_arch = "aarch64"), inline(always))]
    pub fn new(b: &[u8; N]) -> Self {
        Self(*b)
    }

    /// The little-endian `u64` at byte `at` (a field of the record:
    /// `at + 8 <= N`).
    #[inline(always)]
    pub fn u64(&self, at: usize) -> u64 {
        u64::from_le_bytes(self.field(at))
    }

    /// The byte at `at`.
    #[inline(always)]
    pub fn u8(&self, at: usize) -> u8 {
        u8::from_le_bytes(self.field(at))
    }

    /// The little-endian `u32` at byte `at`.
    #[inline(always)]
    pub fn u32(&self, at: usize) -> u32 {
        u32::from_le_bytes(self.field(at))
    }

    /// The `K` bytes at `at`; a field past the record's end is a bug of
    /// the caller, which names its fields by constant offsets.
    #[inline(always)]
    fn field<const K: usize>(&self, at: usize) -> [u8; K] {
        let field = self.0.get(at..).and_then(|b| b.first_chunk());
        *field.expect("a field within the record")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    /// The record starting at `at` in `b`, if `b` holds all of it, as the
    /// decoders take one.
    fn record<const N: usize>(b: &[u8], at: usize) -> Option<Words<N>> {
        Some(Words::new(b.get(at..)?.first_chunk()?))
    }

    /// The byte path the fast one replaces.
    fn u64_bytes(b: &[u8], at: usize) -> Option<u64> {
        Some(u64::from_le_bytes(
            b.get(at..at.checked_add(8)?)?.try_into().ok()?,
        ))
    }

    fn u32_bytes(b: &[u8], at: usize) -> Option<u32> {
        Some(u32::from_le_bytes(
            b.get(at..at.checked_add(4)?)?.try_into().ok()?,
        ))
    }

    proptest! {
        /// Every field read through a record copied from any offset (so any
        /// alignment of the source) of any buffer is what the byte path
        /// reads there; a record past the end is refused, never read.
        #[test]
        fn fields_equal_the_byte_path(
            bytes in proptest::collection::vec(any::<u8>(), 0..160),
            at in 0usize..170,
        ) {
            let w = record::<48>(&bytes, at);
            prop_assert_eq!(w.is_some(), at.checked_add(48).is_some_and(|e| e <= bytes.len()));
            if let Some(w) = w {
                for f in 0..=40 {
                    prop_assert_eq!(Some(w.u64(f)), u64_bytes(&bytes, at + f));
                }
                for f in 0..=44 {
                    prop_assert_eq!(Some(w.u32(f)), u32_bytes(&bytes, at + f));
                }
            }
        }

        /// The same for a long record (a snapshot's thread), at every
        /// alignment of its source.
        #[test]
        fn long_records_equal_the_byte_path(
            bytes in proptest::collection::vec(any::<u8>(), 856..880),
            at in 0usize..24,
        ) {
            if let Some(w) = record::<856>(&bytes, at) {
                for i in 0..107 {
                    prop_assert_eq!(Some(w.u64(i * 8)), u64_bytes(&bytes, at + i * 8));
                }
            } else {
                prop_assert!(at + 856 > bytes.len());
            }
        }
    }

    #[test]
    fn a_record_at_the_very_end_is_read_and_one_byte_past_is_refused() {
        let bytes: [u8; 9] = [9, 1, 2, 3, 4, 5, 6, 7, 8];
        assert_eq!(
            record::<8>(&bytes, 1).unwrap().u64(0),
            0x0807_0605_0403_0201
        );
        assert!(record::<8>(&bytes, 2).is_none());
        assert!(record::<8>(&bytes, usize::MAX).is_none());
    }
}
