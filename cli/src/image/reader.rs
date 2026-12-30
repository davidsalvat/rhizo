//! The process that reads an image's layers (design D4 of `add-images`):
//! this program again, which before it reads a byte of them gives up
//! everything but the image's file, open to be read, and a socket to its
//! parent. It gets one [`Job`] and answers once: a line, then the snapshot
//! file. What it says is checked as any stranger's.

use super::saved::{Layer, Start, tree};
use super::start::{Command, Files};
use crate::{confine, shown};
use serde::{Deserialize, Serialize};
use std::fs::File;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::Shutdown;
use std::os::fd::{FromRawFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::process::{self, Stdio};

/// The hidden command it runs as.
pub const COMMAND: &str = "__image";
/// Memory it may write: an image's files, 256 MiB at most, as they are read,
/// in a cell's file system and in the snapshot, with what is around them.
const MEMORY: u64 = 2 << 30;
/// Most bytes of a template's snapshot file: twice what its files can hold,
/// for what is around them.
const SNAPSHOT_MAX: u64 = 2 * rhizo_fs::DATA_MAX;
/// Bytes of the line it answers with.
const LINE_MAX: u64 = 64 << 10;

/// The layers, how the image wants its program started, and the command to
/// look for in the files, if any.
type Job = (Vec<Layer>, Start, Option<Command>);

/// What came of the layers.
#[derive(Debug, Default, Serialize, Deserialize)]
pub struct Made {
    /// Files, directories and links, and bytes in files.
    pub names: usize,
    pub data: u64,
    pub left_out_dev: bool,
    /// Bytes of the snapshot file.
    size: u64,
    /// The snapshot file of the image's template.
    #[serde(skip)]
    pub snapshot: Vec<u8>,
}

/// Has the layers in `file` read. `room` may refuse a snapshot file for its
/// size, before it is taken.
pub fn read(
    file: &File,
    job: (&[Layer], &Start, Option<&Command>),
    room: impl FnOnce(u64) -> Result<(), String>,
) -> Result<Made, String> {
    read_by(COMMAND, file, job, room)
}

fn read_by(
    command: &str,
    file: &File,
    job: (&[Layer], &Start, Option<&Command>),
    room: impl FnOnce(u64) -> Result<(), String>,
) -> Result<Made, String> {
    let at = |e: std::io::Error| format!("cannot start its reader: {e}");
    let (ours, theirs) = UnixStream::pair().map_err(at)?;
    // This program, even if its file was replaced since it started.
    let mut cmd = process::Command::new("/proc/self/exe");
    cmd.arg(command)
        .env_clear()
        .stdin(file.try_clone().map_err(at)?)
        .stdout(OwnedFd::from(theirs))
        .stderr(Stdio::null());
    xtask::vmm::ends_with_this_thread(&mut cmd, libc::SIGKILL);
    let mut child = cmd.spawn().map_err(at)?;
    // The other end of the socket closes when the child does.
    drop(cmd);
    let made = ask(&ours, job, room);
    let _ = child.kill().and_then(|()| child.wait());
    made
}

fn ask(
    mut to: &UnixStream,
    job: (&[Layer], &Start, Option<&Command>),
    room: impl FnOnce(u64) -> Result<(), String>,
) -> Result<Made, String> {
    let job = serde_json::to_vec(&job).map_err(|e| e.to_string())?;
    // One that ended before it read this said why.
    let _ = (to.write_all(&job)).and_then(|()| to.shutdown(Shutdown::Write));
    let (mut from, mut line) = (BufReader::new(to), Vec::new());
    let read = (&mut from).take(LINE_MAX).read_until(b'\n', &mut line);
    read.map_err(|e| format!("its reader failed: {e}"))?;
    if line.pop() != Some(b'\n') {
        return Err("its reader ended without an answer".into());
    }
    let made: Result<Made, String> =
        serde_json::from_slice(&line).map_err(|_| "its reader gave no answer")?;
    let mut made = made.map_err(|why| shown(why.as_bytes()))?;
    if made.size > SNAPSHOT_MAX {
        return Err("its reader says it is larger than an image can be".into());
    }
    room(made.size)?;
    let read = from.take(made.size).read_to_end(&mut made.snapshot);
    read.map_err(|e| format!("its reader failed: {e}"))?;
    match made.snapshot.len() as u64 == made.size {
        true => Ok(made),
        false => Err("its reader ended early".into()),
    }
}

/// Runs in the child.
pub fn main() -> ! {
    std::panic::set_hook(Box::new(|_| process::exit(1)));
    // SAFETY: the parent gave this process both, and nothing here has used
    // them yet or owns them besides.
    let (file, mut parent) = unsafe { (File::from_raw_fd(0), UnixStream::from_raw_fd(1)) };
    let alone = confine::keep_only(&[]).map_err(|e| e.to_string());
    let alone = alone.and_then(|()| confine::alone(MEMORY));
    // Also if it cannot go on: with this unread, its answer may be lost.
    let mut job = Vec::new();
    let got = parent.read_to_end(&mut job).map_err(|e| e.to_string());
    let made = alone
        .map_err(|e| format!("its reader cannot confine itself: {e}"))
        .and(got)
        .and_then(|_| make(&file, &job));
    let snapshot = made.as_ref().map_or(&[][..], |made| &made.snapshot);
    let said = serde_json::to_vec(&made).map_err(std::io::Error::from);
    let said = said
        .and_then(|line| parent.write_all(&line))
        .and_then(|()| parent.write_all(b"\n"))
        .and_then(|()| parent.write_all(snapshot));
    process::exit(said.is_err().into());
}

fn make(file: &File, job: &[u8]) -> Result<Made, String> {
    let (layers, start, command): Job = serde_json::from_slice(job).map_err(|e| e.to_string())?;
    let tree = tree(file, &layers)?;
    let files = Files::new(&tree)?;
    if let Some(command) = command {
        files.found(&start, &command)?;
    }
    let snapshot = files.template(&start, super::host().1)?;
    Ok(Made {
        names: tree.names(),
        data: tree.data(),
        left_out_dev: tree.left_out_dev(),
        size: snapshot.len() as u64,
        snapshot,
    })
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use std::os::unix::fs::MetadataExt;

    /// What a reader taken over could say.
    pub const FAULT: &str = "__test-image-";

    /// Runs in a process that is not what [`main`] is.
    pub fn fault(what: &str) -> ! {
        // SAFETY: as in `main`.
        let mut parent = unsafe { UnixStream::from_raw_fd(1) };
        parent.read_to_end(&mut Vec::new()).unwrap();
        let made = |size: u64| {
            format!(
                "{{\"Ok\":{{\"names\":1,\"data\":1,\"left_out_dev\":false,\"size\":{size}}}}}\n"
            )
        };
        let said = match what {
            "silent" => String::new(),
            "endless" => "x".repeat(LINE_MAX as usize + 1),
            "no-answer" => "{}\n".into(),
            "escape" => "{\"Err\":\"\\u001b[2J\"}\n".into(),
            "short" => made(9) + "12345678",
            "8 bytes" => made(8) + "12345678 and more",
            "held" => {
                confine::keep_only(&[]).unwrap();
                let held = std::fs::read_dir("/proc/self/fd").unwrap();
                let held = held.filter_map(|e| std::fs::read_link(e.ok()?.path()).ok());
                let held: Vec<_> = held.map(|to| to.to_string_lossy().into_owned()).collect();
                let vars = std::env::vars_os().count();
                format!("{{\"Err\":\"{} {vars}\"}}\n", held.join(" "))
            }
            size => made(size.parse().unwrap()) + "12345678",
        };
        let _ = parent.write_all(said.as_bytes());
        process::exit(0);
    }

    /// [`read_by`] a process that says `what`, for a VM of 512 MiB.
    fn says(what: &str) -> Result<Made, String> {
        let file = File::open("/proc/self/exe").unwrap();
        let room = |bytes| crate::image::run::room(bytes, 512);
        let job = (&[][..], &Start::default(), None);
        read_by(&format!("{FAULT}{what}"), &file, job, room)
    }

    /// Whatever the process says, it is refused or no more than an image's
    /// snapshot file, which the kernel checks.
    #[test]
    fn a_reader_is_not_believed() {
        for (what, why) in [
            ("silent", "its reader ended without an answer"),
            ("endless", "its reader ended without an answer"),
            ("no-answer", "its reader gave no answer"),
            ("escape", "\\u{1b}[2J"),
            ("short", "its reader ended early"),
        ] {
            assert_eq!(says(what).unwrap_err(), why, "{what}");
        }
        // Twice the first is 0 in 64 bits.
        for size in [1 << 63, u64::MAX, SNAPSHOT_MAX + 1] {
            let why = says(&size.to_string()).unwrap_err();
            assert_eq!(why, "its reader says it is larger than an image can be");
        }
        let why = says(&SNAPSHOT_MAX.to_string()).unwrap_err();
        assert!(why.contains("too much for this VM of 512 MiB"), "{why}");
        assert_eq!(says("8 bytes").unwrap().snapshot, b"12345678");
    }

    /// It holds the image's file, its socket and nothing else of its
    /// parent's: no terminal, no file, no variable.
    #[test]
    fn a_reader_holds_only_what_it_is_given() {
        // One the parent forgot to close at `exec`.
        let forgotten = File::open("/dev/zero").unwrap();
        // SAFETY: the descriptor is open, and only its flag changes.
        unsafe {
            libc::fcntl(
                std::os::fd::AsRawFd::as_raw_fd(&forgotten),
                libc::F_SETFD,
                0,
            )
        };
        assert!(forgotten.metadata().unwrap().rdev() > 0);
        let said = says("held").unwrap_err();
        let held: Vec<&str> = said.split(' ').collect();
        let exe = std::env::current_exe().unwrap();
        // The last descriptor is the listing's.
        assert_eq!(held[0], exe.to_str().unwrap());
        assert!(held[1].starts_with("socket:") && held[3].starts_with("/proc/"));
        assert_eq!(
            (held[2], held[4], held.len()),
            ("/dev/null", "0", 5),
            "{said}"
        );
    }
}
