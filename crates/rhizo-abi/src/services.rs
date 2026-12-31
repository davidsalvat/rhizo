//! What system calls ask of the kernel that runs them.

use super::*;

/// What the kernel provides to system calls besides memory. Its `Console`
/// is the cell's standard output and error.
pub trait Services: Console {
    /// Prints a kernel message about the cell (not part of its output).
    fn log(&mut self, message: fmt::Arguments<'_>);
    /// Nanoseconds since boot.
    fn monotonic_ns(&mut self) -> u64;
    /// Nanoseconds since the Unix epoch.
    fn realtime_ns(&mut self) -> u64;
    /// Fills `out` with random bytes.
    fn random(&mut self, out: &mut [u8]);
    /// Asked by a long call of cell `cell` between two pieces: whether it is
    /// to give up the CPU, as the host waits for the cell or its time slice
    /// is over (design D1 of `bound-long-calls`).
    fn wanted(&mut self, _cell: u32) -> bool {
        false
    }
    /// Whether the cell may take `bytes` more memory (pages, or kernel-held
    /// data such as file blocks, names and thread records) without eating
    /// into the memory the kernel keeps for itself; a cell without a memory
    /// limit would then hold `holds` frames, and may have to leave more free
    /// (design D2 of `finite-default-limits`). 0 for one with a limit.
    fn can_store(&mut self, bytes: u64, holds: u64) -> bool;
    /// Sets memory aside for a copy the cell is about to make, until
    /// [`release`](Self::release): `bytes`, if the cell may take them
    /// ([`can_store`](Self::can_store)), asked and held at once, so that no
    /// other CPU is told yes for the same memory, `own` more of what its
    /// memory limit leaves, and `kept` more that is set aside for it beside
    /// that (its queues'). `holds` as in [`can_store`](Self::can_store).
    fn set_aside(&mut self, bytes: u64, own: u64, kept: u64, holds: u64) -> bool;
    /// `frames` of the cell's own part of what is [set
    /// aside](Self::set_aside) count against its limit now
    /// ([`charge_own`](rhizo_mm::cow::Frames::charge_own)).
    fn own_counted(&mut self, _frames: u64) {}
    /// The copy is made, or not: what is still [set
    /// aside](Self::set_aside) for it, if anything, goes back.
    fn release(&mut self);
    /// The cell takes memory its limit has set aside for it: if the kernel
    /// is short, what it holds beyond the limits (connections still
    /// closing) gives way.
    fn make_room(&mut self) {}
    /// The cell prints `bytes` in this call: room for them is made now,
    /// before the call holds the sockets, where the kernel may wait for
    /// it (change `wait-for-promised-room`).
    fn expect_output(&mut self, bytes: u64) {
        let _ = bytes;
    }
    /// The call ends short of what it [expected](Self::expect_output) to
    /// print: room it did not use goes back.
    fn less_output(&mut self) {}
    /// The memory cells share in bytes, for `sysinfo` (fixed at boot).
    fn memory(&mut self) -> u64 {
        0
    }
    /// Brings `fp`, the calling thread's FP/SIMD state, up to date when the
    /// CPU's registers hold a newer copy (the kernel switches them lazily).
    fn save_fp(&mut self, fp: &mut FpState) {
        let _ = fp;
    }
    /// The calling thread's FP/SIMD state in memory replaced the CPU's copy
    /// (`rt_sigreturn`): the CPU's registers no longer hold it.
    fn fp_replaced(&mut self) {}
    /// Whether the cell may make processes (`rhizo run --procs`, design D1 of
    /// `add-cell-processes`).
    fn makes_processes(&mut self) -> bool {
        false
    }
    /// The cell that holds the grants and the network of the calling cell,
    /// `cell`: its lead if it is a process (design D6 of
    /// `add-cell-processes`), else itself.
    #[inline(always)]
    fn party(&mut self, cell: u32) -> u32 {
        cell
    }

    /// The number of the parent of the calling cell, `cell`, if it is a
    /// process; else 0.
    fn parent(&mut self, cell: u32) -> u32 {
        let _ = cell;
        0
    }

    /// Thread `tid` of the calling cell, `cell`, asks for a process, and
    /// waits until the host answers ([`Abi::replied`]); `false` without
    /// memory to ask with. Only where [cells make
    /// them](Self::makes_processes).
    fn fork(&mut self, cell: u32, tid: u32, fork: Fork) -> bool {
        let _ = (cell, tid, fork);
        false
    }
    /// The frame of the AArch64 return page (design D5 of `add-signals`),
    /// with a reference for the mapping that takes it; `None` if there is
    /// none.
    fn return_page(&mut self) -> Option<u64> {
        None
    }
    /// The calling thread waits for the disk of a volume: what the volumes
    /// mounted in `fs` ask for is to be sent.
    fn disk_wanted(&mut self, _files: &rhizo_fs::Tables) {}
    /// Cell `cell`'s call was refused `proto` to `ip`:`port` by its egress
    /// policy or the host's deny floor (`EACCES`): the kernel audits it
    /// (design D7 and D18 of `add-cell-hierarchy`).
    fn egress_denied(&mut self, cell: u32, proto: rhizo_net::Proto, ip: [u8; 4], port: u16) {
        let _ = (cell, proto, ip, port);
    }
    /// The calling cell received a message or a handle from another cell
    /// over a channel: it may now hold a secret, and the kernel sets its
    /// sticky bit (`Cell::exposed`, design D22 of `add-cell-hierarchy`).
    fn received(&mut self) {}
}

/// The kernel's sockets as a system call reaches them: the kernel locks
/// them the first time a call uses them, so calls that use no socket never
/// wait for the calls of other cells that do (design D1 of
/// `split-sockets-lock`).
pub trait Sockets {
    /// The sockets, locked until the end of the call.
    fn net(&mut self) -> &mut rhizo_net::Net;
    /// The cell tree and the grant table with the sockets, for a call that
    /// moves handles over a channel endpoint (`SCM_RIGHTS`, design D9 of
    /// `add-cell-hierarchy`); locked until the end of the call. A call
    /// asks for them before it reaches the sockets any other way, so the
    /// kernel can take its locks in order. `None` where the kernel keeps
    /// no grants: no handle moves.
    ///
    /// Grants whose last socket closed during the call
    /// (`rhizo_net::Net::take_dropped`) are the kernel's to drop from its
    /// table after the call ([`drop_handed_back`]); those of `/run/rhizo`
    /// entries the cell unlinked are dropped by the call itself.
    fn handles(&mut self) -> Option<Handles<'_>> {
        None
    }
    /// Cell `cell` wrote `bytes` to the console: the kernel sends them to
    /// its observers, if it has any (task 2.5 of `add-cell-hierarchy`).
    fn output(&mut self, cell: u32, bytes: &[u8]) {
        let _ = (cell, bytes);
    }
    /// The call made an endpoint the kernel holds for a cell's observer
    /// (`rhizo_net::Net::hold`): [`output`](Self::output) has somewhere to
    /// go from now on.
    fn observing(&mut self) {}
    /// A signal of cell `from` for another (change `add-signals`, design D8), filed
    /// for the kernel to post: whether it was (`false` past the bounds of
    /// `rhizo_cell::signals::Notices`, or where the kernel keeps none).
    fn notify(&mut self, notice: rhizo_cell::signals::Notice, from: u32) -> bool {
        let _ = (notice, from);
        false
    }
}

/// Drops from the grant table the grants whose last socket closed
/// (`rhizo_net::Net::take_dropped`): what was derived from each stays,
/// derived from its source (design D9 of `add-cell-hierarchy`). The
/// kernel calls it after a call that reached the sockets, and before any
/// revocation, so a grant number waiting here never names a grant made
/// since.
pub fn drop_handed_back(grants: &mut rhizo_cap::Grants, net: &mut rhizo_net::Net) {
    for g in net.take_dropped() {
        if let Some(holder) = grants.get(g).map(rhizo_cap::Grant::holder) {
            let _ = grants.unlink(holder, g);
        }
    }
}

/// What [`Sockets::handles`] gives: the cell tree, to check new flows
/// against (design D8 of `add-cell-hierarchy`), the grant table and the
/// sockets.
#[derive(Debug)]
pub struct Handles<'a> {
    pub tree: &'a rhizo_cap::Tree,
    pub grants: &'a mut rhizo_cap::Grants,
    pub net: &'a mut rhizo_net::Net,
}

impl Sockets for rhizo_net::Net {
    fn net(&mut self) -> &mut rhizo_net::Net {
        self
    }
}

/// The kernel's side of a [`Context`] as types, so that calls to it are
/// direct: an indirect branch is one a cell may train where the CPU offers
/// no protection (design D8 of `contain-speculation`).
pub trait Kernel<F: EntryFormat, M: PhysicalMemory, A> {
    type Services: Services;
    type Sockets: Sockets;
    type Pager: Pager<F, M>;
    type Pages: FilePages<M, A>;
    type Files: Files;
}

impl<F: EntryFormat, M: PhysicalMemory, A, S, N, P, G, T> Kernel<F, M, A> for (S, N, P, G, T)
where
    S: Services,
    N: Sockets,
    P: Pager<F, M>,
    G: FilePages<M, A>,
    T: Files,
{
    type Services = S;
    type Sockets = N;
    type Pager = P;
    type Pages = G;
    type Files = T;
}
