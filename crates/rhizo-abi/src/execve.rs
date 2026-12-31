//! `execve`: another program takes the place of the calling one (design D4 of
//! `add-cell-processes`). The new one is built beside the old, a piece at a
//! time, and given back if anything fails; only when it is whole does the
//! cell change, which cannot fail.

use crate::errno::*;
use crate::exec::{ExecError, Loading};
use crate::{Arch, Context, Kernel, Outcome, Services, Sockets, cut, end_call, files, parts_done};
use alloc::boxed::Box;
use alloc::format;
use alloc::vec::Vec;
use rhizo_cell::args::{Args, ArgsError};
use rhizo_cell::elf::{Aux, ElfError, Machine};
use rhizo_cell::space::Frames;
use rhizo_cell::{Cell, memory};
use rhizo_fs::{Files, HeldFile};
use rhizo_hal::{PhysicalMemory, Tlb};
use rhizo_mm::paging::EntryFormat;

/// Bytes of a script's first line that are looked at, as on Linux.
const LINE: usize = 256;
/// Kernel memory a load takes, counted against the cell's memory: its record,
/// and the paths of a script and its interpreter.
const HELD_BYTES: u64 = (size_of::<Exec>() + files::PATH_MAX + LINE) as u64;

/// The arguments of `execveat`; those of `execve` with `AT_FDCWD`.
pub(crate) struct From {
    pub(crate) dir: u64,
    pub(crate) path: u64,
    pub(crate) argv: u64,
    pub(crate) envp: u64,
    pub(crate) flags: u64,
}

/// A program on its way to take the place of its caller.
#[derive(Debug)]
pub(crate) struct Exec {
    loading: Loading,
    args: Args,
    /// What takes the place of `argv[0]` for a script, else empty.
    script: Vec<Vec<u8>>,
    aux: Aux,
    random: [u8; 16],
    /// The new stack pointer, once the strings are there.
    sp: Option<u64>,
    /// See [`crate::Abi::let_replace`].
    pub(crate) replaces: bool,
}

impl Exec {
    pub(crate) fn give_up<F: EntryFormat>(
        self,
        mem: &mut impl PhysicalMemory,
        frames: &mut impl Frames,
    ) {
        self.loading.load.give_up::<F>(mem, frames);
        frames.credit(HELD_BYTES);
    }

    /// Does the next piece, the strings before the images: a failure to read
    /// them is then known early. Returns whether something is left.
    fn step<F: EntryFormat, M: PhysicalMemory, T: Tlb, A: Frames, S: Kernel<F, M, A>>(
        &mut self,
        cx: &mut Context<'_, F, M, T, A, S>,
    ) -> Result<bool, i64> {
        if self.sp.is_none() {
            let script: Vec<&[u8]> = self.script.iter().map(|s| &s[..]).collect();
            let (old, pager) = (&cx.pt, &mut *cx.pager);
            let sp = self.args.step(
                &self.loading.load.table::<F>(),
                cx.mem,
                cx.tlb,
                cx.frames,
                &mut |mem, addr, out| memory::read(old, mem, pager, addr, out),
                &script,
                &self.aux,
                self.random,
            );
            self.sp = sp.map_err(|e| match e {
                ArgsError::Fault => -EFAULT,
                ArgsError::TooBig => -E2BIG,
                ArgsError::OutOfMemory => -ENOMEM,
            })?;
            return Ok(true);
        }
        self.loading
            .step::<F, _, _>(cx.mem, cx.tlb, cx.frames, cx.pages)
            .map_err(|e| ExecError::Elf(e).errno())
    }
}

/// `execve` and `execveat`: starts loading the program `from` names, or goes
/// on with it, `exec`. While it is cut, no code of the cell runs.
#[cold]
#[inline(never)]
pub(crate) fn execve<F: EntryFormat, M: PhysicalMemory, T: Tlb, A: Frames, S: Kernel<F, M, A>>(
    exec: &mut Option<Box<Exec>>,
    cell: &mut Cell,
    cx: &mut Context<'_, F, M, T, A, S>,
    arch: Arch,
    from: &From,
) -> Outcome {
    cell.threads.open = 0;
    let was_cut = parts_done(cell).is_some();
    let outcome = match run(exec, cell, cx, arch, from) {
        Ok(Outcome::Resume) => match cell.signals {
            // The new program has the pending ones to take before it runs.
            Some(_) => Outcome::Signal,
            None => Outcome::Resume,
        },
        Ok(again) => {
            cell.threads.open = cell.threads.current().tid;
            cut(cell, arch, 0);
            again
        }
        Err(e) => {
            if let Some(exec) = exec.take() {
                exec.give_up::<F>(cx.mem, cx.frames);
            }
            end_call(cell, e, was_cut)
        }
    };
    if cx.fs.look(|t| t.has_released()) {
        for h in cx.fs.on(|t| t.take_released()) {
            cx.net.net().release(h);
        }
    }
    outcome
}

/// [`execve`] without what every way out of it does: `Resume` once the new
/// program is there, else what the cell does before the call goes on.
fn run<F: EntryFormat, M: PhysicalMemory, T: Tlb, A: Frames, S: Kernel<F, M, A>>(
    exec: &mut Option<Box<Exec>>,
    cell: &mut Cell,
    cx: &mut Context<'_, F, M, T, A, S>,
    arch: Arch,
    from: &From,
) -> Result<Outcome, i64> {
    // The others would have to end first (task 6.3).
    if cell.threads.len() > 1 {
        return Err(-ENOSYS);
    }
    let machine = match arch {
        Arch::Aarch64 => Machine::Aarch64,
        Arch::X86_64 => Machine::X86_64,
    };
    if exec.is_none() {
        *exec = Some(begin(cx, machine, from)?);
    }
    let now = exec.as_mut().expect("just begun");
    if !now.replaces {
        while now.step(cx)? {
            if cx.services.wanted(cell.id) {
                return Ok(Outcome::Yield);
            }
        }
        return Ok(Outcome::Replace);
    }
    now.replaces = false;
    change_files(cx, now.loading.main())?;
    // From here on nothing fails.
    let Exec { loading, sp, .. } = *exec.take().expect("looked at");
    let (new, layout) = loading.load.finish::<F>();
    new.share_upper_half(cx.mem, &cx.pt);
    cell.start_program(new.root(), &layout, sp.expect("whole"), machine);
    cx.frames.credit(HELD_BYTES);
    Ok(Outcome::Resume)
}

/// Finds the program `from` names, and for a script its interpreter.
fn begin<F: EntryFormat, M: PhysicalMemory, T, A: Frames, S: Kernel<F, M, A>>(
    cx: &mut Context<'_, F, M, T, A, S>,
    machine: Machine,
    from: &From,
) -> Result<Box<Exec>, i64> {
    let opened = |file: rhizo_fs::Result<HeldFile>| file.map_err(|e| ExecError::File(e).errno());
    if from.flags & !(files::AT_EMPTY_PATH | files::AT_SYMLINK_NOFOLLOW) != 0 {
        return Err(-EINVAL);
    }
    let mut path = files::path(cx, from.path)?;
    let mut file = if path.is_empty() && from.flags & files::AT_EMPTY_PATH != 0 {
        path = format!("/dev/fd/{}", from.dir as u32).into_bytes();
        opened(cx.fs.look(|t| t.held_fd(from.dir as u32)))?
    } else {
        let dir = files::dirfd(from.dir)?;
        let is_link = |s: rhizo_fs::Stat| s.kind == rhizo_fs::Kind::Link;
        opened(cx.fs.look(|t| {
            if from.flags & files::AT_SYMLINK_NOFOLLOW != 0
                && t.lstat(dir, &path).is_ok_and(is_link)
            {
                return Err(rhizo_fs::Error::Loop);
            }
            t.held_file(dir, &path)
        }))?
    };
    let mut script = Vec::new();
    if let Some(line) = file.page(0).bytes().strip_prefix(b"#!") {
        let (interp, arg) = first_line(line).ok_or(-ENOEXEC)?;
        file = opened(cx.fs.look(|t| t.held_file(None, &interp)))?;
        if file.page(0).bytes().starts_with(b"#!") {
            return Err(-ENOEXEC);
        }
        script.push(interp);
        script.extend(arg);
        script.push(path);
    }
    if !cx.store(HELD_BYTES) {
        return Err(-ENOMEM);
    }
    let open = |path: &[u8]| cx.fs.look(|t| t.held_file(None, path));
    let loading = Loading::new::<F>(open, file, machine, cx.mem, cx.frames).and_then(|l| {
        match l.load.layout().pc {
            pc if pc < rhizo_cell::USER_END => Ok(l),
            pc => {
                l.load.give_up::<F>(cx.mem, cx.frames);
                Err(ElfError::BadEntry(pc).into())
            }
        }
    });
    let loading = loading.map_err(|e| {
        cx.frames.credit(HELD_BYTES);
        e.errno()
    })?;
    let mut random = [0; 16];
    cx.services.random(&mut random);
    let aux = Aux {
        hwcap: machine.hwcap(),
        ..loading.load.layout().aux
    };
    Ok(Box::new(Exec {
        loading,
        args: Args::new(from.argv, from.envp),
        script,
        aux,
        random,
        sp: None,
        replaces: false,
    }))
}

/// The interpreter and its argument that the first line of a script names
/// after `#!`, read as Linux does: up to a newline, a zero or the file's end,
/// blanks around each left out, the argument whole however many words it has.
/// `None` if it names none, or its name goes past what is looked at.
pub fn first_line(line: &[u8]) -> Option<(Vec<u8>, Option<Vec<u8>>)> {
    let trim = |mut s: &[u8]| -> Vec<u8> {
        while let [b' ' | b'\t', rest @ ..] | [rest @ .., b' ' | b'\t'] = s {
            s = rest;
        }
        s.to_vec()
    };
    let seen = &line[..line.len().min(LINE - 2)];
    let end = seen.iter().position(|b| matches!(b, b'\n' | 0));
    let whole = end.is_some() || seen.len() == line.len();
    let text = &seen[..end.unwrap_or(seen.len())];
    let start = text.iter().position(|b| !matches!(b, b' ' | b'\t'))?;
    let text = &text[start..];
    match text.iter().position(|b| matches!(b, b' ' | b'\t')) {
        None => whole.then(|| (text.to_vec(), None)),
        Some(name) => {
            let arg = trim(&text[name..]);
            Some((text[..name].to_vec(), Some(arg).filter(|a| !a.is_empty())))
        }
    }
}

/// The cell's files as the program of `main` finds them ([`rhizo_fs::Fs::exec`]):
/// unchanged if there is no memory for what that copies.
fn change_files<F: EntryFormat, M: PhysicalMemory, T, A: Frames, S: Kernel<F, M, A>>(
    cx: &mut Context<'_, F, M, T, A, S>,
    main: &HeldFile,
) -> Result<(), i64> {
    if cx.fs.is_shared() {
        if !cx.fs.look(|t| t.has_cloexec()) {
            return cx.fs.exec(main).map_err(files::err);
        }
        if !cx.own_tables() {
            return Err(-ENOMEM);
        }
    }
    let before = cx.held();
    let closed = cx.copying(|cx| cx.fs.exec(main));
    cx.settle(0, before);
    closed.map_err(files::err)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::World;
    use rhizo_cell::signals::{Action, SIG_IGN, SIGHUP, SIGTERM, SIGUSR1, Signals, bit};
    use rhizo_cell::testing::elf_with;
    use rhizo_mm::paging::PageFlags;

    const EXECVE: u64 = 221;
    const EXECVEAT: u64 = 281;
    const CWD: u64 = -100i64 as u64;
    /// Memory of the old program: a string each 256 bytes, the arrays after.
    const OLD: u64 = 0x20_0000;
    const ARGV: u64 = OLD + 0x2000;
    const ENVP: u64 = OLD + 0x3000;
    const CODE: u64 = 0x40_0000;

    /// A program at [`CODE`] whose first bytes are `code`.
    fn program(code: &[u8]) -> Vec<u8> {
        elf_with(183, 2, &[(CODE, 5, code, 0x1000)], None)
    }

    /// A cell with `/bin/new`, and `args` as its `argv`, `A=1` as `envp`.
    fn world(args: &[&str]) -> World {
        let mut w = World::new(crate::Arch::Aarch64);
        w.fs.put_file(b"/bin/new", &program(b"NEW!")).unwrap();
        w.map(
            OLD,
            0x4000,
            PageFlags::USER | PageFlags::WRITABLE | PageFlags::NO_EXECUTE,
        );
        for (i, s) in args.iter().chain(&["A=1"]).enumerate() {
            let at = OLD + 0x100 * (i as u64 + 1);
            w.poke(at, s.as_bytes());
            let slot = if i < args.len() {
                ARGV + i as u64 * 8
            } else {
                ENVP
            };
            w.poke(slot, &at.to_le_bytes());
        }
        w
    }

    /// The call made to its end, as the kernel does: what it returned if it
    /// failed.
    fn exec(w: &mut World, nr: u64, args: &[u64]) -> Result<(), i64> {
        let root = w.cell.root;
        loop {
            w.cell.regs_mut().pc += 4;
            match w.call(nr, args) {
                (_, Outcome::Yield) => {}
                (_, Outcome::Replace) => {
                    assert_eq!(w.cell.root, root, "not before it may");
                    w.abi.let_replace();
                }
                (r, Outcome::Resume | Outcome::Signal) => {
                    assert_eq!(w.cell.threads.open, 0);
                    return if w.cell.root == root { Err(r) } else { Ok(()) };
                }
                other => panic!("{other:?}"),
            }
        }
    }

    fn path(w: &mut World, path: &str) -> u64 {
        w.poke(OLD, &[path.as_bytes(), &[0]].concat());
        OLD
    }

    /// The strings the new program finds on its stack.
    fn argv(w: &World) -> Vec<Vec<u8>> {
        let sp = w.cell.regs().sp;
        let word = |at| u64::from_le_bytes(w.peek(at, 8).try_into().unwrap());
        (1..=word(sp))
            .map(|i| {
                let at = word(sp + i * 8);
                (at..)
                    .map(|a| w.peek(a, 1)[0])
                    .take_while(|&b| b != 0)
                    .collect()
            })
            .collect()
    }

    /// The new program is all there, and nothing of the old one but what a
    /// process keeps.
    #[test]
    fn a_program_takes_the_place_of_another() {
        let mut w = world(&["new", "-v"]);
        let mut signals = Signals::boxed();
        let caught = Action {
            handler: 0x1234,
            ..Action::default()
        };
        let ignored = Action {
            handler: SIG_IGN,
            ..Action::default()
        };
        signals.set_action(SIGUSR1, caught);
        signals.set_action(SIGHUP, ignored);
        let tid = w.cell.threads.current().tid;
        signals.thread_mut(tid).mask = bit(SIGTERM);
        w.cell.signals = Some(signals);
        w.cell.exposed = true;
        let (id, before) = (w.cell.id, w.cell.clone());
        w.cell.regs_mut().gpr = [7; 31];
        w.cell.regs_mut().tls = 9;
        w.cell.threads.current_mut().clear_tid = 0x5000;
        let marked =
            w.fs.open(None, b"/bin/new", rhizo_fs::OpenFlags::default(), 0)
                .unwrap();
        let kept =
            w.fs.open(None, b"/bin/new", rhizo_fs::OpenFlags::default(), 0)
                .unwrap();
        w.fs.cloexec(marked, Some(true)).unwrap();

        let name = path(&mut w, "/bin/new");
        exec(&mut w, EXECVE, &[name, ARGV, ENVP]).unwrap();
        assert_eq!(argv(&w), [b"new".to_vec(), b"-v".to_vec()]);
        assert_eq!(w.peek(CODE, 4), b"NEW!");
        assert!(w.translate(OLD).is_none(), "the old one's memory");
        let regs = w.cell.regs();
        assert_eq!((regs.pc, regs.gpr, regs.tls), (CODE, [0; 31], 0));
        assert_eq!(w.cell.threads.current().clear_tid, 0);
        assert_eq!((w.cell.id, w.cell.pid), (id, before.pid));
        assert!(w.cell.exposed, "what it may have learnt stays");
        let signals = w.cell.signals.as_ref().unwrap();
        assert_eq!(signals.action(SIGUSR1), Action::default());
        assert_eq!(signals.action(SIGHUP), ignored);
        assert_eq!(signals.mask(tid), bit(SIGTERM));
        assert!(w.fs.kind(marked).is_err());
        assert!(w.fs.kind(kept).is_ok());
    }

    /// `/proc/self/exe` is the new program once it is there, which cannot
    /// be written then, and the old one can; after a call that failed, at its
    /// start or at its end, it is still the old one.
    #[test]
    fn proc_self_exe_is_the_new_program() {
        const OPENAT: u64 = 56;
        const ETXTBSY: i64 = 26;
        let mut w = world(&["new"]);
        w.fs.put_file(b"/bin/old", b"OLD").unwrap();
        w.fs.put_file(b"/bin/bad", b"no program").unwrap();
        w.fs.set_program(b"/bin/old");
        let exe = |w: &mut World| {
            let fd = w.fs.open_program(0).unwrap();
            let mut out = vec![0; 1 << 16];
            let n = w.fs.read(fd, &mut out, None).unwrap();
            w.fs.close(fd).unwrap();
            out.truncate(n);
            out
        };
        for (file, argv) in [("/bin/none", ARGV), ("/bin/bad", ARGV), ("/bin/new", 1)] {
            let name = path(&mut w, file);
            exec(&mut w, EXECVE, &[name, argv, ENVP]).unwrap_err();
            assert_eq!(exe(&mut w), b"OLD", "after {file}");
        }
        let name = path(&mut w, "/bin/new");
        exec(&mut w, EXECVE, &[name, ARGV, ENVP]).unwrap();
        assert_eq!(exe(&mut w), program(b"NEW!"));
        w.map(OLD, 0x1000, PageFlags::USER | PageFlags::WRITABLE);
        let name = path(&mut w, "/bin/new");
        assert_eq!(w.call(OPENAT, &[CWD, name, 1]).0, -ETXTBSY);
        let name = path(&mut w, "/bin/old");
        assert!(w.call(OPENAT, &[CWD, name, 1]).0 >= 0);
    }

    /// A script's interpreter gets its argument and the script's path.
    #[test]
    fn a_script_starts_its_interpreter() {
        for (line, want) in [
            ("#!/bin/new\nrest", &["/bin/new", "/s", "x"][..]),
            ("#! \t/bin/new  -a b \t\n", &["/bin/new", "-a b", "/s", "x"]),
            ("#!/bin/new", &["/bin/new", "/s", "x"]),
        ] {
            let mut w = world(&["gone", "x"]);
            w.fs.put_file(b"/s", line.as_bytes()).unwrap();
            let name = path(&mut w, "/s");
            exec(&mut w, EXECVEAT, &[CWD, name, ARGV, ENVP, 0]).unwrap();
            let want: Vec<Vec<u8>> = want.iter().map(|s| s.as_bytes().to_vec()).collect();
            assert_eq!(argv(&w), want, "{line:?}");
        }
    }

    /// An open file starts through its descriptor, its name gone.
    #[test]
    fn a_descriptor_names_a_program() {
        let mut w = world(&["new"]);
        let fd =
            w.fs.open(None, b"/bin/new", rhizo_fs::OpenFlags::default(), 0)
                .unwrap();
        w.fs.unlink(None, b"/bin/new", false).unwrap();
        let name = path(&mut w, "");
        let empty = files::AT_EMPTY_PATH;
        let args = [u64::from(fd), name, ARGV, ENVP, 0];
        assert_eq!(exec(&mut w, EXECVEAT, &args), Err(-ENOENT));
        let args = [u64::from(fd), name, ARGV, ENVP, empty];
        exec(&mut w, EXECVEAT, &args).unwrap();
        assert_eq!(w.peek(CODE, 4), b"NEW!");
    }

    /// What cannot start leaves the old program as it was, its marked
    /// descriptors open, and nothing behind.
    #[test]
    fn a_failure_changes_nothing() {
        let mut w = world(&["x"]);
        for (at, data) in [
            (&b"/text"[..], &b"hello"[..]),
            (b"/empty", b""),
            (b"/deep", b"#!/s"),
            (b"/s", b"#!/bin/new\n"),
            (b"/none", b"#!/nothing\n"),
            (b"/blank", b"#!  \n"),
            (b"/long", &[b"#!".as_slice(), &[b'x'; 400]].concat()),
            (
                b"/orphan",
                &elf_with(183, 3, &[(0x1000, 5, b"O", 1)], Some(b"/ld")),
            ),
            (b"/x86", &elf_with(62, 2, &[(CODE, 5, b"X", 1)], None)),
        ] {
            w.fs.put_file(at, data).unwrap();
        }
        let fd =
            w.fs.open(None, b"/text", rhizo_fs::OpenFlags::default(), 0)
                .unwrap();
        w.fs.cloexec(fd, Some(true)).unwrap();
        let held = (w.frames.outstanding(), w.frames.kernel);
        for (name, error) in [
            ("/nope", ENOENT),
            ("", ENOENT),
            ("/bin", EACCES),
            ("/text", ENOEXEC),
            ("/empty", ENOEXEC),
            ("/deep", ENOEXEC),
            ("/none", ENOENT),
            ("/blank", ENOEXEC),
            ("/long", ENOEXEC),
            ("/orphan", ENOENT),
            ("/x86", ENOEXEC),
        ] {
            let at = path(&mut w, name);
            assert_eq!(
                exec(&mut w, EXECVE, &[at, ARGV, ENVP]),
                Err(-error),
                "{name}"
            );
        }
        let at = path(&mut w, "/bin/new");
        for args in [[0x10, ARGV, ENVP], [at, 0x10, ENVP], [at, ARGV, 0x10]] {
            assert_eq!(exec(&mut w, EXECVE, &args), Err(-EFAULT), "{args:x?}");
        }
        let args = [CWD, at, ARGV, ENVP, 1];
        assert_eq!(exec(&mut w, EXECVEAT, &args), Err(-EINVAL));
        assert!(w.fs.kind(fd).is_ok());
        assert_eq!((w.frames.outstanding(), w.frames.kernel), held);
        exec(&mut w, EXECVE, &[at, ARGV, ENVP]).unwrap();
    }

    /// Cut at each piece, short of memory at each step, or undone for a
    /// suspend: the call goes on, fails, or is made again, and gives back
    /// all it took.
    #[test]
    fn a_cut_or_refused_load_gives_everything_back() {
        let mut limit = 0;
        loop {
            let mut w = world(&["new"]);
            w.services.wanted = true;
            let at = path(&mut w, "/bin/new");
            let held = (w.frames.outstanding(), w.frames.kernel);
            let args = [at, ARGV, ENVP];
            // Once undone half way.
            w.cell.regs_mut().pc += 4;
            assert_eq!(w.call(EXECVE, &args).1, Outcome::Yield);
            assert_ne!(w.cell.threads.open, 0);
            assert!(crate::cut_tests::undo(&mut w));
            assert_eq!((w.frames.outstanding(), w.frames.kernel), held);
            assert_eq!(w.cell.threads.open, 0);
            w.frames.limit = held.0 + limit;
            match exec(&mut w, EXECVE, &args) {
                Ok(()) => break,
                Err(e) => assert_eq!(e, -ENOMEM),
            }
            assert_eq!((w.frames.outstanding(), w.frames.kernel), held);
            limit += 1;
        }
        assert!(limit > 6, "{limit}");
    }

    /// A cell that shares its tables with a copy and may not have its own:
    /// with a descriptor to close it goes on as it was, nothing closed; with
    /// none it starts the next, and copies none.
    #[test]
    fn closing_asks_for_what_it_copies() {
        for marked in [true, false] {
            let mut w = world(&["new"]);
            let read = rhizo_fs::OpenFlags::default();
            let fd = w.fs.open(None, b"/bin/new", read, 0).unwrap();
            w.fs.cloexec(fd, Some(marked)).unwrap();
            let copy = w.fs.clone();
            w.services.no_copies = true;
            let held = (w.frames.outstanding(), w.frames.kernel);
            let at = path(&mut w, "/bin/new");
            let got = exec(&mut w, EXECVE, &[at, ARGV, ENVP]);
            assert!(w.fs.shares_with(&copy) && w.fs.kind(fd).is_ok());
            if marked {
                assert_eq!(got, Err(-ENOMEM));
                assert_eq!((w.frames.outstanding(), w.frames.kernel), held);
                w.services.no_copies = false;
                exec(&mut w, EXECVE, &[at, ARGV, ENVP]).unwrap();
                assert!(w.fs.kind(fd).is_err());
                assert!(copy.kind(fd).is_ok(), "the copy's stays open");
            } else {
                assert_eq!(got, Ok(()));
            }
        }
    }

    /// A saved file may say that the call was cut, after any number of parts:
    /// it is made from its start all the same.
    #[test]
    fn a_forged_count_changes_nothing() {
        let cut = rhizo_cell::threads::Thread::CUT;
        for done in [cut, cut | 1, u32::MAX, 1, cut - 1] {
            for signals in [None, Some(Signals::boxed())] {
                let mut w = world(&["new"]);
                w.cell.signals = signals;
                let held = (w.frames.outstanding(), w.frames.kernel);
                let at = path(&mut w, "/nope");
                w.cell.threads.current_mut().done = done;
                assert_eq!(exec(&mut w, EXECVE, &[at, ARGV, ENVP]), Err(-ENOENT));
                assert_eq!((w.frames.outstanding(), w.frames.kernel), held);
                let at = path(&mut w, "/bin/new");
                w.cell.threads.current_mut().done = done;
                exec(&mut w, EXECVE, &[at, ARGV, ENVP]).unwrap();
                assert_eq!(argv(&w), [b"new".to_vec()]);
                assert_eq!(w.cell.threads.current().done, 0);
            }
        }
    }

    /// Two threads: not yet (task 6.3).
    #[test]
    fn a_cell_with_threads_is_refused() {
        let mut w = world(&["new"]);
        let at = path(&mut w, "/bin/new");
        let regs = *w.cell.regs();
        w.cell.threads.spawn(regs, 0);
        assert_eq!(exec(&mut w, EXECVE, &[at, ARGV, ENVP]), Err(-ENOSYS));
    }
}
