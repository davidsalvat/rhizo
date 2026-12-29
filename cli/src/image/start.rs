//! From an image's files to a template (design D1 of `add-images`): the
//! program is loaded into a memory of this process, and that cell captured
//! before its first instruction. Nothing of the image runs here.

use super::layers::{Dir, Tree, What};
use super::saved::Start;
use crate::shown;
use rhizo_abi::{ExecError, FilePages, exec, first_line, own_copy};
use rhizo_cell::elf::{ElfError, Machine};
use rhizo_cell::space::WxRanges;
use rhizo_fs::{Error, Fs, Kept, Kind, Page, Place};
use rhizo_hal::{PhysicalMemory, Tlb};
use rhizo_mm::FRAME_SIZE;
use rhizo_mm::cow::Frames;
use rhizo_mm::paging::{Aarch64, EntryFormat, PageSize, X86_64};
use rhizo_snapshot::{Handles, Snapshot, crc32c};
use std::net::Ipv4Addr;

/// Docker's, for an image that has none.
const PATH: &[u8] = b"PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin";
/// The name `uname` gives.
const HOSTNAME: &str = "rhizo";
/// Programs whose scripts start others: not until a cell can (design D8).
const SHELLS: [&[u8]; 6] = [b"sh", b"ash", b"bash", b"dash", b"ksh", b"zsh"];

/// What the command line says of the program and its files.
#[derive(Debug, Default)]
pub struct Asked<'a> {
    pub entrypoint: Option<&'a [u8]>,
    /// Instead of the image's `CMD`, unless empty.
    pub args: &'a [Vec<u8>],
    /// `NAME=VALUE`, over the image's.
    pub env: &'a [Vec<u8>],
    pub files: &'a [(Vec<u8>, Vec<u8>)],
    pub dns: &'a [Ipv4Addr],
}

/// A program to start: its file, arguments and environment.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Program {
    pub file: Vec<u8>,
    pub argv: Vec<Vec<u8>>,
    pub env: Vec<Vec<u8>>,
}

/// The snapshot file of a cell of `tree` about to start what `image` and
/// `asked` say, and what to tell of it first.
pub fn template(
    tree: &Tree,
    image: &Start,
    asked: &Asked<'_>,
    machine: Machine,
    random: [u8; 16],
) -> Result<(Vec<u8>, Option<String>), String> {
    let (fs, program) = prepared(tree, image, asked)?;
    // It may only change place with the last of what it runs, which is all
    // that many images ask of it.
    let shell = is_shell(&program.file).then(|| {
        format!(
            "the command is {}, a shell: a cell runs one program, so what it starts may fail: \
             `--entrypoint` names the program itself",
            shown(&program.file)
        )
    });
    let bytes = match machine {
        Machine::X86_64 => captured::<X86_64>(&fs, &program, machine, random),
        Machine::Aarch64 => captured::<Aarch64>(&fs, &program, machine, random),
    }?;
    Ok((bytes, shell))
}

/// Whether a word of `text` names a shell: `/bin/sh`, `/usr/bin/env sh`.
fn is_shell(text: &[u8]) -> bool {
    let mut words = text.split(|b| matches!(b, b' ' | b'\t'));
    words.any(|w| SHELLS.contains(&w.rsplit(|&b| b == b'/').next().unwrap_or_default()))
}

/// The files the cell starts with, in its working directory, and its
/// program.
pub(super) fn prepared(
    tree: &Tree,
    image: &Start,
    asked: &Asked<'_>,
) -> Result<(Fs, Program), String> {
    let mut fs = Fs::new();
    put(&mut fs, tree.root(), &mut Vec::new())?;
    let servers = asked.dns.iter().map(|a| format!("nameserver {a}\n"));
    for (path, data) in [
        ("/etc/hosts", format!("127.0.0.1\tlocalhost {HOSTNAME}\n")),
        ("/etc/hostname", format!("{HOSTNAME}\n")),
        ("/etc/resolv.conf", servers.collect()),
    ] {
        // One that is a link goes, and what it names stays as it is.
        match fs.unlink(None, path.as_bytes(), false) {
            Ok(()) | Err(Error::NotFound) => {}
            Err(e) => return Err(at(path.as_bytes(), e)),
        }
        let put = fs.put_file(path.as_bytes(), data.as_bytes());
        put.map_err(|e| at(path.as_bytes(), e))?;
    }
    for (path, data) in asked.files {
        fs.put_file(path, data).map_err(|e| at(path, e))?;
    }
    let dir = image.working_dir.as_deref().filter(|d| !d.is_empty());
    enter(&mut fs, dir.unwrap_or("/").as_bytes())?;
    let program = program(&fs, image, asked)?;
    kernel_dir(&mut fs)?;
    Ok((fs, program))
}

/// Makes `/run/rhizo` as the kernel does for a new cell. After all else, so
/// that it finds whatever could have put a name of the image there.
fn kernel_dir(fs: &mut Fs) -> Result<(), String> {
    if fs.lstat(None, b"/run").is_ok_and(|s| s.kind != Kind::Dir) {
        return Err("/run of the image is no directory".into());
    }
    if fs.lstat(None, b"/run/rhizo").is_ok() {
        return Err("/run/rhizo is the kernel's: no file or working directory goes there".into());
    }
    let made = fs.rhizo_dir();
    made.and_then(|()| fs.rhizo_put(Place::Inbox, Kept::Inbox))
        .map_err(|e| at(b"/run/rhizo", e))
}

/// Puts what `dir` of the image holds in directory `path` of `fs`.
fn put(fs: &mut Fs, dir: &Dir, path: &mut Vec<u8>) -> Result<(), String> {
    for (name, node) in &dir.names {
        let len = path.len();
        path.push(b'/');
        path.extend_from_slice(name);
        let made = match &node.what {
            What::Dir(_) => fs.mkdir(None, path),
            What::File(data) => fs.put_file(path, data),
            What::Link(target) => fs.symlink(target, None, path),
        };
        made.map_err(|e| at(path, e))?;
        if let What::Dir(below) = &node.what {
            put(fs, below, path)?;
        }
        path.truncate(len);
    }
    Ok(())
}

/// Makes directory `path` with those above it, and goes there.
fn enter(fs: &mut Fs, path: &[u8]) -> Result<(), String> {
    if path.contains(&0) {
        return Err("the image's working directory has a zero byte".into());
    }
    let ends = (1..path.len()).filter(|&i| path[i] == b'/');
    for end in ends.chain([path.len()]) {
        match fs.mkdir(None, &path[..end]) {
            Ok(()) | Err(Error::Exists) => {}
            Err(e) => return Err(at(&path[..end], e)),
        }
    }
    fs.chdir(path).map_err(|e| at(path, e))
}

/// What starts, found in `fs` as a shell in its working directory would.
fn program(fs: &Fs, image: &Start, asked: &Asked<'_>) -> Result<Program, String> {
    let words = |of: &Option<Vec<String>>| -> Vec<Vec<u8>> {
        let of = of.iter().flatten();
        of.map(|word| word.clone().into_bytes()).collect()
    };
    let mut argv = match asked.entrypoint {
        Some(program) => vec![program.to_vec()],
        None => words(&image.entrypoint),
    };
    match (asked.args, asked.entrypoint) {
        ([], None) => argv.extend(words(&image.cmd)),
        (args, _) => argv.extend_from_slice(args),
    }
    let mut env = Vec::new();
    for var in words(&image.env).iter().chain(asked.env) {
        if matches!(var.iter().position(|&b| b == b'='), None | Some(0)) {
            return Err(format!(
                "{} in the environment is no NAME=VALUE",
                shown(var)
            ));
        }
        env.retain(|old: &Vec<u8>| name(old) != name(var));
        env.push(var.clone());
    }
    let hostname = format!("HOSTNAME={HOSTNAME}");
    for default in [PATH, b"HOME=/root", hostname.as_bytes()] {
        if value(&env, name(default)).is_none() {
            env.push(default.to_vec());
        }
    }
    if argv.iter().chain(&env).any(|s| s.contains(&0)) {
        return Err("a zero byte in the image's command or environment".into());
    }
    let Some(first) = argv.first() else {
        return Err("the image names no command: give one after `--`".into());
    };
    let file = found(fs, first, value(&env, b"PATH").unwrap_or_default())
        .ok_or_else(|| format!("the image has no program {}", shown(first)))?;
    let head = fs.held_file(None, &file).map_err(|e| at(&file, e))?.page(0);
    let Some(line) = head.bytes().strip_prefix(b"#!") else {
        return Ok(Program { file, argv, env });
    };
    let bad = || format!("{} names no interpreter after `#!`", shown(&file));
    let (interpreter, arg) = first_line(line).ok_or_else(bad)?;
    if is_shell(&interpreter) || arg.as_ref().is_some_and(|a| is_shell(a)) {
        return Err(format!(
            "{} is a script of a shell, which starts other programs, and a cell runs one: name \
             the program with `--entrypoint`",
            shown(&file)
        ));
    }
    let script = [Some(interpreter.clone()), arg, Some(file)];
    argv.splice(..1, script.into_iter().flatten());
    Ok(Program {
        file: interpreter,
        argv,
        env,
    })
}

/// The file a command `name` starts.
fn found(fs: &Fs, name: &[u8], path: &[u8]) -> Option<Vec<u8>> {
    let is_file = |p: &Vec<u8>| fs.stat(None, p).is_ok_and(|s| s.kind == Kind::File);
    if name.contains(&b'/') {
        return Some(name.to_vec()).filter(is_file);
    }
    let dirs = path.split(|&b| b == b':');
    let mut files = dirs.map(|dir| match dir {
        b"" => name.to_vec(),
        dir => [dir, b"/", name].concat(),
    });
    files.find(is_file)
}

/// The name of `NAME=VALUE`.
fn name(var: &[u8]) -> &[u8] {
    var.split(|&b| b == b'=').next().unwrap_or_default()
}

fn value<'a>(env: &'a [Vec<u8>], of: &[u8]) -> Option<&'a [u8]> {
    let var = env.iter().find(|var| name(var) == of)?;
    var.get(of.len() + 1..)
}

fn at(path: &[u8], e: Error) -> String {
    let why = match e {
        Error::NoSpace => "more files, or more in them, than a cell can hold".into(),
        e => format!("{e:?}"),
    };
    format!("{}: {why}", shown(path))
}

fn captured<F: EntryFormat>(
    fs: &Fs,
    program: &Program,
    machine: Machine,
    random: [u8; 16],
) -> Result<Vec<u8>, String> {
    let refused = |e| {
        let why = match e {
            ExecError::Elf(ElfError::NotElf) => "is no program".into(),
            ExecError::Elf(ElfError::BadInterpreter) => {
                "needs a dynamic linker that is not there, or no good one".into()
            }
            ExecError::Elf(ElfError::OutOfMemory) => "is too large to start".into(),
            ExecError::Elf(e) => format!("cannot start: {e:?}"),
            ExecError::File(e) => format!("cannot be read: {e:?}"),
        };
        format!("{} {why}", shown(&program.file))
    };
    let argv: Vec<&[u8]> = program.argv.iter().map(Vec::as_slice).collect();
    let env: Vec<&[u8]> = program.env.iter().map(Vec::as_slice).collect();
    let (mut mem, mut frames) = (Flat(vec![0; Bump::END as usize]), Bump(FRAME_SIZE));
    let cell = exec::<F, _, _>(
        1,
        machine,
        fs,
        &program.file,
        None,
        &mut mem,
        &mut NoTlb,
        &mut frames,
        &mut Copied,
        &argv,
        &env,
        random,
    )
    .map_err(refused)?;
    let snapshot = Snapshot::capture::<F>(
        machine,
        &cell,
        &[],
        &WxRanges::default(),
        fs,
        &[],
        &Handles::default(),
        0,
        &mut mem,
        &mut frames,
        |_, _, _| {},
        false,
    );
    Ok(snapshot.export(&mem, crc32c))
}

/// Memory from address 0 on. The host gives its pages as they are written.
struct Flat(Vec<u8>);

impl PhysicalMemory for Flat {
    fn read_u64(&self, phys: u64) -> u64 {
        let mut word = [0; 8];
        self.read_bytes(phys, &mut word);
        u64::from_le_bytes(word)
    }

    fn write_u64(&mut self, phys: u64, value: u64) {
        self.write_bytes(phys, &value.to_le_bytes());
    }

    fn read_bytes(&self, phys: u64, out: &mut [u8]) {
        out.copy_from_slice(&self.0[phys as usize..][..out.len()]);
    }

    fn write_bytes(&mut self, phys: u64, data: &[u8]) {
        self.0[phys as usize..][..data.len()].copy_from_slice(data);
    }
}

/// The next frame, never used before: the cell does not run, so little
/// would be given back.
struct Bump(u64);

impl Bump {
    /// Twice what the files of a cell can hold.
    const END: u64 = 2 * rhizo_fs::DATA_MAX;
}

impl Frames for Bump {
    fn alloc(&mut self) -> Option<u64> {
        let phys = self.0;
        (phys < Self::END).then(|| {
            self.0 += FRAME_SIZE;
            phys
        })
    }

    fn alloc_large(&mut self) -> Option<u64> {
        None
    }

    fn free(&mut self, _: u64, _: PageSize) {}

    fn share(&mut self, _: u64, _: PageSize) {}

    fn is_shared(&self, _: u64, _: PageSize) -> bool {
        false
    }

    fn is_shared_run(&self, _: u64, _: u64) -> bool {
        false
    }
}

/// No processor uses these tables.
struct NoTlb;

impl Tlb for NoTlb {
    fn flush_page(&mut self, _: u64) {}
}

/// Each page of a file in a frame of its own.
struct Copied;

impl<M: PhysicalMemory, A: Frames> FilePages<M, A> for Copied {
    fn frame(&mut self, page: &Page, mem: &mut M, frames: &mut A) -> Option<u64> {
        own_copy(page, mem, frames)
    }
}
