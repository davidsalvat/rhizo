//! Delta files (format version 16; design D4 of `add-cell-modules`): a
//! sub-template's file records the pages it has in common with its base
//! module as base page records, "the same as the base's page at this
//! address", and names the base by the BLAKE2b-512 digest of its file. It
//! loads only against that base, whose frames those pages then share: one
//! copy of CPython for every Python module, in memory and on disk.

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
    b.extend_from_slice(&tree);
    let sum = crc(&b);
    b.extend_from_slice(&sum.to_le_bytes());
    Ok(b)
}
