//! Global state shared by the CPUs.

use rhizo_core::sync::SpinLock;

/// A global value with exclusive access through [`Global::with`].
///
/// The kernel runs with interrupts masked, so a CPU only waits for another
/// CPU here; the same CPU asking again is reentrance (for example, the
/// allocator being called while it is already running). That is a bug, and
/// `with` panics instead of deadlocking (`rhizo_core::sync`).
#[derive(Debug)]
pub struct Global<T>(SpinLock<T>);

impl<T> Global<T> {
    /// Creates a new global.
    pub const fn new(value: T) -> Self {
        Self(SpinLock::new(value))
    }

    /// Runs `f` with exclusive access to the value, waiting while another
    /// CPU has it.
    ///
    /// # Panics
    /// If called again from inside `f` on the same CPU.
    pub fn with<R>(&self, f: impl FnOnce(&mut T) -> R) -> R {
        #[cfg(feature = "ktest")]
        crate::cell::takes_lock(&raw const *self as u64);
        // Profile builds account the time a CPU waits here (spec
        // `profiling`); the hook runs only when the lock is held elsewhere.
        #[cfg(feature = "profile")]
        return self.0.with_waiting(
            crate::arch::cpu::index(),
            || crate::cost::scope(rhizo_prof::Part::Lock),
            drop,
            f,
        );
        #[cfg(not(feature = "profile"))]
        self.0.with(crate::arch::cpu::index(), f)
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
    pub fn lock(&self) -> rhizo_core::sync::Guard<'_, T> {
        #[cfg(feature = "ktest")]
        crate::cell::takes_lock(&raw const *self as u64);
        #[cfg(feature = "profile")]
        return self.0.lock_waiting(
            crate::arch::cpu::index(),
            || crate::cost::scope(rhizo_prof::Part::Lock),
            drop,
        );
        #[cfg(not(feature = "profile"))]
        self.0.lock(crate::arch::cpu::index())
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
