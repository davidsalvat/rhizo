//! From an image to what the kernel is given (designs D1 and D7 of
//! `add-images`): a template with its files, whose cell never runs, and the
//! command a run starts from them. Nothing of the image runs here.

use super::layers::{Dir, Tree, What};
use super::saved::Start;
use crate::shown;
use rhizo_abi::start::{Lookup, Program, is_shell};
use rhizo_abi::{FilePages, exec, own_copy};
use rhizo_cell::elf::Machine;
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
const RESOLV: &[u8] = b"/etc/resolv.conf";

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

/// What one run starts, with what it adds to the image's files: nothing of
/// it goes in the template.
#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
pub struct Command {
    pub argv: Vec<Vec<u8>>,
    pub env: Vec<Vec<u8>>,
    pub files: Vec<(Vec<u8>, Vec<u8>)>,
}

impl Command {
    /// What to tell of it first: a shell may only change place with the last
    /// of what it runs, which is all that many images ask of it.
    pub fn note(&self) -> Option<String> {
        let first = &self.argv[0];
        is_shell(first).then(|| {
            format!(
                "the command is {}, a shell: a cell runs one program, so what it starts may \
                 fail: `--entrypoint` names the program itself",
                shown(first)
            )
        })
    }
}

/// The files of an image, before what a run adds.
pub struct Files(Fs);

impl Files {
    /// Those of `tree`, with the host's own `/etc/hosts`, `/etc/hostname` and
    /// `/etc/resolv.conf`, which names no server.
    pub fn new(tree: &Tree) -> Result<Self, String> {
        let mut fs = Fs::new();
        put(&mut fs, tree.root(), &mut Vec::new())?;
        for (path, data) in [
            (
                &b"/etc/hosts"[..],
                format!("127.0.0.1\tlocalhost {HOSTNAME}\n"),
            ),
            (b"/etc/hostname", format!("{HOSTNAME}\n")),
            (RESOLV, String::new()),
        ] {
            // One that is a link goes, and what it names stays as it is.
            match fs.unlink(None, path, false) {
                Ok(()) | Err(Error::NotFound) => {}
                Err(e) => return Err(at(path, e)),
            }
            fs.put_file(path, data.as_bytes())
                .map_err(|e| at(path, e))?;
        }
        Ok(Self(fs))
    }

    /// These with `more` over them, in the working directory of `image`.
    fn with(&self, image: &Start, more: &[(Vec<u8>, Vec<u8>)]) -> Result<Fs, String> {
        let mut fs = self.0.clone();
        for (path, data) in more {
            fs.put_file(path, data).map_err(|e| at(path, e))?;
        }
        let dir = image.working_dir.as_deref().filter(|d| !d.is_empty());
        enter(&mut fs, dir.unwrap_or("/").as_bytes())?;
        kernel_dir(&mut fs)?;
        Ok(fs)
    }

    /// The files `command` finds and the program it starts, as the kernel
    /// looks for it: refused here before the operator is asked.
    pub(super) fn found(&self, image: &Start, command: &Command) -> Result<(Fs, Program), String> {
        let fs = self.with(image, &command.files)?;
        let path = value(&command.env, b"PATH").unwrap_or_default();
        let mut lookup = Lookup::new(command.argv.clone(), path);
        loop {
            if let Some(found) = lookup.step(&fs) {
                return Ok((fs, found.map_err(|why| shown(why.to_string().as_bytes()))?));
            }
        }
    }

    /// The snapshot file of the image's template.
    pub fn template(&self, image: &Start, machine: Machine) -> Result<Vec<u8>, String> {
        let fs = self.with(image, &[])?;
        Ok(match machine {
            Machine::X86_64 => captured::<X86_64>(&fs, machine),
            Machine::Aarch64 => captured::<Aarch64>(&fs, machine),
        })
    }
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

/// What a run of `image` starts, as `asked`.
pub fn command(image: &Start, asked: &Asked<'_>) -> Result<Command, String> {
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
    if argv.is_empty() {
        return Err("the image names no command: give one after `--`".into());
    }
    let servers: String = asked
        .dns
        .iter()
        .map(|a| format!("nameserver {a}\n"))
        .collect();
    let mut files = vec![(RESOLV.to_vec(), servers.into_bytes())];
    files.extend_from_slice(asked.files);
    Ok(Command { argv, env, files })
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

/// A snapshot of `fs` with a cell that is there because each has one: its
/// program is four zero bytes, which end it if it ever runs.
fn captured<F: EntryFormat>(fs: &Fs, machine: Machine) -> Vec<u8> {
    let path = b"/none";
    let mut of = Fs::new();
    of.put_file(path, &nothing(machine)).expect("room");
    let (mut mem, mut frames) = (Flat(vec![0; Bump::END as usize]), Bump(FRAME_SIZE));
    let cell = exec::<F, _, _>(
        1,
        machine,
        &of,
        path,
        None,
        &mut mem,
        &mut NoTlb,
        &mut frames,
        &mut Copied,
        &[path],
        &[],
        [0; 16],
    )
    .expect("a program");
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
        0,
    );
    snapshot.export(&mem, crc32c)
}

/// The smallest program: a header, one part and four zero bytes.
fn nothing(machine: Machine) -> Vec<u8> {
    const BASE: u64 = 0x40_0000;
    const SIZE: u64 = 64 + 56 + 4;
    let kind: u16 = match machine {
        Machine::X86_64 => 62,
        Machine::Aarch64 => 183,
    };
    let mut elf = b"\x7fELF\x02\x01\x01".to_vec();
    elf.resize(16, 0);
    let mut half = |v: u16| elf.extend(v.to_le_bytes());
    // An executable.
    [2, kind, 1, 0].into_iter().for_each(&mut half);
    // Where it starts, its parts, no sections.
    for v in [BASE + SIZE - 4, 64, 0] {
        elf.extend(v.to_le_bytes());
    }
    for v in [0u16, 0, 64, 56, 1, 0, 0, 0] {
        elf.extend(v.to_le_bytes());
    }
    // All of it, to be read and run.
    for v in [1u32, 5] {
        elf.extend(v.to_le_bytes());
    }
    for v in [0, BASE, BASE, SIZE, SIZE, 0x1000] {
        elf.extend(v.to_le_bytes());
    }
    elf.resize(SIZE as usize, 0);
    elf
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
    /// More than [`nothing`] needs, with its stack and tables.
    const END: u64 = 1 << 20;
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
