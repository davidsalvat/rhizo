//! Starting a program from the cell's files (spec `cells`, dynamically
//! linked executables): the executable, and the interpreter it names, mapped
//! from their files' pages as Linux's `execve` maps them.

use crate::errno::*;
use crate::pages::FilePages;
use alloc::vec::Vec;
use core::cell::RefCell;
use rhizo_cell::elf::{ElfError, Image, Machine};
use rhizo_cell::space::Frames;
use rhizo_cell::{Cell, Load, start_at};
use rhizo_fs::{Fs, HeldFile};
use rhizo_hal::{PhysicalMemory, Tlb};
use rhizo_mm::paging::{EntryFormat, PageTable};

/// Why a program cannot start from the cell's files.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExecError {
    /// The executable's path names no regular file.
    File(rhizo_fs::Error),
    /// The executable (or its interpreter: [`ElfError::BadInterpreter`])
    /// cannot run.
    Elf(ElfError),
}

impl From<ElfError> for ExecError {
    fn from(e: ElfError) -> Self {
        Self::Elf(e)
    }
}

impl ExecError {
    /// The error Linux gives, as a system call returns it.
    pub(crate) fn errno(self) -> i64 {
        match self {
            // What is no regular file, or lies in a view.
            Self::File(rhizo_fs::Error::IsDir | rhizo_fs::Error::NoDevice) => -EACCES,
            Self::File(e) => crate::files::err(e),
            Self::Elf(ElfError::OutOfMemory) => -ENOMEM,
            Self::Elf(ElfError::BadInterpreter) => -ENOENT,
            Self::Elf(_) => -ENOEXEC,
        }
    }
}

/// A program being loaded from the cell's files, a piece at a time (design
/// D4 of `add-cell-processes`). It holds its files as they were at the
/// start: a write to one meanwhile is not seen.
#[derive(Debug)]
pub(crate) struct Loading {
    pub(crate) load: Load,
    main: HeldFile,
    interp: Option<HeldFile>,
}

impl Loading {
    /// The executable `main` and its interpreter (`PT_INTERP`, which `open` gives),
    /// with nothing mapped yet.
    pub(crate) fn new<F: EntryFormat>(
        open: impl FnOnce(&[u8]) -> rhizo_fs::Result<HeldFile>,
        main: HeldFile,
        machine: Machine,
        mem: &mut impl PhysicalMemory,
        frames: &mut impl Frames,
    ) -> Result<Self, ExecError> {
        let head = main.page(0);
        let mut two = Vec::new();
        let image = match Image::parse_file(head.bytes(), main.size(), machine) {
            // Its headers may go on in the next page, and no further.
            Err(ElfError::Truncated) if main.size() > head.bytes().len() as u64 => {
                let next = main.page(1);
                two.try_reserve_exact(head.bytes().len() + next.bytes().len())
                    .map_err(|_| ElfError::OutOfMemory)?;
                two.extend_from_slice(head.bytes());
                two.extend_from_slice(next.bytes());
                Image::parse_file(&two, main.size(), machine)?
            }
            image => image?,
        };
        let mut interp = None;
        let interp_head;
        let interp_image = match image.interpreter() {
            None => None,
            Some(path) => {
                let file = open(path).map_err(|_| ElfError::BadInterpreter)?;
                interp_head = file.page(0);
                let image = Image::parse_file(interp_head.bytes(), file.size(), machine);
                interp = Some(file);
                Some(image.map_err(|_| ElfError::BadInterpreter)?)
            }
        };
        let load = Load::new::<F>(image, interp_image, mem, frames)?;
        Ok(Self { load, main, interp })
    }

    /// The executable's file.
    pub(crate) fn main(&self) -> &HeldFile {
        &self.main
    }

    /// Maps the next piece ([`Load::step`]) with pages from `pages`.
    pub(crate) fn step<F: EntryFormat, M: PhysicalMemory, A: Frames>(
        &mut self,
        mem: &mut M,
        tlb: &mut impl Tlb,
        frames: &mut A,
        pages: &mut impl FilePages<M, A>,
    ) -> Result<bool, ElfError> {
        // Both callbacks reach the page source.
        let pages = RefCell::new(pages);
        let (main, interp) = (&self.main, &self.interp);
        self.load.step::<F, _, _>(
            mem,
            tlb,
            frames,
            &mut |of_interp, i, mem, frames| {
                let file = if of_interp { interp.as_ref()? } else { main };
                pages.borrow_mut().frame(&file.page(i), mem, frames)
            },
            &mut |phys| pages.borrow_mut().code(phys),
        )
    }
}

/// Starts cell `id` running the executable at `path` in `fs` with `argv`
/// and `envp`: maps it and its interpreter (`PT_INTERP`, also from `fs`)
/// with their pages from `pages`, shares the kernel half of `kernel` when
/// given, and builds the stack and the first thread. On failure every frame
/// is returned.
#[allow(clippy::too_many_arguments)]
pub fn exec<F: EntryFormat, M: PhysicalMemory, A: Frames>(
    id: u32,
    machine: Machine,
    fs: &Fs,
    path: &[u8],
    kernel: Option<&PageTable<F>>,
    mem: &mut M,
    tlb: &mut impl Tlb,
    frames: &mut A,
    pages: &mut impl FilePages<M, A>,
    argv: &[&[u8]],
    envp: &[&[u8]],
    random: [u8; 16],
) -> Result<Cell, ExecError> {
    let main = fs.held_file(None, path).map_err(ExecError::File)?;
    let mut loading =
        Loading::new::<F>(|path| fs.held_file(None, path), main, machine, mem, frames)?;
    loop {
        match loading.step::<F, _, _>(mem, tlb, frames, pages) {
            Ok(true) => {}
            Ok(false) => break,
            Err(e) => {
                loading.load.give_up::<F>(mem, frames);
                return Err(e.into());
            }
        }
    }
    let (pt, layout) = loading.load.finish::<F>();
    Ok(start_at::<F, false>(
        id, &layout, machine, pt, kernel, mem, frames, argv, envp, random,
    )?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::PageCache;
    use rhizo_cell::testing::{CountingFrames, elf_with};
    use rhizo_cell::{MMAP_BASE, PIE_BASE, memory, space};
    use rhizo_hal::testing::{FakePhysicalMemory, RecordingTlb};
    use rhizo_mm::paging::Aarch64;

    struct Machine {
        fs: Fs,
        mem: FakePhysicalMemory,
        frames: CountingFrames,
        cache: PageCache,
    }

    impl Machine {
        fn exec(&mut self, path: &[u8]) -> Result<Cell, ExecError> {
            exec::<Aarch64, _, _>(
                7,
                rhizo_cell::elf::Machine::Aarch64,
                &self.fs,
                path,
                None,
                &mut self.mem,
                &mut RecordingTlb::default(),
                &mut self.frames,
                &mut self.cache,
                &[path],
                &[b"LD_LIBRARY_PATH=/opt"],
                [1; 16],
            )
        }

        fn read(&self, cell: &Cell, at: u64) -> [u8; 4] {
            let mut out = [0; 4];
            let pt = PageTable::<Aarch64>::from_root(cell.root);
            memory::copy_from(&pt, &self.mem, at, &mut out).unwrap();
            out
        }
    }

    /// A program and its interpreter start from the cell's files; two
    /// cells of it map pages of their own; what cannot start says why and leaves
    /// nothing behind.
    #[test]
    fn programs_start_from_the_cells_files() {
        let ld_path = b"/lib/ld-linux-aarch64.so.1";
        let prog = elf_with(
            183,
            3,
            &[(0x1000, 5, b"MAIN", 4), (0x2000, 6, b"D", 0x2000)],
            Some(ld_path),
        );
        let ld = elf_with(
            183,
            3,
            &[(0, 5, b"LDSO", 4), (0x1000, 6, b"L", 0x1000)],
            None,
        );
        let mut fs = Fs::new();
        fs.put_file(b"/usr/bin/prog", &prog).unwrap();
        fs.put_file(ld_path, &ld).unwrap();
        let fixed = elf_with(183, 2, &[(0x40_0000, 5, b"STAT", 4)], None);
        fs.put_file(b"/usr/bin/static", &fixed).unwrap();
        let orphan = elf_with(183, 3, &[(0x1000, 5, b"O", 1)], Some(b"/lib/missing.so"));
        fs.put_file(b"/usr/bin/orphan", &orphan).unwrap();
        fs.put_file(b"/etc/passwd", b"root:x:0:0::/:/bin/sh")
            .unwrap();
        let mut m = Machine {
            fs,
            mem: FakePhysicalMemory::new(),
            frames: CountingFrames::new(1024),
            cache: PageCache::new(),
        };

        let a = m.exec(b"/usr/bin/prog").unwrap();
        let b = m.exec(b"/usr/bin/prog").unwrap();
        assert_eq!(a.regs().pc, MMAP_BASE, "the interpreter runs first");
        assert_eq!(
            (a.brk, a.mmap_next),
            (PIE_BASE + 0x4000, MMAP_BASE + 0x2000)
        );
        assert_eq!(&m.read(&a, PIE_BASE + 0x1000), b"MAIN");
        assert_eq!(&m.read(&a, MMAP_BASE), b"LDSO");
        let code = |c: &Cell| {
            PageTable::<Aarch64>::from_root(c.root)
                .translate(&m.mem, MMAP_BASE)
                .unwrap()
                .phys
        };
        assert_ne!(code(&a), code(&b), "each cell counts its own");
        let s = m.exec(b"/usr/bin/static").unwrap();
        assert_eq!((s.regs().pc, s.mmap_next), (0x40_0000, MMAP_BASE));
        assert_eq!(&m.read(&s, 0x40_0000), b"STAT");

        let held = m.frames.outstanding();
        let refused = [
            (
                &b"/usr/bin/orphan"[..],
                ExecError::Elf(ElfError::BadInterpreter),
            ),
            (b"/usr/bin/none", ExecError::File(rhizo_fs::Error::NotFound)),
            (b"/usr/bin", ExecError::File(rhizo_fs::Error::IsDir)),
            (b"/etc/passwd", ExecError::Elf(ElfError::NotElf)),
        ];
        for (path, error) in refused {
            assert_eq!(m.exec(path).unwrap_err(), error);
        }
        assert_eq!(m.frames.outstanding(), held, "nothing left behind");

        for cell in [a, b, s] {
            space::destroy(
                PageTable::<Aarch64>::from_root(cell.root),
                &mut m.mem,
                &mut m.frames,
            );
        }
        m.cache.trim(&mut m.frames);
        assert_eq!(m.frames.outstanding(), 0);
    }

    /// A program of 64 segments whose headers end in the second page of its
    /// file starts, every segment in place; headers past that page do not.
    #[test]
    fn program_headers_may_end_in_the_second_page() {
        let segments: Vec<(u64, u32, &[u8], u64)> = (0..64)
            .map(|i| (0x40_0000 + i * 0x2000, 4, &b"DATA"[..], 4))
            .collect();
        let at = |phoff: usize| {
            let mut file = elf_with(183, 2, &segments, None);
            let mut headers = file[64..64 + 64 * 56].to_vec();
            // The first segment's bytes were in the second page: it takes
            // the next one's, which are the same.
            headers[8..16].copy_from_slice(&0x2000u64.to_le_bytes());
            file[phoff..phoff + headers.len()].copy_from_slice(&headers);
            file[32..40].copy_from_slice(&(phoff as u64).to_le_bytes());
            file
        };
        let mut fs = Fs::new();
        // As `bun compile` places them: they end at 760 + 64 * 56 = 4344.
        fs.put_file(b"/prog", &at(760)).unwrap();
        fs.put_file(b"/past", &at(0x2000 - 64 * 56 + 8)).unwrap();
        let mut m = Machine {
            fs,
            mem: FakePhysicalMemory::new(),
            frames: CountingFrames::new(1024),
            cache: PageCache::new(),
        };
        let cell = m.exec(b"/prog").unwrap();
        for &(vaddr, ..) in &segments {
            assert_eq!(&m.read(&cell, vaddr), b"DATA", "{vaddr:#x}");
        }
        assert_eq!(
            m.exec(b"/past").unwrap_err(),
            ExecError::Elf(ElfError::Truncated)
        );
    }

    /// A program written over or removed between two pieces of its load, with
    /// its interpreter, is the one it was when the load began; given up at
    /// any piece, every frame comes back.
    #[test]
    fn a_load_in_pieces_keeps_its_files() {
        // Its file part and its `.bss` cross into other 2 MiB regions, where
        // a piece ends.
        const DATA: u64 = 0x1f_f000;
        let long = vec![7u8; 0x2234];
        let old: [(u64, u32, &[u8], u64); 2] = [(0, 5, b"CODE", 4), (DATA, 6, &long, 0x20_3000)];
        let new: [(u64, u32, &[u8], u64); 1] = [(0, 5, b"EVIL", 4)];
        for (cut, change) in (0..).flat_map(|n| [(n, true), (n, false)]) {
            let mut fs = Fs::new();
            fs.put_file(b"/prog", &elf_with(183, 3, &old, Some(b"/ld")))
                .unwrap();
            fs.put_file(b"/ld", &elf_with(183, 3, &old, None)).unwrap();
            let mut mem = FakePhysicalMemory::new();
            let mut frames = CountingFrames::new(1024);
            let mut cache = PageCache::new();
            let machine = rhizo_cell::elf::Machine::Aarch64;
            let main = fs.held_file(None, b"/prog").unwrap();
            let mut load = Loading::new::<Aarch64>(
                |path| fs.held_file(None, path),
                main,
                machine,
                &mut mem,
                &mut frames,
            )
            .unwrap();
            let mut tlb = RecordingTlb::default();
            let mut left = true;
            for _ in 0..cut {
                left = load
                    .step::<Aarch64, _, _>(&mut mem, &mut tlb, &mut frames, &mut cache)
                    .unwrap();
            }
            if change {
                fs.put_file(b"/prog", &elf_with(183, 3, &new, None))
                    .unwrap();
                fs.unlink(None, b"/ld", false).unwrap();
                while load
                    .step::<Aarch64, _, _>(&mut mem, &mut tlb, &mut frames, &mut cache)
                    .unwrap()
                {}
                let (pt, _) = load.load.finish::<Aarch64>();
                for base in [PIE_BASE, MMAP_BASE] {
                    let mut code = [0; 4];
                    memory::copy_from(&pt, &mem, base, &mut code).unwrap();
                    assert_eq!(&code, b"CODE", "changed after {cut}");
                    let mut data = vec![0; long.len() + 1];
                    memory::copy_from(&pt, &mem, base + DATA, &mut data).unwrap();
                    assert!(data[..long.len()] == long && data[long.len()] == 0);
                }
                space::destroy(pt, &mut mem, &mut frames);
            } else {
                load.load.give_up::<Aarch64>(&mut mem, &mut frames);
            }
            cache.trim(&mut frames);
            assert_eq!(frames.outstanding(), 0, "after {cut}");
            if !left {
                assert!(cut > 8, "{cut} pieces");
                break;
            }
        }
    }

    /// Memory running out at any step of a start, among them the tables of a
    /// data segment whose file part and `.bss` share the first page of a new
    /// 2 MiB region, and those of the stack, gives back every frame once.
    #[test]
    fn a_start_short_of_memory_gives_every_frame_back_once() {
        let mut fs = Fs::new();
        let segments: [(u64, u32, &[u8], u64); 2] =
            [(0x40_0000, 5, b"CODE", 4), (0x80_0000, 6, b"DATA", 0x2000)];
        fs.put_file(b"/prog", &elf_with(183, 2, &segments, None))
            .unwrap();
        let mut m = Machine {
            fs,
            mem: FakePhysicalMemory::new(),
            frames: CountingFrames::new(1024),
            cache: PageCache::new(),
        };
        let mut limit = 0;
        let cell = loop {
            m.frames.limit = limit;
            match m.exec(b"/prog") {
                Ok(cell) => break cell,
                Err(e) => assert_eq!(e, ExecError::Elf(ElfError::OutOfMemory)),
            }
            m.cache.trim(&mut m.frames);
            assert_eq!(m.frames.outstanding(), 0, "limit {limit}");
            limit += 1;
        };
        assert!(limit > 8, "each step ran out once");
        assert_eq!(&m.read(&cell, 0x80_0000), b"DATA");
        let pt = PageTable::<Aarch64>::from_root(cell.root);
        space::destroy(pt, &mut m.mem, &mut m.frames);
        m.cache.trim(&mut m.frames);
        assert_eq!(m.frames.outstanding(), 0);
    }

    /// Finding S18: an entry point past the cell's addresses, the
    /// executable's or its interpreter's, is refused (entering there would
    /// fault in the kernel on x86_64) and leaves nothing behind.
    #[test]
    fn entry_points_outside_the_cell_are_refused() {
        let ld_path = b"/lib/ld.so";
        let bad = 0x40_0000_0000_0000u64;
        let mut ld = elf_with(183, 3, &[(0, 5, b"LDSO", 4)], None);
        ld[24..32].copy_from_slice(&bad.to_le_bytes());
        let prog = elf_with(183, 3, &[(0x1000, 5, b"MAIN", 4)], Some(ld_path));
        let mut fixed = elf_with(183, 2, &[(0x40_0000, 5, b"STAT", 4)], None);
        fixed[24..32].copy_from_slice(&0x8000_0000_0000u64.to_le_bytes());
        let mut fs = Fs::new();
        fs.put_file(b"/prog", &prog).unwrap();
        fs.put_file(ld_path, &ld).unwrap();
        fs.put_file(b"/static", &fixed).unwrap();
        let mut m = Machine {
            fs,
            mem: FakePhysicalMemory::new(),
            frames: CountingFrames::new(1024),
            cache: PageCache::new(),
        };
        assert_eq!(
            m.exec(b"/prog").unwrap_err(),
            ExecError::Elf(ElfError::BadEntry(bad.wrapping_add(MMAP_BASE)))
        );
        assert_eq!(
            m.exec(b"/static").unwrap_err(),
            ExecError::Elf(ElfError::BadEntry(0x8000_0000_0000))
        );
        m.cache.trim(&mut m.frames);
        assert_eq!(m.frames.outstanding(), 0, "nothing left behind");
    }

    proptest::proptest! {
        /// A program and an interpreter with any bytes changed (the cell
        /// may have written both): `exec` refuses them leaving nothing
        /// behind, or starts a cell whose pages are its own, in the lower
        /// half, never writable and executable at once, and all given back
        /// when it ends.
        #[test]
        fn tampered_programs_start_safely_or_not_at_all(
            prog_edits in proptest::collection::vec((0usize..0x900, proptest::prelude::any::<u8>()), 0..4),
            ld_edits in proptest::collection::vec((0usize..0x900, proptest::prelude::any::<u8>()), 0..4),
        ) {
            let ld_path = b"/lib/ld.so";
            let mut prog = elf_with(
                183,
                3,
                &[(0x1000, 5, b"MAIN", 4), (0x2000, 6, b"D", 0x2000)],
                Some(ld_path),
            );
            let mut ld = elf_with(183, 3, &[(0, 5, b"LDSO", 4), (0x1000, 6, b"L", 0x1000)], None);
            for (bytes, edits) in [(&mut prog, &prog_edits), (&mut ld, &ld_edits)] {
                for &(at, b) in edits {
                    bytes[at] = b;
                }
            }
            let mut fs = Fs::new();
            fs.put_file(b"/prog", &prog).unwrap();
            fs.put_file(ld_path, &ld).unwrap();
            let mut m = Machine {
                fs,
                mem: FakePhysicalMemory::new(),
                frames: CountingFrames::new(1 << 16),
                cache: PageCache::new(),
            };
            m.frames.limit = 256;
            if let Ok(cell) = m.exec(b"/prog") {
                let pt = PageTable::<Aarch64>::from_root(cell.root);
                pt.for_each_lower_leaf(&m.mem, &mut |virt, _, size, flags| {
                    assert!(virt + size.bytes() <= rhizo_cell::USER_END, "{virt:#x}");
                    assert!(!(flags.is_writable() && flags.is_executable()), "W^X at {virt:#x}");
                });
                proptest::prop_assert!(cell.regs().pc < rhizo_cell::USER_END);
                space::destroy(pt, &mut m.mem, &mut m.frames);
            }
            m.cache.trim(&mut m.frames);
            proptest::prop_assert_eq!(m.frames.outstanding(), 0, "every frame back");
        }
    }
}
