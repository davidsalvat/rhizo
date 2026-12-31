//! Agent cells: the cell model, its address space and loading of static
//! Linux executables. Everything works through `rhizo-hal` interfaces and
//! `rhizo-mm` page tables, so it is tested on the host.

#![cfg_attr(not(any(test, feature = "testing")), no_std)]

extern crate alloc;

pub mod args;
pub mod cpu;
pub mod elf;
pub mod images;
pub mod memory;
pub mod procs;
pub mod quota;
pub mod rests;
pub mod signals;
pub mod space;
pub mod threads;
pub mod words;

use quota::Quota;
use rhizo_hal::{PhysicalMemory, Tlb};
use rhizo_mm::paging::{EntryFormat, PageSize, PageTable};
use space::Frames;
use threads::{Thread, Threads};

/// End (exclusive) of the addresses a cell may use or name in a system
/// call (spec `isolation`): the lower half without its last page, as on
/// Linux, so no instruction can end at the last canonical address (a
/// `syscall` there would return to a non-canonical one).
pub const USER_END: u64 = 0x0000_7fff_ffff_f000;
/// Lowest address a cell may have memory at: a null pointer, or a small
/// offset from one, never points at anything (change `refuse-low-addresses`).
pub const USER_START: u64 = 0x1_0000;
/// Top of a cell's stack (exclusive); the stack grows down from here.
pub const STACK_TOP: u64 = USER_END;
/// Most pages the initial stack (strings, `argv`, `envp`, the auxiliary
/// vector) may take. Only the pages it takes are mapped when a cell starts
/// (change `lazy-cell-stack`).
pub const STACK_ARGS_PAGES: u64 = 16;
/// Most the stack grows to below [`STACK_TOP`], a page at a time on first
/// touch (the 8 MiB `RLIMIT_STACK` Linux gives a process).
pub const STACK_LIMIT: u64 = 8 << 20;
/// First address used for anonymous mappings (`mmap`).
pub const MMAP_BASE: u64 = 0x0000_4000_0000_0000;
/// The range the kernel maps a suspended cell's model KV state into, for
/// its snapshot (change `add-accelerators`, design D10): no system call,
/// image or stack of the cell ever maps it, and the kernel maps it only
/// between a capture and the restore that drops it, so the cell never
/// runs with it mapped. 512 GiB, above every anonymous mapping.
pub const KV_BASE: u64 = 0x0000_7f00_0000_0000;
/// End (exclusive) of the KV range.
pub const KV_END: u64 = 0x0000_7f80_0000_0000;

/// Whether `start..end` reaches into the KV range ([`KV_BASE`]).
pub const fn reaches_kv(start: u64, end: u64) -> bool {
    start < KV_END && end > KV_BASE
}

/// Floating-point and SIMD registers, as plain data: on AArch64 `V0`–`V31`
/// (words 0–63), then `FPCR` and `FPSR`; on x86_64 the 512-byte `FXSAVE`
/// image. 16-byte aligned, as `FXSAVE` requires.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(C, align(16))]
pub struct FpState(pub [u64; 66]);

impl FpState {
    /// The state a program starts with on `machine`: all zero, except the
    /// x87 control word (`0x37f`) and `MXCSR` (`0x1f80`) on x86_64, as Linux.
    /// Nothing in it comes from another thread or cell, so the kernel also
    /// loads it to clear the registers (change `lazy-fp-switch`).
    pub const fn initial(machine: elf::Machine) -> Self {
        let mut words = [0u64; 66];
        if matches!(machine, elf::Machine::X86_64) {
            words[0] = 0x37f; // FCW, bytes 0-1
            words[3] = 0x1f80; // MXCSR, bytes 24-27
        }
        Self(words)
    }
}

impl Default for FpState {
    fn default() -> Self {
        Self([0; 66])
    }
}

/// Everything needed to resume a cell's execution, as plain data on both
/// architectures (design decision D2). The AArch64 entry code saves and
/// restores it in place, so its layout is fixed: `pc` at 0, `sp` at 8, `gpr`
/// at 16, `tls` at 264, `flags` at 272, `fp_used` at 280, `fp` at 288.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[repr(C, align(16))]
pub struct Registers {
    /// Program counter.
    pub pc: u64,
    /// User stack pointer.
    pub sp: u64,
    /// General-purpose registers (x0–x30 on AArch64; on x86_64 the order is
    /// rax, rbx, rcx, rdx, rsi, rdi, rbp, r8–r15).
    pub gpr: [u64; 31],
    /// Thread pointer (`TPIDR_EL0` or the `FS` base).
    pub tls: u64,
    /// Processor flags (`SPSR_EL1` or `RFLAGS`).
    pub flags: u64,
    /// Not 0 once the thread has used FP/SIMD since it started or was
    /// restored: the kernel then loads `fp` as it switches to the thread
    /// instead of waiting for its first FP/SIMD instruction to trap
    /// (design D1 of `lazy-fp-switch`). A hint, not state: snapshots leave
    /// it out, and a restored thread traps once, then is switched eagerly.
    /// A whole word, not a `bool`, so that `Registers` stays words without
    /// a niche, and the values that hold it keep their layout and copies
    /// (design D3).
    pub fp_used: u64,
    /// Floating-point and SIMD state.
    pub fp: FpState,
}

/// A cell: plain data, no pointers into kernel memory (spec `cells`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cell {
    /// Identifier, unique while the cell exists.
    pub id: u32,
    /// Its number in its domain, what `getpid` returns (spec `linux-abi`,
    /// identifiers per domain): never another domain's business.
    pub pid: u32,
    /// Its domain (`rhizo_cap::Node::domain`): what kernel state shared
    /// between cells is keyed by, never 0 for a cell of the kernel's tree
    /// (0: no domain, as for cells outside one in host tests).
    pub domain: u32,
    /// Physical address of the cell's root page table.
    pub root: u64,
    /// Its threads (spec `threads`).
    pub threads: Threads,
    /// Start of the heap (end of the loaded image, page aligned).
    pub brk_start: u64,
    /// Current program break.
    pub brk: u64,
    /// Next free address for anonymous mappings.
    pub mmap_next: u64,
    /// Exit status, once the cell has exited.
    pub exit_status: Option<i32>,
    /// What the host lets it use (spec `isolation`, quotas).
    pub quota: Quota,
    /// CPU time it has used, in nanoseconds (counted against
    /// [`Quota::cpu_ns`]).
    pub cpu_ns: u64,
    /// Its copy generation (design D22 of `add-cell-hierarchy`): 0 at
    /// spawn, one more in each copy (a fork, a cell from a template, a
    /// resume or load of a snapshot), unchanged in the source of a fork.
    /// The cell reads it in `/run/rhizo/generation` to learn that it must
    /// reseed the generators it keeps in its memory.
    pub generation: u64,
    /// It reached the network card (and, with handles and views, received
    /// a message, a handle or a view): it may hold a secret, so a template
    /// of it is published only on the host's word (design D22). Sticky,
    /// and kept by its copies.
    pub exposed: bool,
    /// What it may learn of the CPU (change `add-cpu-profile`): kept by
    /// every cell made from it and recorded in its snapshots.
    pub cpu: cpu::Profile,
    /// Saved with tracking (change `diff-save`, design D2): its pages may
    /// carry clean marks, which only such a cell's suspend and resume
    /// look for. Kept by every cell made from it, as are the marks.
    pub tracked: bool,
    /// Its signal state (change `add-signals`, design D2): `None` until it
    /// first changes an action or a mask, sets an alternate stack, arms its
    /// timer or is sent a signal it does not ignore.
    pub signals: Option<alloc::boxed::Box<signals::Signals>>,
    /// Its program ran, here or in the cell a snapshot or copy came from:
    /// it may hold its numbers (`getpid`, `gettid`, a futex owner). Only a
    /// cell that never ran may be [renumbered](Self::renumber) freely.
    pub ran: bool,
}

impl Cell {
    /// A new cell rooted at `root`, about to start at `entry` with stack `sp`;
    /// its first thread's identifier is the cell's.
    pub fn new(id: u32, root: u64, entry: u64, sp: u64, brk_start: u64) -> Self {
        let regs = Registers {
            pc: entry,
            sp,
            ..Registers::default()
        };
        Self {
            id,
            pid: id,
            domain: 0,
            root,
            threads: Threads::new(Thread::new(id, regs)),
            brk_start,
            brk: brk_start,
            mmap_next: MMAP_BASE,
            exit_status: None,
            quota: Quota::DEFAULT,
            cpu_ns: 0,
            generation: 0,
            exposed: false,
            tracked: false,
            cpu: cpu::Profile::HOST,
            signals: None,
            ran: false,
        }
    }

    /// Gives a cell that never [ran](Self::ran) its number in its domain,
    /// and its only thread the same identifier, as thread identifiers
    /// derive from the cell's. What the kernel keeps by the thread's
    /// identifier follows it (its signal entry, the real-time signals
    /// queued for it: a cell may be sent signals before it first runs). A
    /// cell that ran keeps its threads' identifiers, which its program may
    /// have kept: set [`pid`](Self::pid) alone.
    pub fn renumber(&mut self, pid: u32) {
        let old = self.threads.current().tid;
        self.threads.renumber(pid);
        if let Some(s) = self.signals.as_deref_mut() {
            s.renumber(old, pid);
        }
        self.pid = pid;
    }

    /// Its only thread starts another program at `layout` and stack `sp`, in
    /// the hierarchy at `root` (`execve`). Whatever is not of the old program
    /// stays: who the cell is, its limits and what it used, what it may have
    /// learnt ([`exposed`](Self::exposed)).
    pub fn start_program(&mut self, root: u64, layout: &Layout, sp: u64, machine: elf::Machine) {
        self.root = root;
        (self.brk_start, self.brk) = (layout.brk_start, layout.brk_start);
        self.mmap_next = layout.mmap_next;
        let regs = Registers {
            pc: layout.pc,
            sp,
            fp: FpState::initial(machine),
            ..Registers::default()
        };
        // It gets the first thread's identifier, if that one ended before.
        let old = self.threads.current().tid;
        self.threads.start_over(Thread::new(self.pid, regs));
        if let Some(signals) = self.signals.as_deref_mut() {
            signals.renumber(old, self.pid);
            signals.new_program();
        }
    }

    /// Counts `ns` more CPU time; returns whether the cell is still within
    /// its quota.
    pub fn charge_cpu(&mut self, ns: u64) -> bool {
        self.cpu_ns = self.cpu_ns.saturating_add(ns);
        self.cpu_ns < self.quota.cpu_ns || self.quota.cpu_ns == u64::MAX
    }

    /// The registers of the current thread.
    pub fn regs(&self) -> &Registers {
        &self.threads.current().regs
    }

    /// The registers of the current thread, mutably.
    pub fn regs_mut(&mut self) -> &mut Registers {
        &mut self.threads.current_mut().regs
    }
}

/// Creates cell `id` from the static executable `data`: [`load`] then
/// [`start`]. On failure every frame is returned.
#[allow(clippy::too_many_arguments)]
pub fn spawn<F: EntryFormat>(
    id: u32,
    data: &[u8],
    machine: elf::Machine,
    kernel: Option<&PageTable<F>>,
    mem: &mut impl PhysicalMemory,
    frames: &mut impl Frames,
    argv: &[&[u8]],
    envp: &[&[u8]],
    random: [u8; 16],
) -> Result<Cell, elf::ElfError> {
    let image = elf::Image::parse(data, machine)?;
    let pt = load(&image, mem, frames)?;
    start(
        id, &image, machine, pt, kernel, mem, frames, argv, envp, random,
    )
}

/// The part of a spawn that depends only on the executable (design D1 of
/// `add-image-cache`): a new hierarchy holding `image`'s segments and
/// nothing else (no stack, no kernel half). On failure every frame is
/// returned.
pub fn load<F: EntryFormat>(
    image: &elf::Image<'_>,
    mem: &mut impl PhysicalMemory,
    frames: &mut impl Frames,
) -> Result<PageTable<F>, elf::ElfError> {
    let pt =
        PageTable::<F>::new(mem, &mut || frames.alloc()).map_err(|_| elf::ElfError::OutOfMemory)?;
    match image.load(&pt, mem, frames) {
        Ok(()) => Ok(pt),
        Err(e) => {
            space::destroy(pt, mem, frames);
            Err(e)
        }
    }
}

/// Starts cell `id` on `pt`, a hierarchy that holds `image`'s segments
/// (from [`load`], or a copy of one): shares the kernel half of `kernel`
/// when given (as x86_64 needs), builds the initial stack and the first
/// thread. On failure every frame of `pt` is returned.
#[allow(clippy::too_many_arguments)]
pub fn start<F: EntryFormat>(
    id: u32,
    image: &elf::Image<'_>,
    machine: elf::Machine,
    pt: PageTable<F>,
    kernel: Option<&PageTable<F>>,
    mem: &mut impl PhysicalMemory,
    frames: &mut impl Frames,
    argv: &[&[u8]],
    envp: &[&[u8]],
    random: [u8; 16],
) -> Result<Cell, elf::ElfError> {
    let layout = Layout {
        pc: image.entry,
        aux: elf::Aux::of(image, 0),
        brk_start: image.end(),
        mmap_next: MMAP_BASE,
    };
    start_at::<F, true>(
        id, &layout, machine, pt, kernel, mem, frames, argv, envp, random,
    )
}

/// Where a position-independent executable is loaded (design D3 of
/// `add-dynamic-linking`): low, so its heap grows a long way before the
/// mappings at [`MMAP_BASE`], and a multiple of every segment alignment.
pub const PIE_BASE: u64 = 0x0000_0001_0000_0000;

/// A program being mapped from its files' pages into a new hierarchy, a
/// piece at a time (spec `cells`, dynamically linked executables; design D4
/// of `add-cell-processes`): the executable at its own addresses, or at
/// [`PIE_BASE`] if it is position independent, and its interpreter (position
/// independent) at the first mapping address, aligned as it asks; mappings
/// continue above it. It ends in [`give_up`](Self::give_up) or, all pieces
/// mapped, in [`finish`](Self::finish). All its calls take the same `F`.
#[derive(Debug)]
pub struct Load {
    /// Root of the new hierarchy.
    root: u64,
    layout: Layout,
    /// The executable and its interpreter, each with its bias.
    images: [Option<(elf::Image<'static>, u64)>; 2],
    /// The image being mapped, and the place in it.
    image: usize,
    place: (usize, u64),
}

impl Load {
    /// A load of `main` and `interp` with nothing mapped yet.
    pub fn new<F: EntryFormat>(
        main: elf::Image<'_>,
        interp: Option<elf::Image<'_>>,
        mem: &mut impl PhysicalMemory,
        frames: &mut impl Frames,
    ) -> Result<Self, elf::ElfError> {
        use rhizo_mm::{FRAME_SIZE, align_up};
        if interp
            .as_ref()
            .is_some_and(|i| !i.relocatable || i.interpreter().is_some())
        {
            return Err(elf::ElfError::BadInterpreter);
        }
        let bias = if main.relocatable { PIE_BASE } else { 0 };
        main.fits(bias)?;
        let mut layout = Layout {
            pc: main.entry.wrapping_add(bias),
            aux: elf::Aux::of(&main, bias),
            brk_start: main.end() + bias,
            mmap_next: MMAP_BASE,
        };
        let mut images = [Some((main.without_file(), bias)), None];
        if let Some(interp) = interp {
            // Its lowest page at the first mapping address.
            let base = align_up(MMAP_BASE, interp.align).wrapping_sub(interp.span().start);
            interp.fits(base)?;
            layout.pc = interp.entry.wrapping_add(base);
            layout.aux.base = Some(base);
            layout.mmap_next = align_up(interp.end().wrapping_add(base), FRAME_SIZE);
            images[1] = Some((interp.without_file(), base));
        }
        let pt = PageTable::<F>::new(mem, &mut || frames.alloc())
            .map_err(|_| elf::ElfError::OutOfMemory)?;
        Ok(Self {
            root: pt.root(),
            layout,
            images,
            image: 0,
            place: (0, 0),
        })
    }

    /// Maps the next piece, of at most 512 pages. Page `i` of the
    /// executable's file is `page(false, i)`, of the interpreter's
    /// `page(true, i)` (see `elf::Image::map_piece`, which also says what
    /// `code` is for). Returns whether there was one left. After a failure
    /// it can only be [given up](Self::give_up).
    pub fn step<F: EntryFormat, M: PhysicalMemory, A: Frames>(
        &mut self,
        mem: &mut M,
        tlb: &mut impl Tlb,
        frames: &mut A,
        page: &mut impl FnMut(bool, u64, &mut M, &mut A) -> Option<u64>,
        code: &mut impl FnMut(u64),
    ) -> Result<bool, elf::ElfError> {
        while let Some(Some((image, bias))) = self.images.get(self.image) {
            let interp = self.image == 1;
            if image.map_piece(
                &mut self.place,
                *bias,
                &PageTable::<F>::from_root(self.root),
                mem,
                tlb,
                frames,
                &mut |i, m, f| page(interp, i, m, f),
                code,
            )? {
                return Ok(true);
            }
            (self.image, self.place) = (self.image + 1, (0, 0));
        }
        Ok(false)
    }

    /// Where the program will start.
    pub fn layout(&self) -> &Layout {
        &self.layout
    }

    /// The hierarchy as it is so far.
    pub fn table<F: EntryFormat>(&self) -> PageTable<F> {
        PageTable::from_root(self.root)
    }

    /// The hierarchy (its user half only) and where the program starts, once
    /// [`step`](Self::step) said that nothing is left.
    pub fn finish<F: EntryFormat>(self) -> (PageTable<F>, Layout) {
        (PageTable::from_root(self.root), self.layout)
    }

    /// Returns every frame taken so far.
    pub fn give_up<F: EntryFormat>(self, mem: &mut impl PhysicalMemory, frames: &mut impl Frames) {
        space::destroy(PageTable::<F>::from_root(self.root), mem, frames);
    }
}

/// Where a program's images were loaded: what its first thread and its
/// initial stack start from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Layout {
    /// First instruction: the executable's entry, or its interpreter's.
    pub pc: u64,
    /// The auxiliary vector's account of the executable.
    pub aux: elf::Aux,
    /// Start of the heap: the end of the executable, page aligned.
    pub brk_start: u64,
    /// First address for mappings (above the interpreter, if any).
    pub mmap_next: u64,
}

/// [`start`] for any `layout` of images loaded into `pt`. `STATIC` changes
/// nothing in it: it gives each of the two ways to start a cell its own copy
/// of this function and what it calls, compiled into its only caller. Shared
/// between them, it made a static start some 90 instructions slower
/// (`cell.spawn_insns`).
#[allow(clippy::too_many_arguments)]
pub fn start_at<F: EntryFormat, const STATIC: bool>(
    id: u32,
    layout: &Layout,
    machine: elf::Machine,
    pt: PageTable<F>,
    kernel: Option<&PageTable<F>>,
    mem: &mut impl PhysicalMemory,
    frames: &mut impl Frames,
    argv: &[&[u8]],
    envp: &[&[u8]],
    random: [u8; 16],
) -> Result<Cell, elf::ElfError> {
    if layout.pc >= USER_END {
        space::destroy(pt, mem, frames);
        return Err(elf::ElfError::BadEntry(layout.pc));
    }
    if let Some(kernel) = kernel {
        pt.share_upper_half(mem, kernel);
    }
    let aux = elf::Aux {
        hwcap: machine.hwcap(),
        ..layout.aux
    };
    let mut left = None;
    let stack = elf::build_stack(
        &pt,
        mem,
        &mut || frames.alloc(),
        &mut left,
        &aux,
        argv,
        envp,
        random,
    );
    match stack {
        Ok(sp) => {
            let mut cell = Cell::new(id, pt.root(), layout.pc, sp, layout.brk_start);
            cell.mmap_next = layout.mmap_next;
            cell.regs_mut().fp = FpState::initial(machine);
            Ok(cell)
        }
        Err(e) => {
            if let Some(frame) = left {
                frames.free(frame, PageSize::Small);
            }
            space::destroy(pt, mem, frames);
            Err(e)
        }
    }
}

/// Test doubles for host tests.
#[cfg(any(test, feature = "testing"))]
pub mod testing {
    use crate::space::Frames;
    use rhizo_mm::paging::PageSize;
    use rhizo_mm::{FRAME_SIZE, LARGE_PAGE_SIZE};

    std::thread_local! {
        /// This thread holds a lock nothing may be counted or taken under.
        pub static LOCKED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    }
    use std::collections::BTreeMap;
    use std::vec::Vec;

    /// Frames from an endless address range, recycled after their last
    /// reference is dropped, that tracks what is outstanding and panics on a
    /// bad or double free.
    #[derive(Debug)]
    pub struct CountingFrames {
        next_small: u64,
        next_large: u64,
        free_small: Vec<u64>,
        free_large: Vec<u64>,
        /// Live pages: size and number of references.
        live: BTreeMap<u64, (PageSize, u32)>,
        /// References as a whole to each 2 MiB page that another holder
        /// split: together one of each part's.
        wholes: BTreeMap<u64, u32>,
        /// No 2 MiB block is free.
        pub no_large: bool,
        /// Allocations fail once this many are outstanding.
        pub limit: usize,
        /// Most references one page may have (sharing past it panics, as
        /// the kernel's counts would).
        pub max_refs: u32,
        /// What [`Frames::copied`] counted.
        pub copied: u64,
        /// What [`Frames::metered`] answers.
        pub metered: Option<(u64, u64)>,
        /// Kernel memory counted by [`Frames::charge`], and its limit.
        pub kernel: u64,
        pub kernel_limit: u64,
        /// Frames the kernel keeps for itself: [`Frames::credits`] says no.
        pub kept: Vec<u64>,
        /// Times [`Frames::over_limit`] was told.
        pub over_limit: u32,
    }

    /// Builds an ELF file of `kind` (2: executable, 3: shared object) with
    /// the given `(vaddr, flags, contents, mem_size)` segments, each placed
    /// at file offset `0x1000 * (i + 1)`; entry at the first segment.
    pub fn elf(machine: u16, kind: u16, segments: &[(u64, u32, &[u8], u64)]) -> Vec<u8> {
        elf_with(machine, kind, segments, None)
    }

    /// [`elf`] with an interpreter path (`PT_INTERP`, stored at 0x800).
    pub fn elf_with(
        machine: u16,
        kind: u16,
        segments: &[(u64, u32, &[u8], u64)],
        interp: Option<&[u8]>,
    ) -> Vec<u8> {
        const PT_LOAD: u32 = 1;
        const PT_INTERP: u32 = 3;
        let mut e = vec![0u8; 0x1000 * (segments.len() + 1)];
        e[..6].copy_from_slice(b"\x7fELF\x02\x01");
        e[16..18].copy_from_slice(&kind.to_le_bytes());
        e[18..20].copy_from_slice(&machine.to_le_bytes());
        e[24..32].copy_from_slice(&segments[0].0.to_le_bytes());
        e[32..40].copy_from_slice(&64u64.to_le_bytes());
        e[54..56].copy_from_slice(&56u16.to_le_bytes());
        e[56..58].copy_from_slice(&(segments.len() as u16).to_le_bytes());
        for (i, &(vaddr, flags, data, mem_size)) in segments.iter().enumerate() {
            let ph = 64 + i * 56;
            let off = 0x1000 * (i + 1);
            e[ph..ph + 4].copy_from_slice(&PT_LOAD.to_le_bytes());
            e[ph + 4..ph + 8].copy_from_slice(&flags.to_le_bytes());
            e[ph + 8..ph + 16].copy_from_slice(&(off as u64).to_le_bytes());
            e[ph + 16..ph + 24].copy_from_slice(&vaddr.to_le_bytes());
            e[ph + 32..ph + 40].copy_from_slice(&(data.len() as u64).to_le_bytes());
            e[ph + 40..ph + 48].copy_from_slice(&mem_size.to_le_bytes());
            e.resize(e.len().max(off + data.len()), 0);
            e[off..off + data.len()].copy_from_slice(data);
        }
        if let Some(path) = interp {
            let ph = 64 + segments.len() * 56;
            e[ph..ph + 4].copy_from_slice(&PT_INTERP.to_le_bytes());
            e[ph + 8..ph + 16].copy_from_slice(&0x800u64.to_le_bytes());
            let len = path.len() as u64 + 1;
            e[ph + 32..ph + 40].copy_from_slice(&len.to_le_bytes());
            e[0x800..0x800 + path.len()].copy_from_slice(path);
            e[56..58].copy_from_slice(&(segments.len() as u16 + 1).to_le_bytes());
        }
        e
    }

    impl CountingFrames {
        /// Small frames start at 16 MiB, large ones at `large_base` MiB.
        pub fn new(large_base_mib: u64) -> Self {
            Self {
                next_small: 16 << 20,
                next_large: large_base_mib << 20,
                free_small: Vec::new(),
                free_large: Vec::new(),
                live: BTreeMap::new(),
                wholes: BTreeMap::new(),
                no_large: false,
                limit: usize::MAX,
                max_refs: u32::MAX,
                copied: 0,
                metered: None,
                kernel: 0,
                kernel_limit: u64::MAX,
                kept: Vec::new(),
                over_limit: 0,
            }
        }

        /// Pages allocated and not yet freed; one that a holder split
        /// counts by its parts.
        pub fn outstanding(&self) -> usize {
            self.live.len()
        }

        /// The 4 KiB frames of those pages.
        pub fn frames(&self) -> u64 {
            let sizes = self.live.values().map(|(size, _)| size.bytes());
            sizes.sum::<u64>() / FRAME_SIZE
        }

        fn parts(page: u64) -> impl Iterator<Item = u64> {
            (page..page + LARGE_PAGE_SIZE).step_by(FRAME_SIZE as usize)
        }

        fn take(&mut self, size: PageSize) -> Option<u64> {
            assert!(!LOCKED.get(), "a frame taken under a lock");
            if self.live.len() >= self.limit {
                return None;
            }
            let phys = match size {
                PageSize::Small => self.free_small.pop().unwrap_or_else(|| {
                    self.next_small += FRAME_SIZE;
                    self.next_small - FRAME_SIZE
                }),
                _ => self.free_large.pop().unwrap_or_else(|| {
                    self.next_large += LARGE_PAGE_SIZE;
                    self.next_large - LARGE_PAGE_SIZE
                }),
            };
            self.live.insert(phys, (size, 1));
            Some(phys)
        }
    }

    impl Frames for CountingFrames {
        fn over_limit(&mut self) {
            self.over_limit += 1;
        }

        fn alloc(&mut self) -> Option<u64> {
            self.take(PageSize::Small)
        }

        fn alloc_large(&mut self) -> Option<u64> {
            (!self.no_large).then(|| self.take(PageSize::Large))?
        }

        fn free(&mut self, phys: u64, size: PageSize) {
            if let (PageSize::Large, Some(wholes)) = (size, self.wholes.get_mut(&phys)) {
                *wholes -= 1;
                if *wholes == 0 {
                    self.wholes.remove(&phys);
                    Self::parts(phys).for_each(|p| self.free(p, PageSize::Small));
                }
                return;
            }
            let entry = self
                .live
                .get_mut(&phys)
                .unwrap_or_else(|| panic!("bad free of {phys:#x}"));
            assert_eq!(entry.0, size, "bad free of {phys:#x}");
            entry.1 -= 1;
            if entry.1 > 0 {
                return;
            }
            self.live.remove(&phys);
            match size {
                PageSize::Small => self.free_small.push(phys),
                _ => self.free_large.push(phys),
            }
        }

        fn share(&mut self, phys: u64, size: PageSize) {
            if let (PageSize::Large, Some(wholes)) = (size, self.wholes.get_mut(&phys)) {
                *wholes += 1;
                return;
            }
            let refs = &mut self
                .live
                .get_mut(&phys)
                .unwrap_or_else(|| panic!("share of free {phys:#x}"))
                .1;
            assert!(*refs < self.max_refs, "too many references to {phys:#x}");
            *refs += 1;
        }

        fn split(&mut self, phys: u64) -> bool {
            let others = match self.wholes.remove(&phys) {
                // The last one's reference to each part is the caller's now.
                Some(1) => 0,
                Some(n) => {
                    Self::parts(phys).for_each(|p| self.share(p, PageSize::Small));
                    n - 1
                }
                None => {
                    let (size, refs) = self.live.remove(&phys).expect("split of a free page");
                    assert_eq!(size, PageSize::Large, "split of a small page");
                    let part = (PageSize::Small, refs.min(2));
                    self.live.extend(Self::parts(phys).map(|p| (p, part)));
                    refs - 1
                }
            };
            if others > 0 {
                self.wholes.insert(phys, others);
            }
            true
        }

        fn is_shared(&self, phys: u64, size: PageSize) -> bool {
            if let (PageSize::Large, Some(&wholes)) = (size, self.wholes.get(&phys)) {
                let shared = |p| self.live.get(&p).is_some_and(|e| e.1 > 1);
                return wholes > 1 || Self::parts(phys).any(shared);
            }
            self.live.get(&phys).is_some_and(|e| e.1 > 1)
        }

        fn is_shared_run(&self, phys: u64, count: u64) -> bool {
            self.wholes.contains_key(&(phys & !(LARGE_PAGE_SIZE - 1)))
                || (0..count).map(|i| phys + i * FRAME_SIZE).any(|p| {
                    self.is_shared(p, PageSize::Small) || self.is_kept(p) != self.is_kept(phys)
                })
        }

        fn release(&mut self, phys: u64, size: PageSize, back: impl FnOnce(Option<u64>)) {
            let shared = self.is_shared(phys, size);
            let split = size != PageSize::Small && self.wholes.contains_key(&phys);
            let was = if split { self.frames() } else { 0 };
            self.free(phys, size);
            back(match shared {
                true if self.kept.contains(&phys) => None,
                true if split => Some(was - self.frames()),
                true => Some(0),
                false => Some(size.bytes() / FRAME_SIZE),
            });
        }

        fn is_kept(&self, phys: u64) -> bool {
            self.kept.contains(&phys)
        }

        fn try_share(&mut self, phys: u64, size: PageSize) -> bool {
            let full = self.live.get(&phys).is_some_and(|e| e.1 >= self.max_refs);
            if !full {
                self.share(phys, size);
            }
            !full
        }

        fn metered(&self) -> Option<(u64, u64)> {
            self.metered
        }

        fn charge(&mut self, bytes: u64) -> bool {
            assert!(!LOCKED.get(), "{bytes} bytes counted under a lock");
            match self.kernel.checked_add(bytes) {
                Some(more) if more <= self.kernel_limit => {
                    self.kernel = more;
                    true
                }
                _ => false,
            }
        }

        fn credit(&mut self, bytes: u64) {
            self.kernel = self.kernel.saturating_sub(bytes);
        }

        fn copied(&mut self, frames: u64) -> u64 {
            self.copied += frames;
            self.copied
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn register_layout_matches_the_entry_code() {
        let r = super::Registers::default();
        let base = core::ptr::addr_of!(r) as usize;
        assert_eq!(core::ptr::addr_of!(r.sp) as usize - base, 8);
        assert_eq!(core::ptr::addr_of!(r.gpr) as usize - base, 16);
        assert_eq!(core::ptr::addr_of!(r.tls) as usize - base, 264);
        assert_eq!(core::ptr::addr_of!(r.flags) as usize - base, 272);
        assert_eq!(core::ptr::addr_of!(r.fp_used) as usize - base, 280);
        assert_eq!(core::ptr::addr_of!(r.fp) as usize - base, 288);
        assert_eq!(core::mem::align_of::<super::Registers>(), 16);
    }

    use super::*;

    /// A renumbered cell's thread keeps its blocked mask and the signals
    /// pending for it alone: they follow the new identifier.
    #[test]
    fn renumber_takes_the_signal_record_along() {
        use signals::{Info, SIGRTMIN, SIGUSR1};
        let mut cell = Cell::new(5, 0, 0x40_0000, 0x7000_0000, 0x50_0000);
        cell.renumber(1);
        let mut s = alloc::boxed::Box::new(signals::Signals::new());
        s.thread_mut(1).mask = signals::bit(SIGUSR1);
        s.post(SIGUSR1, 1, Info::default()).unwrap();
        s.post(SIGRTMIN, 1, Info::default()).unwrap();
        cell.signals = Some(s);
        cell.renumber(4);
        assert_eq!(cell.threads.current().tid, 4);
        let s = cell.signals.as_deref().unwrap();
        assert_eq!(s.mask(4), signals::bit(SIGUSR1), "the mask follows");
        let both = signals::bit(SIGUSR1) | signals::bit(SIGRTMIN);
        assert_eq!(s.pending_for(4), both, "so do its signals");
        assert_eq!(s.deliverable(4), Some(SIGRTMIN), "SIGUSR1 stays blocked");
    }

    use crate::testing::CountingFrames;
    use rhizo_hal::testing::FakePhysicalMemory;
    use rhizo_mm::paging::{PageFlags, PageSize, X86_64};

    /// The image of a program's file.
    fn parse(file: &[u8]) -> elf::Image<'_> {
        elf::Image::parse_file(file, file.len() as u64, elf::Machine::X86_64).unwrap()
    }

    /// A whole [`Load`], giving back every frame if it fails.
    fn map_program<F: EntryFormat, M: PhysicalMemory, A: Frames>(
        main: elf::Image<'_>,
        interp: Option<elf::Image<'_>>,
        mem: &mut M,
        tlb: &mut impl Tlb,
        frames: &mut A,
        page: &mut impl FnMut(bool, u64, &mut M, &mut A) -> Option<u64>,
        code: &mut impl FnMut(u64),
    ) -> Result<(PageTable<F>, Layout), elf::ElfError> {
        let mut load = Load::new::<F>(main, interp, mem, frames)?;
        loop {
            match load.step::<F, _, _>(mem, tlb, frames, page, code) {
                Ok(true) => {}
                Ok(false) => return Ok(load.finish()),
                Err(e) => {
                    load.give_up::<F>(mem, frames);
                    return Err(e);
                }
            }
        }
    }

    #[test]
    fn spawn_builds_a_runnable_cell_and_failures_leak_nothing() {
        let data = elf::tests::elf(
            62,
            2,
            &[(0x40_0000, 5, b"CODE", 4), (0x40_1000, 6, b"D", 0x1800)],
        );
        let mut mem = FakePhysicalMemory::new();
        let mut frames = CountingFrames::new(1024);
        let kernel = PageTable::<X86_64>::new(&mut mem, &mut || frames.alloc()).unwrap();
        mem.write_u64(kernel.root() + 511 * 8, 0x1234_5003);
        let tables = frames.outstanding();

        let cell = spawn(
            3,
            &data,
            elf::Machine::X86_64,
            Some(&kernel),
            &mut mem,
            &mut frames,
            &[b"a"],
            &[],
            [0; 16],
        )
        .unwrap();
        assert_eq!(
            (cell.id, cell.regs().pc, cell.brk),
            (3, 0x40_0000, 0x40_3000)
        );
        assert!(cell.regs().sp < STACK_TOP && cell.regs().sp.is_multiple_of(16));
        assert_eq!(
            cell.threads.current().tid,
            3,
            "the first thread is the cell's id"
        );
        assert_eq!(
            mem.read_u64(cell.root + 511 * 8),
            0x1234_5003,
            "kernel half shared"
        );
        space::destroy(
            PageTable::<X86_64>::from_root(cell.root),
            &mut mem,
            &mut frames,
        );
        assert_eq!(frames.outstanding(), tables);

        frames.limit = tables + 5; // enough for the tables, not for the stack
        let err = spawn(
            4,
            &data,
            elf::Machine::X86_64,
            Some(&kernel),
            &mut mem,
            &mut frames,
            &[],
            &[],
            [0; 16],
        );
        assert_eq!(err, Err(elf::ElfError::OutOfMemory));
        assert_eq!(frames.outstanding(), tables);
    }

    /// Every page of the user half: address, size, permissions, contents.
    fn pages(mem: &FakePhysicalMemory, root: u64) -> Vec<(u64, PageSize, PageFlags, Vec<u8>)> {
        let mut out = Vec::new();
        PageTable::<X86_64>::from_root(root).for_each_lower_leaf(mem, &mut |v, p, s, f| {
            let mut bytes = vec![0; s.bytes() as usize];
            mem.read_bytes(p, &mut bytes);
            out.push((v, s, f, bytes));
        });
        out
    }

    /// A cell started on a copy of a loaded space (design D2 of
    /// `add-image-cache`) is the cell a direct spawn makes, and cells
    /// started from one loaded space keep their writes to themselves.
    #[test]
    fn a_cell_on_a_loaded_space_is_a_spawned_cell() {
        let data = elf::tests::elf(
            62,
            2,
            &[(0x40_0000, 5, b"CODE", 4), (0x40_1000, 6, b"DATA", 0x1800)],
        );
        let image = elf::Image::parse(&data, elf::Machine::X86_64).unwrap();
        let mut mem = FakePhysicalMemory::new();
        let mut frames = CountingFrames::new(1024);
        let kernel = PageTable::<X86_64>::new(&mut mem, &mut || frames.alloc()).unwrap();
        mem.write_u64(kernel.root() + 511 * 8, 0x1234_5003);
        let tables = frames.outstanding();
        let argv: &[&[u8]] = &[b"a", b"b"];
        let direct = spawn(
            3,
            &data,
            elf::Machine::X86_64,
            Some(&kernel),
            &mut mem,
            &mut frames,
            argv,
            &[b"E=1"],
            [7; 16],
        )
        .unwrap();

        let loaded = load::<X86_64>(&image, &mut mem, &mut frames).unwrap();
        let start_copy = |id, mem: &mut FakePhysicalMemory, frames: &mut CountingFrames| {
            let pt = loaded.clone_lower_half(mem, frames, image.span()).unwrap();
            start(
                id,
                &image,
                elf::Machine::X86_64,
                pt,
                Some(&kernel),
                mem,
                frames,
                argv,
                &[b"E=1"],
                [7; 16],
            )
            .unwrap()
        };
        let a = start_copy(3, &mut mem, &mut frames);
        let b = start_copy(4, &mut mem, &mut frames);
        assert_eq!(
            a,
            Cell {
                root: a.root,
                ..direct.clone()
            },
            "same registers, threads, break"
        );
        assert_eq!(pages(&mem, a.root), pages(&mem, direct.root));
        assert_eq!(
            mem.read_u64(a.root + 511 * 8),
            0x1234_5003,
            "kernel half shared"
        );

        // A write in one cell's data is seen by no other cell of the image.
        let at = |root, virt| {
            PageTable::<X86_64>::from_root(root)
                .translate(&mem, virt)
                .unwrap()
        };
        let (mine, theirs, pristine) = (
            at(a.root, 0x40_1000),
            at(b.root, 0x40_1000),
            at(loaded.root(), 0x40_1000),
        );
        let code = [a.root, b.root, loaded.root()].map(|r| at(r, 0x40_0000).phys);
        assert!(mine.flags.contains(PageFlags::WRITABLE));
        mem.write_u64(mine.phys, 0xbad);
        let data = u64::from_le_bytes(*b"DATA\0\0\0\0");
        assert_eq!(mem.read_u64(theirs.phys), data);
        assert_eq!(mem.read_u64(pristine.phys), data);
        assert!(code.iter().all(|&c| c == code[0]), "code is shared");

        for root in [direct.root, a.root, b.root, loaded.root()] {
            space::destroy(PageTable::<X86_64>::from_root(root), &mut mem, &mut frames);
        }
        assert_eq!(frames.outstanding(), tables, "every frame returned");
    }

    /// A dynamically linked program mapped from its files' pages (designs
    /// D2 and D3 of `add-dynamic-linking`): the executable at
    /// [`PIE_BASE`], its interpreter at the first mapping address, whole
    /// file pages shared (copy-on-write where writable), the page where
    /// `.bss` starts private and cleared; started at the interpreter with
    /// `AT_BASE`. Every frame comes back, also when memory runs out.
    #[test]
    fn a_program_and_its_interpreter_map_from_file_pages() {
        use rhizo_hal::testing::RecordingTlb;
        use std::collections::BTreeMap;
        let mut main = elf::tests::elf_with(
            62,
            3,
            &[
                (0x1000, 5, b"CODE", 4),
                (0x2000, 6, b"DATA", 0x1800),
                (0x5000, 6, b"RELRO", 5),
            ],
            Some(b"/lib/ld.so"),
        );
        main[0x2004..0x2008].copy_from_slice(b"JUNK"); // past the data, in its page
        let ld = elf::tests::elf_with(
            62,
            3,
            &[(0, 5, b"LDSO", 4), (0x1000, 6, b"L", 0x3000)],
            None,
        );
        let [main_image, ld_image] = [&main, &ld].map(|file| parse(file));
        let mut mem = FakePhysicalMemory::new();
        let mut frames = CountingFrames::new(1024);
        let mut tlb = RecordingTlb::default();
        // A page cache: one frame per file page, a reference per mapping.
        let cache = std::cell::RefCell::new(BTreeMap::new());
        let files = [&main, &ld];
        let mut page =
            |interp: bool, i: u64, mem: &mut FakePhysicalMemory, frames: &mut CountingFrames| {
                let known = cache.borrow().get(&(interp, i)).copied();
                let phys = match known {
                    Some(phys) => phys,
                    None => {
                        let phys = frames.alloc()?;
                        mem.zero_frame(phys);
                        let data = files[interp as usize];
                        let lo = (i * 0x1000) as usize;
                        let hi = (lo + 0x1000).min(data.len());
                        memory::write_bytes(mem, phys, &data[lo..hi]);
                        cache.borrow_mut().insert((interp, i), phys);
                        phys
                    }
                };
                frames.share(phys, PageSize::Small);
                Some(phys)
            };
        let (pt, layout) = map_program::<X86_64, _, _>(
            main_image,
            Some(ld_image),
            &mut mem,
            &mut tlb,
            &mut frames,
            &mut page,
            &mut |_| {},
        )
        .unwrap();
        assert_eq!(layout.pc, MMAP_BASE, "the interpreter's entry");
        assert_eq!(layout.aux.entry, PIE_BASE + 0x1000);
        assert_eq!(layout.aux.base, Some(MMAP_BASE));
        assert_eq!(layout.brk_start, PIE_BASE + 0x6000);
        assert_eq!(layout.mmap_next, MMAP_BASE + 0x4000);
        let at = |virt| pt.translate(&mem, virt).unwrap();
        let cached = |interp, i| *cache.borrow().get(&(interp, i)).unwrap();
        let code = at(PIE_BASE + 0x1000);
        assert_eq!(code.phys, cached(false, 1));
        assert!(code.flags.is_executable() && !code.flags.is_writable());
        let data = at(PIE_BASE + 0x2000);
        assert_ne!(data.phys, cached(false, 2), "private: its .bss is cleared");
        assert!(data.flags.is_writable());
        assert_eq!(
            mem.read_u64(data.phys),
            u64::from_le_bytes(*b"DATA\0\0\0\0")
        );
        assert_eq!(mem.read_u64(at(PIE_BASE + 0x3000).phys), 0, ".bss");
        // The page with the data's last bytes is of the file, as on Linux.
        let of_file = |virt| pt.is_file(&mem, virt);
        let pages = [0x1000, 0x2000, 0x3000, 0x5000].map(|page| of_file(PIE_BASE + page));
        assert_eq!(pages, [true, true, false, true]);
        let relro = at(PIE_BASE + 0x5000);
        assert_eq!(relro.phys, cached(false, 3), "shared until written");
        assert!(relro.flags.contains(PageFlags::COPY_ON_WRITE) && !relro.flags.is_writable());
        assert_eq!(at(MMAP_BASE).phys, cached(true, 1));
        assert_eq!(mem.read_u64(at(MMAP_BASE + 0x1000).phys), u64::from(b'L'));
        assert!(pt.translate(&mem, MMAP_BASE + 0x4000).is_none());

        let kernel = PageTable::<X86_64>::new(&mut mem, &mut || frames.alloc()).unwrap();
        let cell = start_at::<X86_64, false>(
            9,
            &layout,
            elf::Machine::X86_64,
            pt,
            Some(&kernel),
            &mut mem,
            &mut frames,
            &[b"prog"],
            &[],
            [0; 16],
        )
        .unwrap();
        assert_eq!(
            (cell.regs().pc, cell.brk, cell.mmap_next),
            (MMAP_BASE, PIE_BASE + 0x6000, MMAP_BASE + 0x4000)
        );
        let mut aux = [0u8; 160]; // argc, argv, envp and the auxiliary vector
        let pt = PageTable::<X86_64>::from_root(cell.root);
        memory::copy_from(&pt, &mem, cell.regs().sp, &mut aux).unwrap();
        let words: Vec<u64> = aux
            .chunks(8)
            .map(|w| u64::from_le_bytes(w.try_into().unwrap()))
            .collect();
        assert!(words.windows(2).any(|w| w == [7, MMAP_BASE]), "AT_BASE");
        assert!(
            words.windows(2).any(|w| w == [9, PIE_BASE + 0x1000]),
            "AT_ENTRY"
        );
        space::destroy(pt, &mut mem, &mut frames);
        let held = cache.borrow().len() + 1; // the cache's pages, the kernel's root
        assert_eq!(
            frames.outstanding(),
            held,
            "every frame of the cell returned"
        );

        // Out of memory part way: nothing is left behind but the cache.
        for limit in 0..40 {
            let before = frames.outstanding();
            frames.limit = before + limit;
            let r = map_program::<X86_64, _, _>(
                parse(&main),
                Some(parse(&ld)),
                &mut mem,
                &mut tlb,
                &mut frames,
                &mut page,
                &mut |_| {},
            );
            frames.limit = usize::MAX;
            match r {
                Ok((pt, _)) => space::destroy(pt, &mut mem, &mut frames),
                Err(e) => assert_eq!(e, elf::ElfError::OutOfMemory),
            }
            assert_eq!(frames.outstanding(), before, "limit {limit}");
        }
    }

    /// Every piece is at most 512 pages; once all are mapped each segment
    /// reads as the file says, and the cuts cost no 2 MiB page. Given up
    /// after any number of pieces, every frame comes back.
    #[test]
    fn a_load_in_pieces_maps_the_whole_program() {
        use rhizo_hal::testing::RecordingTlb;
        let bytes: Vec<u8> = (0..0x21_1234u32).map(|i| (i % 251) as u8 + 1).collect();
        let small = &bytes[..0x2234];
        // The file parts and `.bss` cross into other 2 MiB regions; the
        // program's `.bss` holds one whole.
        let images = [
            [
                (0x1000, 5, &b"CODE"[..], 4),
                (0x1f_f000, 6, &bytes[..], 0x60_1000),
            ],
            [(0, 5, b"LDSO", 4), (0x1f_e000, 6, small, 0x20_3000)],
        ];
        let files = images.map(|s| elf::tests::elf(62, 3, &s));
        let mut mem = FakePhysicalMemory::new();
        let mut frames = CountingFrames::new(1024);
        let mut tlb = RecordingTlb::default();
        let mut page =
            |interp: bool, i: u64, mem: &mut FakePhysicalMemory, frames: &mut CountingFrames| {
                let phys = frames.alloc()?;
                mem.zero_frame(phys);
                let data = &files[interp as usize][(i * 0x1000) as usize..];
                memory::write_bytes(mem, phys, &data[..data.len().min(0x1000)]);
                Some(phys)
            };

        let [main, interp] = [&files[0], &files[1]].map(|file| parse(file));
        let mut load = Load::new::<X86_64>(main, Some(interp), &mut mem, &mut frames).unwrap();
        let mut pieces = Vec::new();
        loop {
            let before = frames.outstanding();
            if !load
                .step::<X86_64, _, _>(&mut mem, &mut tlb, &mut frames, &mut page, &mut |_| {})
                .unwrap()
            {
                break;
            }
            pieces.push(frames.outstanding() - before);
        }
        // With its tables: at most one of each level below the root.
        assert!(pieces.iter().all(|&n| n <= 512 + 3), "{pieces:?}");
        assert!(pieces.iter().any(|&n| n >= 512), "{pieces:?}");
        let (pt, layout) = load.finish::<X86_64>();
        assert_eq!(layout.aux.base, Some(MMAP_BASE));
        let mut large = 0;
        for (segments, base) in images.iter().zip([PIE_BASE, MMAP_BASE]) {
            for &(vaddr, flags, data, size) in segments {
                let mut read = vec![0xffu8; size as usize];
                memory::copy_from(&pt, &mem, base + vaddr, &mut read).unwrap();
                assert!(read[..data.len()] == *data, "{vaddr:#x}: the file's bytes");
                assert!(read[data.len()..].iter().all(|&b| b == 0), "{vaddr:#x}");
                let mut at = base + vaddr;
                while at < base + vaddr + size {
                    let page = pt.translate(&mem, at).unwrap();
                    assert_eq!(page.flags.is_writable(), flags & 2 != 0, "{at:#x}");
                    assert_eq!(page.flags.is_executable(), flags & 1 != 0, "{at:#x}");
                    large += (page.size == PageSize::Large) as u32;
                    at += page.size.bytes();
                }
                assert!(pt.translate(&mem, at).is_none(), "nothing past {at:#x}");
            }
        }
        assert_eq!(large, 1);
        space::destroy(pt, &mut mem, &mut frames);
        assert_eq!(frames.outstanding(), 0);

        // The interpreter's image alone, as a program: small.
        for cut in 0.. {
            let mut load =
                Load::new::<X86_64>(parse(&files[1]), None, &mut mem, &mut frames).unwrap();
            let mut left = true;
            let mut page = |_, i, mem: &mut _, frames: &mut _| page(true, i, mem, frames);
            for _ in 0..cut {
                left = load
                    .step::<X86_64, _, _>(&mut mem, &mut tlb, &mut frames, &mut page, &mut |_| {})
                    .unwrap();
            }
            load.give_up::<X86_64>(&mut mem, &mut frames);
            assert_eq!(frames.outstanding(), 0, "given up after {cut}");
            if !left {
                assert!(cut > 5, "{cut} pieces");
                break;
            }
        }
    }

    #[test]
    fn cell_state_copies_bit_for_bit() {
        let mut cell = Cell::new(7, 0x8000, 0x40_1000, STACK_TOP - 64, 0x60_0000);
        cell.regs_mut().gpr[3] = 0xdead;
        let regs = *cell.regs();
        assert_eq!(regs, *cell.regs());
        assert_eq!(regs.pc, 0x40_1000);
        let copy = cell.clone();
        assert_eq!(copy, cell);
        assert_eq!(copy.brk, copy.brk_start);
    }
}
