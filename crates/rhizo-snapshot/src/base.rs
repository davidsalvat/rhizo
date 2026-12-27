//! Delta files (format version 16; design D4 of `add-cell-modules`): a
//! sub-template's file records the pages it has in common with its base
//! module as base page records, "the same as the base's page at this
//! address", and names the base by the BLAKE2b-512 digest of its file. It
//! loads only against that base, whose frames those pages then share: one
//! copy of CPython for every Python module, in memory and on disk.
//!
//! A diff save (change `diff-save`) is a delta file too, whose base is the
//! cell's previous tracked save: the host names that base by digest
//! ([`name_base`]) and rebuilds the whole file before a load
//! ([`rebuild`], design D3).

use super::*;

/// The base module of a delta file, as whoever decodes the file holds it:
/// the kernel's loaded template, or a base file on the host.
pub trait Base {
    /// The frame holding the base's page at `virt`, if the base maps one
    /// page of `size` there, with one more reference taken for the
    /// snapshot; `None` otherwise.
    fn share(&mut self, virt: u64, size: PageSize) -> Option<u64>;
    /// Copies the base's memory at `virt` into `to`; `false` if the base
    /// does not map all of it.
    fn read(&mut self, virt: u64, to: &mut [u8]) -> bool;
}

/// A base file decoded on the host: it has no frames to share, so its
/// pages are copied.
impl Base for &Snapshot {
    fn share(&mut self, _virt: u64, _size: PageSize) -> Option<u64> {
        None
    }

    fn read(&mut self, virt: u64, to: &mut [u8]) -> bool {
        let mut at = 0;
        while at < to.len() {
            let addr = virt + at as u64;
            let Some(page) = self.find(addr).map(|i| self.page(i)) else {
                return false;
            };
            let Data::Bytes(data) = page.data else {
                return false;
            };
            let from = (addr - page.virt) as usize;
            let n = (data.len() - from).min(to.len() - at);
            to[at..at + n].copy_from_slice(&data[from..from + n]);
            at += n;
        }
        true
    }
}

impl Snapshot {
    /// Loads the base page records of a snapshot being decoded against
    /// `base` (its records, tree section and length validated): each
    /// becomes a reference to the base's frame, or else holds a copy of the
    /// base's contents (`BadPage` if the base does not map them). The base
    /// digest goes from the tree section: a decoded snapshot names no base.
    pub(crate) fn resolve(&mut self, base: &mut impl Base) -> Result<(), FormatError> {
        let mut copies = false;
        for i in 0..self.page_count() {
            let rec = self.records + i * RECORD;
            if self.bytes[rec + REFERS] != BASE {
                continue;
            }
            let size = match self.bytes[rec + 16] {
                1 => PageSize::Large,
                _ => PageSize::Small,
            };
            match base.share(u64_at(&self.bytes, rec), size) {
                Some(phys) => {
                    self.bytes[rec + 8..rec + 16].copy_from_slice(&phys.to_le_bytes());
                    self.bytes[rec + REFERS] = 1;
                    self.frames += 1;
                }
                None => copies = true,
            }
        }
        if copies {
            self.copy_base_pages(base)?;
        }
        tree::drop_base(&mut self.bytes, self.tree);
        Ok(())
    }

    /// Lays the snapshot out again with the base's contents in place of
    /// the base page records left, as page data.
    #[cold]
    fn copy_base_pages(&mut self, base: &mut impl Base) -> Result<(), FormatError> {
        let (records, pages) = (self.records, self.page_count());
        let data_start = records + pages * RECORD;
        let size = |b: &[u8], rec: usize| match b[rec + 16] {
            1 => PageSize::Large.bytes(),
            _ => PageSize::Small.bytes(),
        };
        let mut b = self.bytes[..data_start].to_vec();
        let (mut offset, mut data_len) = (0u64, 0u64);
        for i in 0..pages {
            let rec = records + i * RECORD;
            match b[rec + REFERS] {
                0 | BASE => {
                    data_len += (b[rec + REFERS] == 0) as u64 * size(&b, rec);
                    b[rec + 8..rec + 16].copy_from_slice(&offset.to_le_bytes());
                    b[rec + REFERS] = 0;
                    offset += size(&b, rec);
                }
                _ => {}
            }
        }
        b.reserve(offset as usize + self.bytes.len() - data_start - data_len as usize);
        for i in 0..pages {
            let rec = records + i * RECORD;
            let n = size(&self.bytes, rec) as usize;
            match self.bytes[rec + REFERS] {
                0 => {
                    let at = data_start + u64_at(&self.bytes, rec + 8) as usize;
                    b.extend_from_slice(&self.bytes[at..at + n]);
                }
                BASE => {
                    let at = b.len();
                    b.resize(at + n, 0);
                    if !base.read(u64_at(&self.bytes, rec), &mut b[at..]) {
                        return Err(FormatError::BadPage { index: i });
                    }
                }
                _ => {}
            }
        }
        b.extend_from_slice(&self.bytes[data_start + data_len as usize..]);
        self.files = b.len() - (self.bytes.len() - self.files);
        self.signals = b.len() - (self.bytes.len() - self.signals);
        self.tree = b.len() - (self.bytes.len() - self.tree);
        self.bytes = b;
        Ok(())
    }
}

/// The delta file of `full` against its base `base` (both exported
/// snapshots for `machine`, neither a delta), the base's file having
/// digest `digest` (BLAKE2b-512, computed by the host): every page of
/// `full` that `base` has at the same address, of the same size and with
/// the same contents, becomes a base page record, and the tree section
/// names the base. Made on the host (`rhizo module`); loading it against
/// that base restores what `full` restores.
pub fn delta(
    full: &[u8],
    base: &[u8],
    digest: &[u8; 64],
    machine: Machine,
    crc: Crc32c,
) -> Result<Vec<u8>, FormatError> {
    let full = Snapshot::from_bytes(full.to_vec(), machine, crc)?;
    let base = Snapshot::from_bytes(base.to_vec(), machine, crc)?;
    let (records, pages) = (full.records, full.page_count());
    let same: Vec<bool> = (0..pages)
        .map(|i| {
            let page = full.page(i);
            let at = base.find(page.virt).map(|j| base.page(j));
            at.is_some_and(|b| b.virt == page.virt && b.size == page.size && b.data == page.data)
        })
        .collect();
    let mut b = full.bytes[..records + pages * RECORD].to_vec();
    let mut offset = 0u64;
    for (i, &same) in same.iter().enumerate() {
        let rec = records + i * RECORD;
        let at = if same { 0 } else { offset };
        b[rec + 8..rec + 16].copy_from_slice(&at.to_le_bytes());
        b[rec + REFERS] = if same { BASE } else { 0 };
        if !same {
            offset += full.page(i).size.bytes();
        }
    }
    for (i, &same) in same.iter().enumerate() {
        if let (false, Data::Bytes(data)) = (same, full.page(i).data) {
            b.extend_from_slice(data);
        }
    }
    b.extend_from_slice(&full.bytes[full.files_at()..full.tree]);
    let mut tree = full.bytes[full.tree..].to_vec();
    tree::add_base(&mut tree, digest);
    // No export id: a file naming a base by digest with one is a diff
    // save (`is_diff_save`), which `rhizo load` rebuilds.
    tree::set_ids(&mut tree, 0, 0);
    b.extend_from_slice(&tree);
    let sum = crc(&b);
    b.extend_from_slice(&sum.to_le_bytes());
    Ok(b)
}

/// What the host reads of a saved file to save or load diffs (change
/// `diff-save`, design D2 and D3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Saved {
    /// The export id of a tracked save, 0 for an untracked one.
    pub export_id: u64,
    /// The export id of the save a diff the kernel wrote is relative to;
    /// 0 for a whole file, or once the host named its base.
    pub since: u64,
    /// The digest of the base file a diff the host named loads against.
    pub base: Option<[u8; 64]>,
}

/// The ids and base of `file`, an exported snapshot of the current format
/// version, its checksum and tree section checked; its pages are not.
pub fn saved(file: &[u8], crc: Crc32c) -> Result<Saved, FormatError> {
    let tree = tree_section(file, crc)?;
    let (export_id, since) = tree::ids(tree);
    Ok(Saved {
        export_id,
        since,
        base: tree::base(tree),
    })
}

/// The tree section of `file`, as [`saved`] checks it, without its length.
fn tree_section(file: &[u8], crc: Crc32c) -> Result<&[u8], FormatError> {
    if file.len() < HEADER + STATE + CHECKSUM {
        return Err(FormatError::Truncated);
    }
    if &file[..8] != MAGIC {
        return Err(FormatError::BadMagic);
    }
    let version = u32::from_le_bytes([file[8], file[9], file[10], file[11]]);
    if version != VERSION {
        return Err(FormatError::Version(version));
    }
    let (b, sum) = file.split_at(file.len() - CHECKSUM);
    if crc(b).to_le_bytes() != sum {
        return Err(FormatError::Checksum);
    }
    let at = section_after(b, 4)?;
    if b.len() < at + 8 || u64_at(b, at) != (b.len() - at - 8) as u64 {
        return Err(FormatError::Truncated);
    }
    let tree = &b[at + 8..];
    tree::decode(tree).ok_or(FormatError::BadTree)?;
    Ok(tree)
}

/// Whether `file` is a diff save the host named (change `diff-save`): it
/// names its base by digest and has an export id, being tracked. A
/// module's delta file ([`delta`]) names its base too, with no export
/// id: the kernel loads it against the module it holds.
pub fn is_diff_save(file: &[u8], crc: Crc32c) -> bool {
    saved(file, crc).is_ok_and(|s| s.base.is_some() && s.export_id != 0)
}

/// `diff`, a diff the kernel wrote (it names the save it is relative to
/// by export id), naming that save's file by its digest `digest` instead
/// (design D2 of `diff-save`), as delta files name their base. `BadTree`
/// if `diff` is not such a diff.
pub fn name_base(diff: &[u8], digest: &[u8; 64], crc: Crc32c) -> Result<Vec<u8>, FormatError> {
    let found = saved(diff, crc)?;
    if found.since == 0 || found.base.is_some() {
        return Err(FormatError::BadTree);
    }
    let mut b = diff[..diff.len() - CHECKSUM].to_vec();
    let at = section_after(&b, 4)?;
    let mut tree = b.split_off(at);
    tree::add_base(&mut tree, digest);
    b.extend_from_slice(&tree);
    let sum = crc(&b);
    b.extend_from_slice(&sum.to_le_bytes());
    Ok(b)
}

/// The whole file of `diff`, a file naming its base by digest, against
/// `base`, that base's file, itself whole (design D3 of `diff-save`): what
/// a whole save of the same cell restores. The caller found `base` by
/// the digest `diff` names. It keeps `diff`'s export id.
pub fn rebuild(diff: &[u8], base: &[u8], crc: Crc32c) -> Result<Vec<u8>, FormatError> {
    saved(diff, crc)?.base.ok_or(FormatError::NoBase)?;
    let machine = match u16::from_le_bytes([diff[12], diff[13]]) {
        183 => Machine::Aarch64,
        62 => Machine::X86_64,
        found => {
            return Err(FormatError::Machine {
                expected: Machine::X86_64 as u16,
                found,
            });
        }
    };
    let base = Snapshot::from_bytes(base.to_vec(), machine, crc)?;
    let whole =
        Snapshot::from_bytes_on(diff.to_vec(), machine, crc, |_| Some(&base), |_, _, _| {})?;
    Ok(whole.sealed(whole.bytes.clone(), crc))
}

/// Why a chain of diffs is not rebuilt ([`rebuild_chain`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChainError {
    /// No file has the digest a file of the chain names as its base.
    Missing([u8; 64]),
    /// The file found for a base does not have the digest named.
    NotItsBase([u8; 64]),
    /// A base the chain names twice: it would loop.
    Loop([u8; 64]),
    /// File `link` of the chain (0 the file loaded) is not a snapshot
    /// this code reads, or does not rebuild against its base.
    Format { link: usize, error: FormatError },
}

/// The whole file of `file` (design D3 of `diff-save`): itself if it is
/// no diff save ([`is_diff_save`]: a module's delta stays as it is);
/// else rebuilt, through the chain of diffs it heads, against the first
/// whole file. `find` gives the file it holds for a
/// digest, and `digest` computes a file's (BLAKE2b-512 on the host): each
/// base is checked to be the one named before a page of it is used.
/// Each link costs one decode of the file before it, made whole, so a
/// chain of `n` links costs `n` whole files, not `n` squared; the diffs
/// of the chain are held at once.
pub fn rebuild_chain(
    file: Vec<u8>,
    mut find: impl FnMut(&[u8; 64]) -> Option<Vec<u8>>,
    digest: impl Fn(&[u8]) -> [u8; 64],
    crc: Crc32c,
) -> Result<Vec<u8>, ChainError> {
    let names = |link: usize, b: &[u8]| {
        saved(b, crc)
            .map(|s| s.base)
            .map_err(|error| ChainError::Format { link, error })
    };
    if !is_diff_save(&file, crc) {
        return Ok(file);
    }
    let Some(mut named) = names(0, &file)? else {
        return Ok(file);
    };
    let mut chain = alloc::vec![file];
    let mut seen = alloc::collections::BTreeSet::new();
    let first = loop {
        if !seen.insert(named) {
            return Err(ChainError::Loop(named));
        }
        let base = find(&named).ok_or(ChainError::Missing(named))?;
        if digest(&base) != named {
            return Err(ChainError::NotItsBase(named));
        }
        match names(chain.len(), &base)? {
            Some(next) => {
                chain.push(base);
                named = next;
            }
            None => break base,
        }
    };
    chain
        .into_iter()
        .enumerate()
        .rev()
        .try_fold(first, |whole, (link, diff)| {
            rebuild(&diff, &whole, crc).map_err(|error| ChainError::Format { link, error })
        })
}
