//! What the system calls of a cell ask of the kernel (`rhizo_abi::Services`):
//! console, clocks, memory, FP state and random bytes.

use super::*;

/// In-kernel tests: how long a call goes on before it gives the CPU back,
/// which on a fast machine no call of a test takes.
#[cfg(feature = "ktest")]
pub static CALL_TURN_NS: AtomicU64 = AtomicU64::new(rhizo_sched::SLICE_NS);

/// Most output kept for one cell when the host captures it (spec
/// `isolation`): a cell printing without end cannot fill the kernel heap.
const CAPTURE_MAX: usize = 1 << 20;
/// Output of one cell that may take more of the kernel's reserve than the
/// rest: a cell that prints little is heard beside cells that print much.
const CAPTURE_SMALL: usize = 4 << 10;

/// What a cell printed that nobody took yet.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Captured {
    pub bytes: Vec<u8>,
    /// How many more it printed that were not kept (change
    /// `say-lost-output`).
    pub lost: u64,
}

/// Makes room for `n` more bytes in `capture`, if the kernel has memory to
/// spare for it. Blocks under a balloon report are waited for, as for a
/// cell's frames: that shortage passes.
#[cold]
fn grow(capture: &mut Vec<u8>, n: usize) -> bool {
    let size = (capture.len() + n).max(2 * capture.capacity());
    let parts = if size <= CAPTURE_SMALL { 4 } else { 2 };
    let spare = || memory::spare(size as u64, parts).then_some(());
    if spare().or_else(|| memory::after_report(spare)).is_none() {
        return false;
    }
    let grown = capture.try_reserve(n).is_ok();
    memory::spared(size as u64);
    grown
}

/// What is captured of `bytes` that a cell prints now, for the in-kernel
/// tests.
#[cfg(feature = "ktest")]
pub fn captured(bytes: &[u8]) -> Vec<u8> {
    let mut capture = Captured::default();
    KernelServices {
        capture: Some(&mut capture),
        echo: false,
        random: &mut None,
        fp_in_cpu: false,
    }
    .write_bytes(bytes);
    capture.bytes
}

/// Console output of a cell: echoed to the console and/or copied into
/// `capture`.
pub(super) struct KernelServices<'a> {
    pub(super) capture: Option<&'a mut Captured>,
    pub(super) echo: bool,
    /// The cell's generator, split off the kernel's on first use.
    pub(super) random: &'a mut Option<Generator>,
    /// The calling thread's FP/SIMD state is in the CPU's registers.
    pub(super) fp_in_cpu: bool,
}

impl Console for KernelServices<'_> {
    fn write_bytes(&mut self, bytes: &[u8]) {
        if self.echo {
            BootConsole.write_bytes(bytes);
        }
        // Captured output is kernel heap no meter counts: bounded per cell,
        // grown only while the kernel has memory to spare, and never by an
        // allocation that could fail (and panic); the rest is counted.
        if let Some(Captured {
            bytes: capture,
            lost,
        }) = self.capture.as_deref_mut()
        {
            let mut n = bytes.len().min(CAPTURE_MAX.saturating_sub(capture.len()));
            if n <= capture.capacity() - capture.len() || grow(capture, n) {
                capture.extend_from_slice(&bytes[..n]);
            } else {
                n = 0;
            }
            *lost += (bytes.len() - n) as u64;
        }
    }
}

impl Services for KernelServices<'_> {
    fn log(&mut self, message: core::fmt::Arguments<'_>) {
        use core::fmt::Write;
        let _ = writeln!(rhizo_hal::ConsoleWriter(&mut BootConsole), "{message}");
    }

    fn monotonic_ns(&mut self) -> u64 {
        timer::cycles_to_ns(Counter.cycles()).unwrap_or(0)
    }

    fn realtime_ns(&mut self) -> u64 {
        // No real-time clock yet: the epoch is the boot.
        self.monotonic_ns()
    }

    fn can_store(&mut self, bytes: u64, holds: u64) -> bool {
        cell_may_hold(bytes, holds)
    }

    fn set_aside(&mut self, bytes: u64, counted: u64, holds: u64) -> bool {
        set_aside(bytes, counted, holds)
    }

    fn release(&mut self) {
        memory::release_aside();
    }

    fn make_room(&mut self) {
        closing_gives_way(0);
    }

    /// The frames cells may have, fixed at boot: nothing another cell does
    /// changes it (design D1 of `close-cross-cell-leaks`).
    fn memory(&mut self) -> u64 {
        memory::with_frames(|f| f.usable_frames() as u64).unwrap_or(0) * FRAME_SIZE
    }

    fn save_fp(&mut self, fp: &mut FpState) {
        if self.fp_in_cpu {
            user::fp_save(fp);
        }
    }

    /// The CPU's registers no longer hold the thread's state: they are
    /// loaded from it before its code runs again.
    fn fp_replaced(&mut self) {
        if core::mem::take(&mut self.fp_in_cpu) {
            set_fp_owner(FP_STALE);
        }
    }

    fn return_page(&mut self) -> Option<u64> {
        signals::return_page()
    }

    fn disk_wanted(&mut self, fs: &Fs) {
        volumes::send(now_ns(), Some(fs));
    }

    fn wanted(&mut self, cell: u32) -> bool {
        let taken = taken(crate::arch::cpu::index());
        #[cfg(not(feature = "ktest"))]
        let turn = rhizo_sched::SLICE_NS;
        #[cfg(feature = "ktest")]
        let turn = CALL_TURN_NS.load(Ordering::Relaxed);
        claimed(cell) || now_ns().saturating_sub(taken) >= turn
    }

    fn random(&mut self, out: &mut [u8]) {
        self.random
            .get_or_insert_with(|| RANDOM.with(Batched::split))
            .fill(out);
    }

    /// The one place egress refusals reach the audit log (design D7 and
    /// D18 of `add-cell-hierarchy`), with their destination, as
    /// `tcp 1.2.3.4:443`.
    fn egress_denied(&mut self, cell: u32, proto: rhizo_net::Proto, ip: [u8; 4], port: u16) {
        let proto = match proto {
            rhizo_net::Proto::Tcp => "tcp",
            rhizo_net::Proto::Udp => "udp",
            rhizo_net::Proto::Any => "any",
        };
        let detail = alloc::format!("{proto} {}.{}.{}.{}:{port}", ip[0], ip[1], ip[2], ip[3]);
        // The domain is filled in by the control kernel (0); repeats are
        // folded per cell, kind and second (spec `networking`, "Denial
        // storm").
        crate::audit::caused(
            rhizo_control::audit::Kind::Egress,
            cell,
            0,
            detail.as_bytes(),
        );
    }
}

/// The 16 random bytes of a new cell's stack (`AT_RANDOM`), from the
/// kernel's generator.
pub(super) fn start_random() -> [u8; 16] {
    let mut random = [0u8; 16];
    RANDOM.with(|g| g.fill(&mut random));
    random
}

/// The TLB of a hierarchy no CPU has used yet: nothing to flush (its tag's
/// old translations go on its first entry on each CPU).
pub(super) struct NewSpace;

impl Tlb for NewSpace {
    fn flush_page(&mut self, _: u64) {}
}
