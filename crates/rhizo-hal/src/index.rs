//! Numbers a cell chooses, bounded without a branch before the kernel uses
//! them (change `contain-speculation`, design D3): a CPU that guesses a
//! bounds check wrong runs on for a while with the number refused, and what
//! it then reads leaves traces a cell can time.
//!
//! The bounds are in assembly, as the compiler may turn Rust that computes
//! them into the branch they are there to avoid, or drop them after a check.

#[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
use core::arch::asm;

/// `index` if it is below `len`, else 0; without a branch.
#[inline(always)]
pub fn masked(index: usize, len: usize) -> usize {
    let bounded: usize;
    // SAFETY: arithmetic on registers alone.
    #[cfg(target_arch = "x86_64")]
    unsafe {
        asm!(
            "cmp {index}, {len}",
            // All ones if the comparison borrowed (`index < len`), else 0.
            "sbb {mask}, {mask}",
            "and {mask}, {index}",
            index = in(reg) index,
            len = in(reg) len,
            mask = out(reg) bounded,
            options(pure, nomem, nostack),
        );
    }
    // SAFETY: arithmetic on registers alone.
    #[cfg(target_arch = "aarch64")]
    unsafe {
        asm!(
            "cmp {index}, {len}",
            "csel {bounded}, {index}, xzr, lo",
            // The select is not guessed for what follows (Arm's "Cache
            // Speculation Side-channels").
            "csdb",
            index = in(reg) index,
            len = in(reg) len,
            bounded = lateout(reg) bounded,
            options(pure, nomem, nostack),
        );
    }
    bounded
}

/// `table.get(index)`, for an index a cell chose.
///
/// A wrong guess reads entry 0. Of an empty table that is the one entry
/// after its end, which does no harm: the cell does not choose which.
#[inline(always)]
pub fn get<T>(table: &[T], index: usize) -> Option<&T> {
    let len = table.len();
    // SAFETY: `masked` leaves an index below the length as it is.
    (index < len).then(|| unsafe { table.get_unchecked(masked(index, len)) })
}

/// [`get`], mutably.
#[inline(always)]
pub fn get_mut<T>(table: &mut [T], index: usize) -> Option<&mut T> {
    let len = table.len();
    // SAFETY: as in `get`.
    (index < len).then(|| unsafe { table.get_unchecked_mut(masked(index, len)) })
}

/// The low 47 bits of `addr`: an address a cell gave the kernel, already
/// checked to be below the end of its half, unchanged. A wrong guess of
/// that check then walks the cell's half of its page table, never the
/// kernel's.
#[inline(always)]
pub fn lower_half(addr: u64) -> u64 {
    let mut low = addr;
    // SAFETY: arithmetic on one register.
    #[cfg(target_arch = "x86_64")]
    unsafe {
        asm!("shl {0}, 17", "shr {0}, 17", inout(reg) low, options(pure, nomem, nostack));
    }
    // SAFETY: arithmetic on one register.
    #[cfg(target_arch = "aarch64")]
    unsafe {
        asm!("and {0}, {0}, #0x7fffffffffff", inout(reg) low, options(pure, nomem, nostack));
    }
    low
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    proptest! {
        #[test]
        fn masked_is_the_index_or_zero(
            index in prop_oneof![0usize..8, any::<usize>()],
            len in prop_oneof![0usize..8, any::<usize>()],
        ) {
            let plain = if index < len { index } else { 0 };
            prop_assert_eq!(masked(index, len), plain);
        }

        #[test]
        fn lookups_answer_as_slices_do(len in 0usize..9, index in 0usize..12) {
            let mut table: Vec<usize> = (0..len).collect();
            let mut same = table.clone();
            prop_assert_eq!(get(&table, index), same.get(index));
            prop_assert_eq!(get_mut(&mut table, index), same.get_mut(index));
        }

        #[test]
        fn lower_half_clears_the_high_bits(addr in any::<u64>()) {
            prop_assert_eq!(lower_half(addr), addr % (1 << 47));
        }
    }

    #[test]
    fn bounds_at_the_edges() {
        for len in [0, 1, 2, usize::MAX] {
            for index in [0, 1, 2, usize::MAX - 1, usize::MAX] {
                assert_eq!(masked(index, len), if index < len { index } else { 0 });
            }
        }
        let end = 1 << 47;
        assert_eq!((lower_half(end - 1), lower_half(end)), (end - 1, 0));
    }
}
