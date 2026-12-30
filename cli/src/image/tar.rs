//! The entries of a tar archive, one after another, each length checked
//! before the bytes it announces are kept (design D4 of `add-images`).
//!
//! From the published formats: POSIX.1-2024 `pax` (`ustar` headers, `x` and
//! `g` records) and GNU tar's long names (`L`, `K`). Where two readers could
//! see different entries in the same bytes, the archive is refused.

use std::io::{ErrorKind, Read};

/// Bytes of a header, and what an entry's data is padded to.
pub(super) const BLOCK: usize = 512;
/// Most bytes of the records that come before an entry: a long name, or its
/// extended attributes, which are dropped.
const RECORDS_MAX: u64 = 1 << 20;

/// What an entry is. Its data follows for a file only.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    File,
    Dir,
    Symlink,
    HardLink,
    /// A device, a FIFO, a sparse file, or a kind no one knows.
    Other(&'static str),
}

#[derive(Debug)]
pub struct Entry {
    /// As the archive gives them: not checked.
    pub path: Vec<u8>,
    pub target: Vec<u8>,
    pub kind: Kind,
    /// Bytes of data to take with [`Archive::data`] or [`Archive::skip`].
    pub size: u64,
}

/// An archive read once, from its start to its end.
#[derive(Debug)]
pub struct Archive<'a, R> {
    from: R,
    /// Bytes that may still be read.
    left: &'a mut u64,
}

/// What the records before a header say of its entry.
#[derive(Default)]
struct Records {
    path: Option<Vec<u8>>,
    target: Option<Vec<u8>>,
    size: Option<Vec<u8>>,
    sparse: bool,
}

/// The header of a file `name` of `size` bytes, both short enough for one.
pub(super) fn header(name: &str, size: u64) -> [u8; BLOCK] {
    let mut h = [0; BLOCK];
    h[..name.len()].copy_from_slice(name.as_bytes());
    h[100..107].copy_from_slice(b"0000644");
    h[124..135].copy_from_slice(format!("{size:011o}").as_bytes());
    h[148..156].fill(b' '); // the sum counts itself as blanks
    h[156] = b'0';
    h[257..265].copy_from_slice(b"ustar\x0000");
    let sum: u32 = h.iter().map(|&b| u32::from(b)).sum();
    h[148..155].copy_from_slice(format!("{sum:06o}\0").as_bytes());
    h
}

impl<'a, R: Read> Archive<'a, R> {
    /// The archive in `from`, of which at most `left` bytes are read.
    pub fn new(from: R, left: &'a mut u64) -> Self {
        Self { from, left }
    }

    /// Bytes that may still be read.
    pub fn left(&self) -> u64 {
        *self.left
    }

    /// The next entry, once the data of the one before was taken.
    pub fn next(&mut self) -> Result<Option<Entry>, String> {
        let mut records = Records::default();
        let mut any = false;
        loop {
            let mut header = [0; BLOCK];
            match self.fill(&mut header)? {
                0 if any => return Err("ends after a long name or its records".into()),
                0 => return Ok(None),
                BLOCK => {}
                _ => return Err("ends inside a header".into()),
            }
            if header == [0; BLOCK] {
                if any {
                    return Err("ends after a long name or its records".into());
                }
                return self.end().map(|()| None);
            }
            check_sum(&header)?;
            let size = octal(&header[124..136]).ok_or("a size that is no octal number")?;
            let kind = header[156];
            if !matches!(kind, b'L' | b'K' | b'x' | b'g') {
                return records.entry(&header, size).map(Some);
            }
            any = true;
            if size > RECORDS_MAX {
                return Err(format!("records of {size} bytes before an entry"));
            }
            let mut data = self.data(size)?;
            match kind {
                b'x' => records.pax(&data)?,
                b'g' => {
                    let mut all = Records::default();
                    all.pax(&data)?;
                    if all.path.is_some()
                        || all.target.is_some()
                        || all.size.is_some()
                        || all.sparse
                    {
                        return Err("one path, target or size for all its entries".into());
                    }
                }
                _ => {
                    // The zero byte at its end.
                    if data.last() == Some(&0) {
                        data.pop();
                    }
                    set(
                        if kind == b'L' {
                            &mut records.path
                        } else {
                            &mut records.target
                        },
                        &data,
                    )?;
                }
            }
        }
    }

    /// `size` bytes of data and the padding after them. The memory it takes
    /// grows with what the archive really holds.
    pub fn data(&mut self, size: u64) -> Result<Vec<u8>, String> {
        let mut data = Vec::new();
        self.pass(size, |piece| data.extend_from_slice(piece))?;
        Ok(data)
    }

    pub fn skip(&mut self, size: u64) -> Result<(), String> {
        self.pass(size, |_| ())
    }

    fn pass(&mut self, size: u64, mut each: impl FnMut(&[u8])) -> Result<(), String> {
        let mut piece = [0; 32 * 1024];
        let mut left = size;
        while left > 0 {
            let len = left.min(piece.len() as u64) as usize;
            if self.fill(&mut piece[..len])? < len {
                return Err("ends inside an entry's data".into());
            }
            each(&piece[..len]);
            left -= len as u64;
        }
        let padding = (size as usize).wrapping_neg() % BLOCK;
        match self.fill(&mut piece[..padding])? == padding {
            true => Ok(()),
            false => Err("ends inside an entry's data".into()),
        }
    }

    /// Reads on after the first block of zeros, which ends the archive: more
    /// entries behind it would be some reader's.
    fn end(&mut self) -> Result<(), String> {
        let mut piece = [0; 32 * 1024];
        loop {
            match self.fill(&mut piece)? {
                0 => return Ok(()),
                n if piece[..n].iter().any(|&b| b != 0) => {
                    return Err("holds more after its end".into());
                }
                _ => {}
            }
        }
    }

    /// Fills `into`, or as much as there is.
    fn fill(&mut self, into: &mut [u8]) -> Result<usize, String> {
        let mut at = 0;
        while at < into.len() {
            match self.from.read(&mut into[at..]) {
                Ok(0) => break,
                Ok(n) => at += n,
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                Err(e) => return Err(format!("cannot be read: {e}")),
            }
        }
        *self.left = (self.left.checked_sub(at as u64)).ok_or("takes too many bytes unpacked")?;
        Ok(at)
    }
}

impl Records {
    /// Takes the records of a `pax` header: `LENGTH KEY=VALUE\n`, the length
    /// that of the whole record.
    fn pax(&mut self, mut data: &[u8]) -> Result<(), String> {
        const BROKEN: &str = "broken records before an entry";
        while !data.is_empty() {
            let space = data.iter().position(|&b| b == b' ').ok_or(BROKEN)?;
            let len = decimal(&data[..space]).ok_or(BROKEN)? as usize;
            let record = data.get(space + 1..len).ok_or(BROKEN)?;
            let record = record.strip_suffix(b"\n").ok_or(BROKEN)?;
            let equals = record.iter().position(|&b| b == b'=').ok_or(BROKEN)?;
            let (key, value) = (&record[..equals], &record[equals + 1..]);
            match key {
                b"path" => set(&mut self.path, value)?,
                b"linkpath" => set(&mut self.target, value)?,
                b"size" => set(&mut self.size, value)?,
                _ => self.sparse |= key.starts_with(b"GNU.sparse."),
            }
            data = &data[len..];
        }
        Ok(())
    }

    fn entry(self, header: &[u8; BLOCK], size: u64) -> Result<Entry, String> {
        // A size that does not fit the header is past every limit.
        if self.size.is_some_and(|s| decimal(&s) != Some(size)) {
            return Err("two sizes for one entry".into());
        }
        let path = self.path.unwrap_or_else(|| {
            let name = text(&header[..100]);
            match (&header[257..265], text(&header[345..500])) {
                (b"ustar\x0000", prefix) if !prefix.is_empty() => [prefix, b"/", name].concat(),
                _ => name.to_vec(),
            }
        });
        let kind = match header[156] {
            _ if self.sparse => Kind::Other("a sparse file"),
            // As archives older than POSIX say a directory.
            b'0' | 0 if path.ends_with(b"/") => Kind::Dir,
            b'0' | 0 => Kind::File,
            b'1' => Kind::HardLink,
            b'2' => Kind::Symlink,
            b'3' | b'4' => Kind::Other("a device"),
            b'5' => Kind::Dir,
            b'6' => Kind::Other("a FIFO"),
            b'S' => Kind::Other("a sparse file"),
            _ => Kind::Other("an entry of an unknown kind"),
        };
        // Some readers take a link's data, others the next header there.
        if size > 0 && matches!(kind, Kind::Dir | Kind::Symlink | Kind::HardLink) {
            return Err("data after a link or a directory".into());
        }
        let target = (self.target).unwrap_or_else(|| text(&header[157..257]).to_vec());
        Ok(Entry {
            path,
            target,
            kind,
            size,
        })
    }
}

fn set(slot: &mut Option<Vec<u8>>, value: &[u8]) -> Result<(), String> {
    match slot.replace(value.to_vec()) {
        None => Ok(()),
        Some(_) => Err("two names or sizes for one entry".into()),
    }
}

/// A field up to its zero byte.
fn text(field: &[u8]) -> &[u8] {
    field.split(|&b| b == 0).next().unwrap_or_default()
}

/// A number in a header: octal digits, spaces before, zeros or spaces after.
fn octal(field: &[u8]) -> Option<u64> {
    let digits = field.trim_ascii_start();
    let end = digits.iter().position(|b| matches!(b, 0 | b' '));
    let (digits, rest) = digits.split_at(end.unwrap_or(digits.len()));
    if rest.iter().any(|b| !matches!(b, 0 | b' ')) {
        return None;
    }
    digits.iter().try_fold(0, |n: u64, b| {
        matches!(b, b'0'..=b'7').then(|| n * 8 + u64::from(b - b'0'))
    })
}

fn decimal(digits: &[u8]) -> Option<u64> {
    let all = !digits.is_empty() && digits.iter().all(u8::is_ascii_digit);
    all.then(|| std::str::from_utf8(digits).ok()?.parse().ok())?
}

/// The sum of the header's bytes, its own field as spaces.
fn check_sum(header: &[u8; BLOCK]) -> Result<(), String> {
    let sum = |bytes: &[u8]| bytes.iter().map(|&b| u64::from(b)).sum::<u64>();
    match octal(&header[148..156]) == Some(sum(&header[..148]) + 8 * 32 + sum(&header[156..])) {
        true => Ok(()),
        false => Err("is no tar archive, or a damaged one".into()),
    }
}
