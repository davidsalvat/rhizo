//! Volumes (design D9 of `add-volumes`): the store file `rhizo up --store`
//! gives the VM, `rhizo volume`, and the volumes of `run` and `load`.

use crate::args::{number, size};
use crate::client::Client;
use crate::shown;
use crate::state::Dir;
use rhizo_control::{Body, Request, VolumeBind, VolumeGrant, VolumeInfo, VolumeShape};
use rhizo_fs::store::format::{Shape, TABLE};
use std::fs::{File, OpenOptions, TryLockError};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

const BLOCK: u64 = 4096;
/// A new store's size: sparse, so it takes what its volumes hold.
const STORE_SIZE: u64 = 16 << 30;
/// What a volume holds unless told otherwise. Its names and its cache take
/// memory of the VM while it is in use.
const FILES: u32 = 4096;
const CACHE: u64 = 8 << 20;

const USAGE: &str = "usage: rhizo volume create <name> --size <size> [--max-size <size>] \
                     [--files <n>] [--cache <size>], rhizo volume grow <name> [--size <size>] \
                     [--files <n>], rhizo volume ls, or rhizo volume rm <name>";

/// `rhizo volume`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Volume {
    /// To grow to `most` blocks, or as far as the kernel decides.
    Create {
        name: String,
        shape: VolumeShape,
        most: Option<u32>,
    },
    /// To so many blocks and files, 0: as now.
    Grow {
        name: String,
        blocks: u32,
        files: u32,
    },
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
    let (grow, name, mut options) = match words[..] {
        ["ls"] => return Ok(Volume::List),
        ["rm", name] => return Ok(Volume::Remove(name.into())),
        ["create", name, ref options @ ..] => (false, name, options.iter()),
        ["grow", name, ref options @ ..] => (true, name, options.iter()),
        _ => return Err(USAGE.into()),
    };
    let mut shape = VolumeShape {
        blocks: 0,
        files: if grow { 0 } else { FILES },
        cache: (CACHE / BLOCK) as u32,
    };
    let mut most = None;
    while let Some(&flag) = options.next() {
        let value = *options
            .next()
            .ok_or_else(|| format!("{flag} needs a value"))?;
        match flag {
            "--size" => shape.blocks = blocks(flag, value)?,
            "--files" => shape.files = number(flag, value)?,
            "--cache" if !grow => shape.cache = blocks(flag, value)?,
            "--max-size" if !grow => most = Some(blocks(flag, value)?),
            other => return Err(format!("unknown option `{other}`; {USAGE}")),
        }
    }
    if grow {
        let VolumeShape { blocks, files, .. } = shape;
        if (blocks, files) == (0, 0) {
            return Err(format!("--size or --files is needed, and not 0; {USAGE}"));
        }
        let name = name.into();
        return Ok(Volume::Grow {
            name,
            blocks,
            files,
        });
    }
    if shape.blocks == 0 {
        return Err(format!("--size is needed, and not 0; {USAGE}"));
    }
    if most.is_some_and(|most| most < shape.blocks) {
        return Err("--max-size is less than --size".into());
    }
    Ok(Volume::Create {
        name: name.into(),
        shape,
        most,
    })
}

fn mib(blocks: u32) -> String {
    format!("{:.1} MiB", f64::from(blocks) / 256.0)
}

/// What the reply to a volume made or grown says of it; nothing in protocol
/// 17.
fn limits(reply: &Body) -> String {
    let Body::Volumes(rows) = reply else {
        return String::new();
    };
    let row = |v: &VolumeInfo| {
        let (size, files) = (mib(v.shape.blocks), v.shape.files);
        let room = v.room.as_ref().map_or(String::new(), |r| {
            format!("; it can grow to {} and {} files", mib(r.blocks), r.files)
        });
        format!(
            "volume {} holds {size} and {files} files{room}",
            shown(&v.name)
        )
    };
    rows.iter().map(|v| row(v) + "\n").collect()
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

/// The store at `path`, made if it is missing (`size` bytes, sparse), made
/// longer if `size` is more than it has, and locked: refused while another VM
/// has it.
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
        (is, Some(asked)) if is < asked => file.set_len(asked).map_err(|e| on(&e))?,
        (is, Some(asked)) if is > asked => {
            return Err(on(&format!("it has {is} bytes, and a store only grows")));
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

/// Warns if the volumes of the store may take more than the host's disk has:
/// it is not promised (design D4 of `grow-volumes`).
pub fn warn_of_full_host(client: &mut Client) {
    let Some(path) = client.info.store.clone() else {
        return; // no store, or a server that did not say
    };
    let mut look = || -> Result<Option<String>, String> {
        let reply = client.call(&Request::Volumes)?;
        let Body::Volumes(volumes) = &reply.body else {
            return Err(format!("unexpected reply {:?}", reply.body));
        };
        let on = |e| format!("{}: {e}", path.display());
        let file = File::open(&path).map_err(on)?;
        let taken = file.metadata().map_err(on)?.blocks() * 512;
        let free = crate::scope::free(&file).map_err(on)?;
        Ok(too_much(volumes, taken, free))
    };
    match look() {
        Ok(None) => {}
        Ok(Some(warning)) => eprintln!("rhizo: warning: {warning}"),
        Err(e) => eprintln!("rhizo: warning: whether the volumes fit the host's disk: {e}"),
    }
}

/// What to say if `volumes` may take more than the bytes their store's file
/// has `taken` and those `free` where it is.
fn too_much(volumes: &[VolumeInfo], taken: u64, free: u64) -> Option<String> {
    let region = |v: &VolumeInfo| {
        let VolumeShape {
            blocks,
            files,
            cache,
        } = v.shape;
        let shape = Shape {
            blocks,
            files,
            cache,
        };
        // The kernel makes no other.
        if shape.is_valid() { shape.region() } else { 0 }
    };
    let most = BLOCK * (TABLE as u64 + volumes.iter().map(region).sum::<u64>());
    let mib = |bytes: u64| format!("{:.1} MiB", bytes as f64 / f64::from(1 << 20));
    (most > taken.saturating_add(free)).then(|| {
        format!(
            "the volumes of the store may take {} of the host's disk: it takes {} now, with {} \
             free. A volume whose write finds the disk full fails until it is attached again",
            mib(most),
            mib(taken),
            mib(free)
        )
    })
}

pub fn run(dir: &Dir, volume: Volume) -> Result<(), String> {
    let mut client = Client::connect(dir)?;
    match volume {
        Volume::Create { name, shape, most } => {
            let request = Request::VolumeCreate {
                name: name.clone().into(),
                shape,
                most,
            };
            let reply = client.call(&request)?;
            println!("made volume {name} in {}", reply.timing());
            print!("{}", limits(&reply.body));
            warn_of_full_host(&mut client);
        }
        Volume::Grow {
            name,
            blocks,
            files,
        } => {
            let request = Request::VolumeGrow {
                name: name.clone().into(),
                blocks,
                files,
            };
            let reply = client.call(&request)?;
            println!("grew volume {name} in {}", reply.timing());
            print!("{}", limits(&reply.body));
            warn_of_full_host(&mut client);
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
            print!("{}", table(volumes));
            println!("{} volumes in {}", volumes.len(), reply.timing());
        }
    }
    Ok(())
}

/// `volume ls`; what is used is known while the volume is in use.
fn table(volumes: &[VolumeInfo]) -> String {
    let line = |[
        name,
        size,
        used,
        most,
        files,
        files_used,
        files_most,
        cache,
        held,
    ]: [&str; 9]| {
        format!(
            "{name:<24} {size:>12} {used:>12} {most:>12} {files:>6} {files_used:>6} \
             {files_most:>7} {cache:>10}  {held}\n"
        )
    };
    let mut table = line([
        "VOLUME", "SIZE", "USED", "LARGEST", "FILES", "USED", "LARGEST", "CACHE", "HELD AS",
    ]);
    for v in volumes {
        let unknown = || String::from("-");
        let room = v.room.as_ref();
        let used = room.and_then(|r| r.used);
        table += &line([
            &shown(&v.name),
            &mib(v.shape.blocks),
            &used.map_or_else(unknown, |u| mib(u.0)),
            &room.map_or_else(unknown, |r| mib(r.blocks)),
            &v.shape.files.to_string(),
            &used.map_or_else(unknown, |u| u.1.to_string()),
            &room.map_or_else(unknown, |r| r.files.to_string()),
            &mib(v.shape.cache),
            &v.held.map_or_else(unknown, |n| format!("volume {n}")),
        ]);
    }
    table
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
        let create_to = |shape, most| Volume::Create {
            name: "data".into(),
            shape,
            most,
        };
        let create = |shape| create_to(shape, None);
        assert_eq!(
            volume("create data --size 1G --max-size 5000M"),
            Ok(create_to(shape, Some(5000 << 8)))
        );
        let grow = |blocks, files| Volume::Grow {
            name: "data".into(),
            blocks,
            files,
        };
        assert_eq!(volume("grow data --size 2G"), Ok(grow(512 << 10, 0)));
        assert_eq!(volume("grow data --files 9"), Ok(grow(0, 9)));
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
            "create data --size 1G --max-size 1M",
            "grow",
            "grow data",
            "grow data --size 0",
            "grow data --size 1G --cache 1M",
            "grow data --size 1G --max-size 2G",
        ] {
            assert!(volume(bad).is_err(), "{bad}");
        }
    }

    /// Spec `control-plane`, "Warning of a full host".
    #[test]
    fn volumes_that_may_take_more_than_is_free_are_said() {
        let volume = |blocks| VolumeInfo {
            name: b"data".to_vec(),
            shape: VolumeShape {
                blocks,
                files: 64,
                cache: 256,
            },
            held: None,
            room: None,
        };
        const GIB: u64 = 1 << 30;
        let two = [volume(256 << 10), volume(256 << 10)];
        // Their logs and caches too: a little over 2 GiB.
        assert_eq!(too_much(&two, 0, 3 * GIB), None);
        assert_eq!(too_much(&two, GIB, GIB + GIB / 2), None);
        let said = too_much(&two, GIB, GIB).expect("more than there is");
        let parts = ["may take 20", "it takes 1024.0 MiB now", "1024.0 MiB free"];
        assert!(parts.iter().all(|p| said.contains(p)), "{said}");
        assert_eq!(too_much(&[], 0, 1 << 20), None);
    }

    /// Spec `control-plane`, "Growing volumes and the store": what is not
    /// known, in protocol 17 or while no cell has the volume, is a dash.
    #[test]
    fn volumes_are_listed_with_how_far_they_can_grow() {
        let (blocks, files) = (256, 64);
        let room = |used| rhizo_control::VolumeRoom {
            blocks: 1024,
            files,
            used,
        };
        let row = |room| VolumeInfo {
            name: b"data".to_vec(),
            shape: VolumeShape {
                blocks,
                files,
                cache: 256,
            },
            held: None,
            room,
        };
        let rows = [None, Some(room(None)), Some(room(Some((128, 2))))].map(row);
        let table = table(&rows);
        let words = |l: &str| l.split_whitespace().collect::<Vec<_>>().join(" ");
        let lines: Vec<String> = table.lines().skip(1).map(words).collect();
        let expected = [
            "data 1.0 MiB - - 64 - - 1.0 MiB -",
            "data 1.0 MiB - 4.0 MiB 64 - 64 1.0 MiB -",
            "data 1.0 MiB 0.5 MiB 4.0 MiB 64 2 64 1.0 MiB -",
        ];
        assert_eq!(lines, expected);
        assert_eq!(
            limits(&Body::Volumes(rows[1..2].to_vec())),
            "volume data holds 1.0 MiB and 64 files; it can grow to 4.0 MiB and 64 files\n"
        );
        assert_eq!(limits(&Body::None), "");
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
        let refused = store(&path, Some(2 << 20)).expect_err("in use");
        assert!(refused.contains("another VM uses it"), "{refused}");
        std::fs::write(&at, [7; 4096]).expect("written");
        drop(held);
        let (_, held) = store(&path, None).expect("free again");
        assert_eq!(held.metadata().expect("open").len(), 4096, "as it was");
        drop(held);
        // Longer when asked (spec `control-plane`, "Larger store").
        let (_, held) = store(&path, Some(1 << 20)).expect("longer");
        drop(held);
        let refused = store(&path, Some(4096)).expect_err("shorter");
        assert!(refused.contains("a store only grows"), "{refused}");
        let bytes = std::fs::read(&path).expect("read");
        assert!(bytes[..4096] == [7; 4096] && bytes.len() == 1 << 20);
        assert!(bytes[4096..].iter().all(|b| *b == 0));
        for (path, size) in [
            (path, Some(1)),
            (dir.join("a,b"), None),
            (dir.clone(), None),
        ] {
            assert!(store(&path, size).is_err(), "{path:?} {size:?}");
        }
        std::fs::remove_dir_all(&dir).expect("removed");
    }
}
