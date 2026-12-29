//! The files of an image from its layers (design D4 of `add-images`): the
//! only code that makes paths of what an image holds. It makes them in
//! memory, never on the host's disk, and refuses a whole image rather than
//! guess what an entry means.

use super::tar::{Archive, Entry, Kind};
use crate::shown;
use rhizo_fs::{BLOCK, DATA_MAX, INODES_MAX, NAME_MAX, PATH_MAX, TARGET_MAX};
use std::collections::BTreeMap;
use std::io::Read;
use std::mem;
use std::rc::Rc;

/// What one image may take, checked as it is read.
#[derive(Clone, Copy, Debug)]
pub struct Limits {
    pub layers: u32,
    /// Bytes of all layers, unpacked, replaced files among them.
    pub bytes: u64,
    /// Entries read of all layers, whiteouts among them.
    pub entries: usize,
    /// Files, directories and links the image ends with, or has on the way.
    pub names: usize,
    /// Bytes of its files' blocks.
    pub data: u64,
}

/// What a cell can hold, and four times its names to read.
pub const LIMITS: Limits = Limits {
    layers: 128,
    bytes: 1 << 30,
    entries: 4 * INODES_MAX,
    names: INODES_MAX,
    data: DATA_MAX,
};

/// Most names in one path. `python:3.13-slim` has 12; it bounds how deep code that
/// walks the tree goes.
const DEPTH_MAX: usize = 128;

#[derive(Debug, Default)]
pub struct Dir {
    /// Its entries. No name is empty, `.` or `..`, holds a `/` or a zero
    /// byte, or starts with `.wh.`.
    pub names: BTreeMap<Vec<u8>, Node>,
    /// The last layer whose whiteout went through it: nothing of an earlier
    /// one is left below.
    cleared: u32,
}

#[derive(Debug)]
pub struct Node {
    pub what: What,
    /// The last layer that gave it.
    layer: u32,
}

#[derive(Debug)]
pub enum What {
    Dir(Dir),
    /// One file can have several names.
    File(Rc<Vec<u8>>),
    /// A symbolic link, for the cell to follow.
    Link(Vec<u8>),
}

#[derive(Debug)]
pub struct Tree {
    root: Dir,
    limits: Limits,
    /// Layers read.
    layers: u32,
    names: usize,
    data: u64,
    /// Whether a layer brought anything at `/dev`, which is the kernel's.
    dev: bool,
}

impl Tree {
    pub fn new(limits: Limits) -> Self {
        Self {
            root: Dir::default(),
            limits,
            layers: 0,
            names: 0,
            data: 0,
            dev: false,
        }
    }

    pub fn root(&self) -> &Dir {
        &self.root
    }

    /// Names of files, directories and links.
    pub fn names(&self) -> usize {
        self.names
    }

    /// Bytes its files take.
    pub fn data(&self) -> u64 {
        self.data
    }

    /// Whether `/dev` of the image was left out.
    pub fn left_out_dev(&self) -> bool {
        self.dev
    }

    /// Puts the next layer, an unpacked tar archive, over those before. After
    /// an error the tree is of no use.
    pub fn add(&mut self, layer: impl Read) -> Result<(), String> {
        self.layers += 1;
        let (number, most) = (self.layers, self.limits.layers);
        if number > most {
            return Err(format!("the image has more than {most} layers"));
        }
        let mut bytes = self.limits.bytes;
        let mut archive = Archive::new(layer, &mut bytes);
        let mut read = || {
            while let Some(entry) = archive.next()? {
                self.limits.entries =
                    (self.limits.entries.checked_sub(1)).ok_or("has too many entries")?;
                let path = named(&entry.path);
                (self.put(entry, &mut archive)).map_err(|e| format!("{path}: {e}"))?;
            }
            Ok(())
        };
        let done = read().map_err(|e: String| format!("layer {number}: {e}"));
        self.limits.bytes = bytes;
        done
    }

    fn put<R: Read>(&mut self, entry: Entry, archive: &mut Archive<'_, R>) -> Result<(), String> {
        let path = parts(&entry.path)?;
        match path[..] {
            [b"dev", ..] => {
                self.dev = true;
                return archive.skip(entry.size);
            }
            [b"run", b"rhizo" | b".wh.rhizo", ..] => return Err("is the kernel's".into()),
            _ => {}
        }
        let Some((&name, above)) = path.split_last() else {
            return match entry.kind {
                Kind::Dir => Ok(()),
                _ => Err("the root is no directory".into()),
            };
        };
        if above.iter().any(|n| n.starts_with(b".wh.")) {
            return Err("is below a whiteout".into());
        }
        if let Some(gone) = name.strip_prefix(b".wh.") {
            if entry.kind != Kind::File || entry.size > 0 {
                return Err("a whiteout is an empty file".into());
            }
            return self.white_out(above, gone);
        }
        let what = match entry.kind {
            Kind::Dir => {
                let layer = self.layers;
                let there = self.dir(above)?.names.get_mut(name);
                if let Some(Node {
                    what: What::Dir(_),
                    layer: of,
                }) = there
                {
                    *of = layer;
                    return Ok(());
                }
                What::Dir(Dir::default())
            }
            Kind::File => {
                // What it replaces makes room for it.
                self.remove(above, name)?;
                let size = entry.size.next_multiple_of(BLOCK as u64);
                if size > self.limits.data - self.data {
                    let most = self.limits.data >> 20;
                    return Err(format!("the files take more than {most} MiB"));
                }
                self.data += size;
                What::File(Rc::new(archive.data(entry.size)?))
            }
            Kind::Symlink => {
                let target = entry.target;
                if target.is_empty() || target.len() > TARGET_MAX || target.contains(&0) {
                    return Err("a link to an empty, broken or too long path".into());
                }
                What::Link(target)
            }
            Kind::HardLink => {
                let file = self.file(&parts(&entry.target)?);
                let missing =
                    || format!("a hard link to {}, no file before it", named(&entry.target));
                What::File(file.ok_or_else(missing)?)
            }
            Kind::Other(what) => return Err(format!("is {what}")),
        };
        self.remove(above, name)?;
        one_more(&mut self.names, self.limits.names)?;
        let layer = self.layers;
        self.dir(above)?
            .names
            .insert(name.to_vec(), Node { what, layer });
        Ok(())
    }

    /// The directory `path`, made with those above it if missing. Nothing on
    /// the way is followed or replaced.
    fn dir(&mut self, path: &[&[u8]]) -> Result<&mut Dir, String> {
        let (most, layer) = (self.limits.names, self.layers);
        let mut at = &mut self.root;
        for &name in path {
            if !at.names.contains_key(name) {
                one_more(&mut self.names, most)?;
                let what = What::Dir(Dir::default());
                at.names.insert(name.to_vec(), Node { what, layer });
            }
            at = match at.names.get_mut(name).map(|n| &mut n.what) {
                Some(What::Dir(dir)) => dir,
                _ => return Err(format!("{} is no directory", named(name))),
            };
        }
        Ok(at)
    }

    /// The file `path`, no link on the way followed.
    fn file(&self, path: &[&[u8]]) -> Option<Rc<Vec<u8>>> {
        let (name, above) = path.split_last()?;
        let mut at = &self.root;
        for &name in above {
            let What::Dir(dir) = &at.names.get(name)?.what else {
                return None;
            };
            at = dir;
        }
        match &at.names.get(*name)?.what {
            What::File(file) => Some(file.clone()),
            _ => None,
        }
    }

    /// Takes `name` out of directory `above`, with all below it.
    fn remove(&mut self, above: &[&[u8]], name: &[u8]) -> Result<(), String> {
        if let Some(node) = self.dir(above)?.names.remove(name) {
            self.forget(node);
        }
        Ok(())
    }

    /// Whiteout `.wh.GONE` in directory `above`: what earlier layers left at
    /// that name goes, or in the whole directory if it is opaque; what this
    /// layer gave stays, before it in the archive or after.
    fn white_out(&mut self, above: &[&[u8]], gone: &[u8]) -> Result<(), String> {
        let layer = self.layers;
        let dir = self.dir(above)?;
        let mut old = Vec::new();
        match gone {
            b".wh..opq" => earlier(dir, layer, &mut old),
            b"" | b"." | b".." => return Err("a whiteout of no name".into()),
            _ if gone.starts_with(b".wh.") => return Err("an unknown whiteout".into()),
            _ => {
                if let Some(node) = dir.names.get_mut(gone) {
                    if let What::Dir(below) = &mut node.what {
                        earlier(below, layer, &mut old);
                    }
                    if goes(node, layer) {
                        old.extend(dir.names.remove(gone));
                    }
                }
            }
        }
        for node in old {
            self.forget(node);
        }
        Ok(())
    }

    /// Counts `node`, taken out of the tree, and all below it no more.
    fn forget(&mut self, node: Node) {
        self.names -= 1;
        match node.what {
            What::Dir(dir) => dir.names.into_values().for_each(|n| self.forget(n)),
            // Its last name: its blocks go with it.
            What::File(file) => {
                if let Some(data) = Rc::into_inner(file) {
                    self.data -= data.len().next_multiple_of(BLOCK) as u64;
                }
            }
            What::Link(_) => {}
        }
    }
}

fn one_more(names: &mut usize, most: usize) -> Result<(), String> {
    if *names == most {
        return Err(format!("the image has more than {most} files"));
    }
    *names += 1;
    Ok(())
}

/// Whether a whiteout of layer `layer` takes `node`, whose own entries it
/// went through already.
fn goes(node: &Node, layer: u32) -> bool {
    let holds = matches!(&node.what, What::Dir(dir) if !dir.names.is_empty());
    node.layer < layer && !holds
}

/// Moves what layers before `layer` left in `dir` to `old`, the first time
/// this layer asks: it cannot bring more of theirs.
fn earlier(dir: &mut Dir, layer: u32, old: &mut Vec<Node>) {
    if mem::replace(&mut dir.cleared, layer) == layer {
        return;
    }
    for node in dir.names.values_mut() {
        if let What::Dir(below) = &mut node.what {
            earlier(below, layer, old);
        }
    }
    old.extend(
        dir.names
            .extract_if(.., |_, node| goes(node, layer))
            .map(|(_, n)| n),
    );
}

/// The names of a path of an archive, from the image's root.
fn parts(path: &[u8]) -> Result<Vec<&[u8]>, String> {
    if path.len() >= PATH_MAX {
        return Err("a path too long".into());
    }
    if path.contains(&0) {
        return Err("a path with a zero byte".into());
    }
    let names = path.split(|&b| b == b'/');
    let names: Vec<_> = names.filter(|n| !matches!(*n, b"" | b".")).collect();
    match names {
        _ if names.contains(&&b".."[..]) => Err("a path with a \"..\"".into()),
        _ if names.iter().any(|n| n.len() > NAME_MAX) => Err("a name too long".into()),
        _ if names.len() > DEPTH_MAX => Err("a path too deep".into()),
        _ => Ok(names),
    }
}

/// `path` as an error shows it.
fn named(path: &[u8]) -> String {
    match path.get(..200) {
        Some(start) if path.len() > 200 => format!("{}...", shown(start)),
        _ => shown(path),
    }
}
