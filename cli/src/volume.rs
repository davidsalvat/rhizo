//! Volumes (design D9 of `add-volumes`): the store file `rhizo up --store`
//! gives the VM, `rhizo volume`, and the volumes of `run` and `load`.

use crate::args::{number, size};
use crate::client::Client;
use crate::shown;
use crate::state::Dir;
use rhizo_control::{Body, Request, VolumeBind, VolumeGrant, VolumeShape};
use std::fs::{File, OpenOptions, TryLockError};
use std::os::fd::AsRawFd;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

const BLOCK: u64 = 4096;
/// A new store's size: sparse, so it takes what its volumes hold.
const STORE_SIZE: u64 = 16 << 30;
/// What a volume holds unless told otherwise. Its names and its cache take
/// memory of the VM while it is in use.
const FILES: u32 = 4096;
const CACHE: u64 = 8 << 20;

const USAGE: &str = "usage: rhizo volume create <name> --size <size> [--files <n>] \
                     [--cache <size>], rhizo volume ls, or rhizo volume rm <name>";

/// `rhizo volume`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Volume {
    Create { name: String, shape: VolumeShape },
    List,
    Remove(String),
}

/// `value` of option `flag` in whole blocks.
fn blocks(flag: &str, value: &str) -> Result<u32, String> {
    let blocks = size(flag, value)?.div_ceil(BLOCK);
    u32::try_from(blocks).map_err(|_| format!("{flag} {value}: too large"))
}

pub fn parse(args: &[String]) -> Result<Volume, String> {
    let words: Vec<&str> = args.iter().map(String::as_str).collect();
    let (name, mut options) = match words[..] {
        ["ls"] => return Ok(Volume::List),
        ["rm", name] => return Ok(Volume::Remove(name.into())),
        ["create", name, ref options @ ..] => (name, options.iter()),
        _ => return Err(USAGE.into()),
    };
    let mut shape = VolumeShape {
        blocks: 0,
        files: FILES,
        cache: (CACHE / BLOCK) as u32,
    };
    while let Some(&flag) = options.next() {
        let value = *options
            .next()
            .ok_or_else(|| format!("{flag} needs a value"))?;
        match flag {
            "--size" => shape.blocks = blocks(flag, value)?,
            "--files" => shape.files = number(flag, value)?,
            "--cache" => shape.cache = blocks(flag, value)?,
            other => return Err(format!("unknown option `{other}`; {USAGE}")),
        }
    }
    if shape.blocks == 0 {
        return Err(format!("--size is needed, and not 0; {USAGE}"));
    }
    Ok(Volume::Create {
        name: name.into(),
        shape,
    })
}

/// `text` without the `:rw` that lets a cell write, and whether it had it.
fn writable(text: &str) -> (&str, bool) {
    match text.strip_suffix(":rw") {
        Some(rest) => (rest, true),
        None => (text, false),
    }
}

/// `run --volume NAME:PATH[:rw]`.
pub fn given(text: &str) -> Result<VolumeGrant, String> {
    let (rest, write) = writable(text);
    let (name, at) = rest
        .split_once(':')
        .filter(|(name, at)| !name.is_empty() && at.starts_with('/'))
        .ok_or_else(|| format!("--volume {text}: expected NAME:PATH[:rw], the path absolute"))?;
    Ok(VolumeGrant {
        name: name.into(),
        at: at.into(),
        write,
    })
}

/// `load --bind-volume LABEL=NAME[:rw]`.
pub fn bound(text: &str) -> Result<VolumeBind, String> {
    let (rest, write) = writable(text);
    let (label, name) = rest
        .split_once('=')
        .filter(|(label, name)| !label.is_empty() && !name.is_empty())
        .ok_or_else(|| format!("--bind-volume {text}: expected LABEL=NAME[:rw]"))?;
    Ok(VolumeBind {
        label: label.into(),
        name: name.into(),
        write,
    })
}

/// The cells of `body`, and what to say of the volumes that changed after
/// they were saved.
pub fn cells(body: &Body) -> Option<(&[u32], Option<String>)> {
    match body {
        Body::Cells(cells) => Some((cells, None)),
        Body::Newer { cells, volumes } => Some((cells, Some(newer(volumes)))),
        _ => None,
    }
}

fn newer(volumes: &[Vec<u8>]) -> String {
    let names: Vec<_> = volumes.iter().map(|v| shown(v)).collect();
    format!("changed since the save: volume {}", names.join(", "))
}

/// The store at `path`, made if it is missing (`size` bytes, sparse) and
/// locked: refused while another VM has it.
pub fn store(path: &Path, size: Option<u64>) -> Result<(PathBuf, File), String> {
    let on = |e: &dyn std::fmt::Display| format!("--store {}: {e}", path.display());
    if size.is_some_and(|s| s == 0 || s % BLOCK != 0) {
        return Err("--store-size: a multiple of 4K".into());
    }
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        // Not to wait on a FIFO.
        .custom_flags(libc::O_NONBLOCK)
        .open(path)
        .map_err(|e| on(&e))?;
    file.try_lock().map_err(|e| match e {
        TryLockError::WouldBlock => on(&"another VM uses it"),
        TryLockError::Error(e) => on(&e),
    })?;
    let meta = file.metadata().map_err(|e| on(&e))?;
    if !meta.is_file() {
        return Err(on(&"not a regular file"));
    }
    match (meta.len(), size) {
        (0, size) => file
            .set_len(size.unwrap_or(STORE_SIZE))
            .map_err(|e| on(&e))?,
        (is, Some(asked)) if is != asked => {
            return Err(on(&format!("it is made already, with {is} bytes")));
        }
        _ => {}
    }
    let path = path.canonicalize().map_err(|e| on(&e))?;
    // The VMMs take it among their options.
    let plain = |s: &str| !s.contains(|c: char| c == ',' || c.is_control());
    if !path.to_str().is_some_and(plain) {
        return Err(on(&"its path must have no comma or control character"));
    }
    Ok((path, file))
}

/// Lets the VMM this process starts keep the lock of `store` as well: if
/// this process ends first, it is held until the VMM ended too.
pub fn share_lock(store: &File) -> Result<(), String> {
    // SAFETY: sets a flag of a descriptor `store` keeps open.
    match unsafe { libc::fcntl(store.as_raw_fd(), libc::F_SETFD, 0) } {
        0 => Ok(()),
        _ => Err(format!("the store: {}", std::io::Error::last_os_error())),
    }
}

pub fn run(dir: &Dir, volume: Volume) -> Result<(), String> {
    let mut client = Client::connect(dir)?;
    match volume {
        Volume::Create { name, shape } => {
            let request = Request::VolumeCreate {
                name: name.clone().into(),
                shape,
            };
            let reply = client.call(&request)?;
            println!("made volume {name} in {}", reply.timing());
        }
        Volume::Remove(name) => {
            let reply = client.call(&Request::VolumeRemove(name.clone().into()))?;
            println!("removed volume {name} in {}", reply.timing());
        }
        Volume::List => {
            let reply = client.call(&Request::Volumes)?;
            let Body::Volumes(volumes) = &reply.body else {
                return Err(format!("unexpected reply {:?}", reply.body));
            };
            let mib = |blocks: u32| format!("{:.1} MiB", f64::from(blocks) / 256.0);
            println!(
                "{:<24} {:>12} {:>6} {:>10}  HELD AS",
                "VOLUME", "SIZE", "FILES", "CACHE"
            );
            for v in volumes {
                let held = v.held.map_or("-".into(), |n| format!("volume {n}"));
                println!(
                    "{:<24} {:>12} {:>6} {:>10}  {held}",
                    shown(&v.name),
                    mib(v.shape.blocks),
                    v.shape.files,
                    mib(v.shape.cache)
                );
            }
            println!("{} volumes in {}", volumes.len(), reply.timing());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn volume(words: &str) -> Result<Volume, String> {
        let words: Vec<String> = words.split_whitespace().map(String::from).collect();
        parse(&words)
    }

    #[test]
    fn volume_commands_parse() {
        let shape = VolumeShape {
            blocks: 256 << 10,
            files: FILES,
            cache: 2048,
        };
        let create = |shape| Volume::Create {
            name: "data".into(),
            shape,
        };
        assert_eq!(volume("create data --size 1G"), Ok(create(shape)));
        assert_eq!(
            volume("create data --files 9 --cache 1M --size 5000"),
            Ok(create(VolumeShape {
                blocks: 2,
                files: 9,
                cache: 256
            }))
        );
        assert_eq!(volume("ls"), Ok(Volume::List));
        assert_eq!(volume("rm data"), Ok(Volume::Remove("data".into())));
        for bad in [
            "",
            "ls data",
            "rm",
            "create data",
            "create data --size 0",
            "create data --size",
            "create data --size 1G --mode x",
            "create data --size 99999999G",
        ] {
            assert!(volume(bad).is_err(), "{bad}");
        }
    }

    /// Spec `control-plane`, "Read-only by default".
    #[test]
    fn volumes_are_given_to_read_unless_told() {
        let grant = |write| VolumeGrant {
            name: b"data".to_vec(),
            at: b"/data".to_vec(),
            write,
        };
        assert_eq!(given("data:/data"), Ok(grant(false)));
        assert_eq!(given("data:/data:rw"), Ok(grant(true)));
        let bind = |write| VolumeBind {
            label: b"l".to_vec(),
            name: b"data".to_vec(),
            write,
        };
        assert_eq!(bound("l=data"), Ok(bind(false)));
        assert_eq!(bound("l=data:rw"), Ok(bind(true)));
        for bad in ["data", ":/data", "data:data", "data:rw"] {
            assert!(given(bad).is_err(), "{bad}");
        }
        for bad in ["data", "=data", "l="] {
            assert!(bound(bad).is_err(), "{bad}");
        }
    }

    /// Spec `control-plane`, "Store in use".
    #[test]
    fn a_volume_store_is_made_once_and_has_one_user() {
        let dir = std::env::temp_dir().join(format!("rhizo-store-{}", std::process::id()));
        std::fs::create_dir(&dir).expect("a directory of its own");
        let path = dir.join("s.img");
        let (at, held) = store(&path, Some(1 << 20)).expect("made");
        assert_eq!(held.metadata().expect("open").len(), 1 << 20);
        let refused = store(&path, None).expect_err("in use");
        assert!(refused.contains("another VM uses it"), "{refused}");
        std::fs::write(&at, [7; 4096]).expect("written");
        drop(held);
        let (_, held) = store(&path, None).expect("free again");
        assert_eq!(held.metadata().expect("open").len(), 4096, "as it was");
        drop(held);
        for (path, size) in [
            (path.clone(), Some(1 << 20)),
            (path, Some(1)),
            (dir.join("a,b"), None),
            (dir.clone(), None),
        ] {
            assert!(store(&path, size).is_err(), "{path:?} {size:?}");
        }
        std::fs::remove_dir_all(&dir).expect("removed");
    }
}
