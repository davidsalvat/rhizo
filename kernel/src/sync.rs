//! Global state shared by the CPUs.

use rhizo_core::sync::SpinLock;

/// A global value with exclusive access through [`Global::with`].
///
/// The kernel runs with interrupts masked, so a CPU only waits for another
/// CPU here; the same CPU asking again is reentrance (for example, the
/// allocator being called while it is already running). That is a bug, and
/// `with` panics instead of deadlocking (`rhizo_core::sync`).
#[derive(Debug)]
pub struct Global<T>(SpinLock<T>, core::sync::atomic::AtomicU64);

impl<T> Global<T> {
    /// Creates a new global.
    pub const fn new(value: T) -> Self {
        Self(SpinLock::new(value), core::sync::atomic::AtomicU64::new(0))
    }

    /// Runs `f` with exclusive access to the value, waiting while another
    /// CPU has it.
    ///
    /// # Panics
    /// If called again from inside `f` on the same CPU.
    #[track_caller]
    pub fn with<R>(&self, f: impl FnOnce(&mut T) -> R) -> R {
        // Profile builds account the time a CPU waits here (spec
        // `profiling`); the hook runs only when the lock is held elsewhere.
        self.measured(core::panic::Location::caller(), || self.0.lock(crate::arch::cpu::index()), |mut g| f(&mut g))
    }

    #[inline(always)]
    fn measured<G, R>(&self, at: &'static core::panic::Location<'static>, take: impl FnOnce() -> G, f: impl FnOnce(G) -> R) -> R {
        use core::sync::atomic::Ordering::Relaxed;
        let (n0, t0) = (self.1.load(Relaxed), worst::tick());
        let g = take();
        let (n, t) = (self.1.fetch_add(1, Relaxed) - n0, worst::tick() - t0);
        if n > 0 && t > 20_000 {
            worst::note(at, t, n);
        }
        f(g)
    }

    /// Whether this CPU holds it: asking for it again would panic.
    #[cfg_attr(
        not(feature = "cells"),
        allow(dead_code, reason = "used by the cells' sockets")
    )]
    pub fn is_held_here(&self) -> bool {
        self.0.is_held_by(crate::arch::cpu::index())
    }

    /// Exclusive access to the value until the guard is dropped (taken by
    /// a holder only once it turns out to need it), accounted as
    /// [`with`](Self::with) is.
    ///
    /// # Panics
    /// If this CPU holds it already.
    #[cfg(feature = "cells")]
    #[track_caller]
    pub fn lock(&self) -> rhizo_core::sync::Guard<'_, T> {
        self.measured(core::panic::Location::caller(), || self.0.lock(crate::arch::cpu::index()), |g| g)
    }

    /// How often CPUs waited for it.
    #[cfg_attr(
        not(feature = "bench-cell"),
        allow(dead_code, reason = "benchmark metric")
    )]
    #[cfg(feature = "profile")]
    pub fn contention(&self) -> rhizo_core::sync::Contention {
        self.0.contention()
    }

    /// The value, without locking: `&mut self` proves nobody else has it.
    #[cfg(feature = "cells")]
    pub fn get_mut(&mut self) -> &mut T {
        self.0.get_mut()
    }

    /// The value, the lock gone: owning the global proves nobody else has
    /// it.
    #[cfg(feature = "cells")]
    pub fn into_inner(self) -> T {
        self.0.into_inner()
    }
}

/// Temporary: the longest wait at each place that takes a lock.
pub mod worst {
    use core::sync::atomic::{AtomicPtr, AtomicU64, Ordering::Relaxed};
    use core::panic::Location;
    pub struct Slot(pub AtomicPtr<Location<'static>>, pub AtomicU64, pub AtomicU64, pub AtomicU64);
    pub static SLOTS: [Slot; 96] = [const { Slot(AtomicPtr::new(core::ptr::null_mut()), AtomicU64::new(0), AtomicU64::new(0), AtomicU64::new(0)) }; 96];
    pub fn tick() -> u64 {
        #[cfg(target_arch = "x86_64")]
        // SAFETY: reads the counter only.
        return unsafe { core::arch::x86_64::_rdtsc() };
        #[cfg(not(target_arch = "x86_64"))]
        0
    }
    #[cold]
    pub fn note(at: &'static Location<'static>, t: u64, n: u64) {
        let p = core::ptr::from_ref(at).cast_mut();
        for s in &SLOTS {
            let was = s.0.load(Relaxed);
            if was == p || was.is_null() && s.0.compare_exchange(was, p, Relaxed, Relaxed).is_ok_and(|_| true) || s.0.load(Relaxed) == p {
                if s.1.fetch_max(t, Relaxed) < t {
                    s.2.store(n, Relaxed);
                }
                s.3.fetch_add(1, Relaxed);
                return;
            }
        }
    }
    /// The worst places since the last call: (file, line, ticks, overtaken, waits).
    pub fn drain() -> alloc::vec::Vec<(&'static str, u32, u64, u64, u64)> {
        let mut all: alloc::vec::Vec<_> = SLOTS.iter().filter_map(|s| {
            let p = s.0.load(Relaxed);
            // SAFETY: only `note` stores it, from a `&'static Location`.
            let at = unsafe { p.as_ref() }?;
            Some((at.file(), at.line(), s.1.swap(0, Relaxed), s.2.swap(0, Relaxed), s.3.swap(0, Relaxed)))
        }).filter(|s| s.2 > 0).collect();
        all.sort_by_key(|s| core::cmp::Reverse(s.2));
        all
    }
}
