//! What a command of an image starts (design D7 of `add-images`): the file
//! its first word names, found as a shell in the working directory would, and
//! a script's interpreter. The image is hostile input: each step looks up one
//! name.

use crate::exec::Loading;
use crate::{ExecError, FilePages, first_line};
use alloc::string::String;
use alloc::vec::Vec;
use core::fmt;
use rhizo_cell::elf::{ElfError, Machine};
use rhizo_cell::space::Frames;
use rhizo_cell::{Cell, start_at};
use rhizo_fs::{Fs, Kind, PATH_MAX};
use rhizo_hal::{PhysicalMemory, Tlb};
use rhizo_mm::paging::{EntryFormat, PageTable};

/// Programs whose scripts start others: not until a cell can (design D8).
const SHELLS: [&[u8]; 6] = [b"sh", b"ash", b"bash", b"dash", b"ksh", b"zsh"];

/// The program a command starts.
#[derive(Debug, PartialEq, Eq)]
pub struct Program {
    pub file: Vec<u8>,
    pub argv: Vec<Vec<u8>>,
}

/// Why a command starts nothing: of the file named.
#[derive(Debug, PartialEq, Eq)]
pub enum NoStart {
    /// No regular file has this name.
    NotThere(Vec<u8>),
    /// A script without the name of an interpreter.
    NoInterpreter(Vec<u8>),
    /// A script of a shell.
    OfShell(Vec<u8>),
    Refused(Vec<u8>, ExecError),
}

impl fmt::Display for NoStart {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let text = String::from_utf8_lossy;
        let (file, why) = match self {
            Self::NotThere(name) => return write!(f, "the image has no program {}", text(name)),
            Self::NoInterpreter(file) => (file, "names no interpreter after `#!`"),
            Self::OfShell(file) => (
                file,
                "is a script of a shell, which starts other programs, and a cell runs one: name \
                 the program with `--entrypoint`",
            ),
            Self::Refused(file, e) => {
                write!(f, "{} ", text(file))?;
                return match e {
                    ExecError::Elf(ElfError::NotElf) => f.write_str("is no program"),
                    ExecError::Elf(ElfError::BadInterpreter) => {
                        f.write_str("needs a dynamic linker that is not there, or no good one")
                    }
                    ExecError::Elf(ElfError::OutOfMemory) => f.write_str("is too large to start"),
                    ExecError::Elf(e) => write!(f, "cannot start: {e:?}"),
                    ExecError::File(e) => write!(f, "cannot be read: {e:?}"),
                };
            }
        };
        write!(f, "{} {why}", text(file))
    }
}

/// Whether a word of `text` names a shell: `/bin/sh`, `/usr/bin/env sh`.
pub fn is_shell(text: &[u8]) -> bool {
    let mut words = text.split(|b| matches!(b, b' ' | b'\t'));
    words.any(|w| SHELLS.contains(&w.rsplit(|&b| b == b'/').next().unwrap_or_default()))
}

/// The program of a command being looked for.
#[derive(Debug)]
pub struct Lookup {
    argv: Vec<Vec<u8>>,
    path: Vec<u8>,
    /// Where the next directory of `path` starts: past its end if none does.
    at: usize,
}

impl Lookup {
    /// For `argv`, which has a first word, with `path` the value of `PATH`.
    pub fn new(argv: Vec<Vec<u8>>, path: &[u8]) -> Self {
        let path = path.to_vec();
        Self { argv, path, at: 0 }
    }

    /// Looks up the next name in `fs`; `None` if there are more. Once it
    /// gave something it is over.
    pub fn step(&mut self, fs: &Fs) -> Option<Result<Program, NoStart>> {
        let name = &self.argv[0];
        let file = if name.contains(&b'/') {
            self.at = self.path.len() + 1;
            name.clone()
        } else {
            let mut dirs = self.path[self.at..].split(|&b| b == b':');
            let dir = dirs.next().unwrap_or_default();
            self.at += dir.len() + 1;
            match dir {
                b"" => name.clone(),
                dir => [dir, b"/", name].concat(),
            }
        };
        let is_file = |s: rhizo_fs::Stat| s.kind == Kind::File;
        // As Linux, which passes over a name too long.
        if file.len() < PATH_MAX && fs.stat(None, &file).is_ok_and(is_file) {
            return Some(self.program(fs, file));
        }
        (self.at > self.path.len()).then(|| Err(NoStart::NotThere(self.argv[0].clone())))
    }

    /// `file`, or the interpreter it names if it is a script.
    fn program(&mut self, fs: &Fs, file: Vec<u8>) -> Result<Program, NoStart> {
        let mut argv = core::mem::take(&mut self.argv);
        let head = match fs.held_file(None, &file) {
            Ok(held) => held.page(0),
            Err(e) => return Err(NoStart::Refused(file, ExecError::File(e))),
        };
        let Some(line) = head.bytes().strip_prefix(b"#!") else {
            return Ok(Program { file, argv });
        };
        let Some((interpreter, arg)) = first_line(line) else {
            return Err(NoStart::NoInterpreter(file));
        };
        if is_shell(&interpreter) || arg.as_ref().is_some_and(|a| is_shell(a)) {
            return Err(NoStart::OfShell(file));
        }
        let script = [Some(interpreter.clone()), arg, Some(file)];
        argv.splice(..1, script.into_iter().flatten());
        let file = interpreter;
        Ok(Program { file, argv })
    }
}

/// A command on its way to a cell of its own: looked up, then loaded a piece
/// at a time. It is ended by [`finish`](Self::finish) or
/// [`give_up`](Self::give_up), which give back what it took.
#[derive(Debug)]
pub struct Starting {
    lookup: Lookup,
    loading: Option<(Program, Loading)>,
}

impl Starting {
    /// [`Lookup::new`].
    pub fn new(argv: Vec<Vec<u8>>, path: &[u8]) -> Self {
        Self {
            lookup: Lookup::new(argv, path),
            loading: None,
        }
    }

    /// Looks up the next name in `fs`, or maps the next piece of the program
    /// it found there with pages from `pages`. Returns whether something is
    /// left.
    pub fn step<F: EntryFormat, M: PhysicalMemory, A: Frames>(
        &mut self,
        fs: &Fs,
        machine: Machine,
        mem: &mut M,
        tlb: &mut impl Tlb,
        frames: &mut A,
        pages: &mut impl FilePages<M, A>,
    ) -> Result<bool, NoStart> {
        if let Some((program, loading)) = &mut self.loading {
            let left = loading.step::<F, _, _>(mem, tlb, frames, pages);
            return left.map_err(|e| NoStart::Refused(program.file.clone(), e.into()));
        }
        let Some(found) = self.lookup.step(fs) else {
            return Ok(true);
        };
        let program = found?;
        let main = fs.held_file(None, &program.file).map_err(ExecError::File);
        match main.and_then(|main| {
            Loading::new::<F>(|path| fs.held_file(None, path), main, machine, mem, frames)
        }) {
            Ok(loading) => self.loading = Some((program, loading)),
            Err(e) => return Err(NoStart::Refused(program.file, e)),
        }
        Ok(true)
    }

    /// Cell `id` of the program, once no step is left, with the path it was
    /// found at. On failure every frame is returned.
    #[allow(clippy::too_many_arguments)]
    pub fn finish<F: EntryFormat>(
        self,
        id: u32,
        machine: Machine,
        kernel: Option<&PageTable<F>>,
        mem: &mut impl PhysicalMemory,
        frames: &mut impl Frames,
        envp: &[&[u8]],
        random: [u8; 16],
    ) -> Result<(Cell, Vec<u8>), NoStart> {
        let (Program { file, argv }, loading) = self.loading.expect("no step is left");
        let argv: Vec<&[u8]> = argv.iter().map(Vec::as_slice).collect();
        let (pt, layout) = loading.load.finish::<F>();
        match start_at::<F, false>(
            id, &layout, machine, pt, kernel, mem, frames, &argv, envp, random,
        ) {
            Ok(cell) => Ok((cell, file)),
            Err(e) => Err(NoStart::Refused(file, e.into())),
        }
    }

    /// Returns every frame taken so far.
    pub fn give_up<F: EntryFormat>(self, mem: &mut impl PhysicalMemory, frames: &mut impl Frames) {
        if let Some((_, loading)) = self.loading {
            loading.load.give_up::<F>(mem, frames);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{PageCache, exec};
    use proptest::prelude::*;
    use rhizo_cell::memory;
    use rhizo_cell::testing::{CountingFrames, elf_with};
    use rhizo_hal::testing::{FakePhysicalMemory, RecordingTlb};
    use rhizo_mm::paging::Aarch64;

    /// What `name` starts with `path`, and in how many steps.
    fn starts(fs: &Fs, name: &str, path: &str) -> (Result<String, String>, usize) {
        let mut lookup = Lookup::new(alloc::vec![name.into(), b"x".to_vec()], path.as_bytes());
        let mut steps = 1;
        let found = loop {
            match lookup.step(fs) {
                Some(found) => break found,
                None => steps += 1,
            }
        };
        let argv = |p: Program| {
            let argv = p.argv.join(&b' ');
            [p.file, argv]
                .map(|w| String::from_utf8(w).unwrap())
                .join(": ")
        };
        (found.map(argv).map_err(|e| alloc::format!("{e}")), steps)
    }

    /// One name a step, whatever `PATH` holds; one too long is passed over,
    /// links that go round end, and a script starts its interpreter only once.
    #[test]
    fn each_step_looks_up_one_name() {
        let mut fs = Fs::new();
        fs.mkdir(None, b"/bin").unwrap();
        fs.mkdir(None, b"/bin/dir").unwrap();
        fs.put_file(b"/bin/app", b"x").unwrap();
        fs.put_file(b"/bin/one", b"#!/bin/two -a b\n").unwrap();
        fs.put_file(b"/bin/two", b"#!/bin/app\n").unwrap();
        fs.symlink(b"/round", None, b"/round").unwrap();
        let app = || Ok("/bin/app: app x".into());
        assert_eq!(starts(&fs, "app", "/bin"), (app(), 1));
        assert_eq!(starts(&fs, "app", "/no:/round::/bin:/no"), (app(), 4));
        let long = "/bin/dir/..".repeat(400) + ":/bin";
        assert_eq!(starts(&fs, "app", &long), (app(), 2));
        let two = "/bin/two: /bin/two -a b /bin/one x";
        assert_eq!(starts(&fs, "one", "/bin"), (Ok(two.into()), 1));

        let none = |name| Err(alloc::format!("the image has no program {name}"));
        assert_eq!(starts(&fs, "dir", "/bin"), (none("dir"), 1));
        assert_eq!(starts(&fs, "/round", "/bin:/no"), (none("/round"), 1));
        assert_eq!(starts(&fs, "gone", &":".repeat(999)), (none("gone"), 1000));
    }

    /// A command started in steps is the cell that `exec` makes of the same
    /// program, though its file is gone meanwhile; one that is refused, or
    /// given up at any step, leaves no frame behind.
    #[test]
    fn a_start_in_steps_is_the_same_cell() {
        let machine = Machine::Aarch64;
        // Its `.bss` crosses into another 2 MiB region, where a piece ends.
        let app = elf_with(
            183,
            2,
            &[(0x40_0000, 5, b"CODE", 4), (0x5f_f000, 6, b"D", 0x3000)],
            None,
        );
        let mut fs = Fs::new();
        fs.mkdir(None, b"/bin").unwrap();
        fs.put_file(b"/bin/app", &app).unwrap();
        fs.put_file(b"/bin/text", b"no program").unwrap();
        let mut mem = FakePhysicalMemory::new();
        let mut frames = CountingFrames::new(1024);
        let mut pages = PageCache::new();
        let mut tlb = RecordingTlb::default();
        let env: [&[u8]; 1] = [b"A=1"];
        let words = |name: &str| alloc::vec![name.into(), b"-v".to_vec()];
        let whole = exec::<Aarch64, _, _>(
            7,
            machine,
            &fs,
            b"/bin/app",
            None,
            &mut mem,
            &mut tlb,
            &mut frames,
            &mut pages,
            &[b"app", b"-v"],
            &env,
            [1; 16],
        );
        let whole = whole.unwrap();
        let took = frames.outstanding();

        let mut steps = 0;
        for cut in 0.. {
            let mut fs = fs.clone();
            let mut start = Starting::new(words("app"), b"/no:/bin");
            let (before, mut left) = (frames.outstanding(), true);
            for i in 0..cut {
                left = start
                    .step::<Aarch64, _, _>(
                        &fs,
                        machine,
                        &mut mem,
                        &mut tlb,
                        &mut frames,
                        &mut pages,
                    )
                    .unwrap();
                if i == 1 {
                    fs.unlink(None, b"/bin/app", false).unwrap();
                }
                if !left {
                    break;
                }
            }
            if left {
                start.give_up::<Aarch64>(&mut mem, &mut frames);
                assert_eq!(frames.outstanding(), before, "given up after {cut}");
                continue;
            }
            let made =
                start.finish::<Aarch64>(7, machine, None, &mut mem, &mut frames, &env, [1; 16]);
            let (cell, file) = made.unwrap();
            assert_eq!(file, b"/bin/app");
            assert_eq!(cell.regs(), whole.regs());
            assert_eq!((cell.brk, cell.mmap_next), (whole.brk, whole.mmap_next));
            assert_eq!(frames.outstanding(), 2 * took);
            let read = |cell: &Cell| {
                let mut out = alloc::vec![0; (0x7fff_ffff_f000 - cell.regs().sp) as usize];
                let pt = PageTable::<Aarch64>::from_root(cell.root);
                memory::copy_from(&pt, &mem, cell.regs().sp, &mut out).unwrap();
                out
            };
            assert_eq!(read(&cell), read(&whole), "its stack");
            steps = cut;
            break;
        }
        assert!(steps > 3, "two names and the pieces: {steps}");

        let before = frames.outstanding();
        for (name, why) in [
            ("text", "/bin/text is no program"),
            ("gone", "the image has no program gone"),
        ] {
            let mut start = Starting::new(words(name), b"/bin");
            let refused = loop {
                match start.step::<Aarch64, _, _>(
                    &fs,
                    machine,
                    &mut mem,
                    &mut tlb,
                    &mut frames,
                    &mut pages,
                ) {
                    Ok(left) => assert!(left),
                    Err(e) => break e,
                }
            };
            start.give_up::<Aarch64>(&mut mem, &mut frames);
            assert_eq!(alloc::format!("{refused}"), why);
            assert_eq!(frames.outstanding(), before);
        }
    }

    const RX: u32 = 5;
    const RW: u32 = 6;

    /// A program with a writable part of `memory` bytes, and one it needs.
    fn program(memory: u64, needs: Option<&[u8]>) -> Vec<u8> {
        let parts: [(u64, u32, &[u8], u64); 2] = [
            (0x40_0000, RX, b"code", 0x1000),
            (0x60_0000, RW, b"data", memory),
        ];
        elf_with(183, 2, &parts, needs)
    }

    /// Starts `/app` of `files`; every frame is back when it is refused.
    fn started(files: &[(&str, &[u8])]) -> Result<(), String> {
        let mut fs = Fs::new();
        for (path, data) in files {
            fs.put_file(path.as_bytes(), data).unwrap();
        }
        let mut mem = FakePhysicalMemory::new();
        let mut frames = CountingFrames::new(1024);
        (frames.no_large, frames.limit) = (true, 256);
        let mut pages = PageCache::new();
        let mut tlb = RecordingTlb::default();
        let machine = Machine::Aarch64;
        let mut start = Starting::new(alloc::vec![b"/app".to_vec()], b"");
        loop {
            match start.step::<Aarch64, _, _>(
                &fs,
                machine,
                &mut mem,
                &mut tlb,
                &mut frames,
                &mut pages,
            ) {
                Ok(true) => {}
                Ok(false) => break,
                Err(e) => {
                    start.give_up::<Aarch64>(&mut mem, &mut frames);
                    while pages.trim(&mut frames) {}
                    assert_eq!(frames.outstanding(), 0);
                    return Err(alloc::format!("{e}"));
                }
            }
        }
        let made = start.finish::<Aarch64>(1, machine, None, &mut mem, &mut frames, &[], [0; 16]);
        made.map(drop).map_err(|e| alloc::format!("{e}"))
    }

    #[test]
    fn what_cannot_start_says_why() {
        let refuses = |files: &[(&str, &[u8])], why: &str| {
            assert_eq!(started(files).unwrap_err(), why);
        };
        refuses(&[("/app", b"words")], "/app is no program");
        let huge = program(1 << 40, None);
        refuses(&[("/app", &huge)], "/app is too large to start");
        let needs = program(0x1000, Some(b"/ld.so"));
        let none = "/app needs a dynamic linker that is not there, or no good one";
        refuses(&[("/app", &needs)], none);
        refuses(&[("/app", &needs), ("/ld.so", b"words")], none);
        assert_eq!(started(&[("/app", &program(0x1000, None))]), Ok(()));
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(512))]

        /// A program, or the one it needs, with some bytes of its headers
        /// changed: a cell, or an error; never a panic.
        #[test]
        fn a_hostile_program_is_a_cell_or_refused(
            changes in prop::collection::vec(
                (any::<bool>(), 0usize..64 + 3 * 56, prop_oneof![any::<u8>(), 0u8..8, Just(255)]),
                1..5,
            ),
        ) {
            let parts: [(u64, u32, &[u8], u64); 2] =
                [(0, RX, b"code", 0x1000), (0x2000, RW, b"d", 0x1800)];
            let mut files = [program(0x3000, Some(b"/ld")), elf_with(183, 3, &parts, None)];
            for (which, at, byte) in changes {
                files[usize::from(which)][at] = byte;
            }
            let _ = started(&[("/app", &files[0]), ("/ld", &files[1])]);
        }
    }
}
