//! KV state outside the engine (design D7): the engine-neutral block a
//! session's keys and values travel in, and the index that shares blocks
//! by content within a domain, never across.
//!
//! A block's bytes:
//!
//! ```text
//! 'K' 'V' version model[32] layers:u16 kv_heads:u16 head_dim:u16 dtype:u8
//! rope_theta:u32 first:u32 count:u32 tokens[count]:u32 data
//! ```
//!
//! little endian. `data` holds, for each layer, the keys then the values
//! of the block's tokens, one row of `kv_heads * head_dim` elements per
//! token, row-major. Decoding is checked like frames: a block may come
//! from a file or a broker.

use crate::{Dtype, Fingerprint, Layout};
use alloc::collections::BTreeMap;
use alloc::vec::Vec;

/// The container's version, in every block.
pub const VERSION: u8 = 1;
/// The bytes every block starts with.
pub const MAGIC: [u8; 2] = *b"KV";
/// Bytes of a block before its tokens.
pub const HEADER_LEN: usize = 54;
/// Most tokens in one block.
pub const MAX_TOKENS: usize = 1 << 16;

/// Why a block could not be decoded or assembled.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    /// Not a block of this version.
    Foreign,
    /// Lengths that do not match the layout, too many tokens, unknown
    /// fields, or blocks that do not follow one another.
    Malformed,
}

/// Keys and values of consecutive tokens of one model, in no engine's
/// form.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KvBlock {
    pub model: Fingerprint,
    pub layout: Layout,
    /// Position of the first token in its sequence.
    pub first: u32,
    pub tokens: Vec<u32>,
    pub data: Vec<u8>,
}

/// Bytes of one token's row (`kv_heads * head_dim` elements) in `layout`;
/// `None` if `q8_0` rows do not fill whole blocks of 32.
pub fn row_bytes(layout: &Layout) -> Option<usize> {
    let elements = usize::from(layout.kv_heads) * usize::from(layout.head_dim);
    match layout.dtype {
        Dtype::F32 => Some(elements * 4),
        Dtype::F16 | Dtype::Bf16 => Some(elements * 2),
        Dtype::Q8_0 => (elements % 32 == 0).then_some(elements / 32 * 34),
    }
}

/// Bytes of the data of `tokens` tokens in `layout`.
pub fn data_bytes(layout: &Layout, tokens: usize) -> Option<usize> {
    row_bytes(layout)?
        .checked_mul(tokens)?
        .checked_mul(2)?
        .checked_mul(usize::from(layout.layers))
}

fn dtype(byte: u8) -> Option<Dtype> {
    Some(match byte {
        1 => Dtype::F32,
        2 => Dtype::F16,
        3 => Dtype::Bf16,
        4 => Dtype::Q8_0,
        _ => return None,
    })
}

impl KvBlock {
    /// Appends the block's bytes to `out`.
    pub fn encode(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&MAGIC);
        out.push(VERSION);
        out.extend_from_slice(&self.model);
        out.extend_from_slice(&self.layout.layers.to_le_bytes());
        out.extend_from_slice(&self.layout.kv_heads.to_le_bytes());
        out.extend_from_slice(&self.layout.head_dim.to_le_bytes());
        out.push(self.layout.dtype as u8);
        out.extend_from_slice(&self.layout.rope_theta.to_le_bytes());
        out.extend_from_slice(&self.first.to_le_bytes());
        out.extend_from_slice(&(self.tokens.len() as u32).to_le_bytes());
        for t in &self.tokens {
            out.extend_from_slice(&t.to_le_bytes());
        }
        out.extend_from_slice(&self.data);
    }

    /// The length of the block `bytes` start with (they may hold more
    /// after it, as the pages of a snapshot do), checked as
    /// [`decode`](Self::decode) checks its header. One longer than an
    /// `Import` carries is refused.
    pub fn encoded_len(bytes: &[u8]) -> Result<usize, Error> {
        let block = bytes.get(..HEADER_LEN).ok_or(Error::Malformed)?;
        let (layout, _, count) = Self::header(block)?;
        let data = data_bytes(&layout, count).ok_or(Error::Malformed)?;
        let len = HEADER_LEN + count * 4 + data;
        if len > bytes.len().min(crate::frame::BLOCK_MAX) {
            return Err(Error::Malformed);
        }
        Ok(len)
    }

    /// The block in `bytes`, which hold it and nothing more. Lengths are
    /// checked against the bytes given before anything is allocated.
    pub fn decode(bytes: &[u8]) -> Result<Self, Error> {
        if bytes.len() < HEADER_LEN {
            return Err(Error::Malformed);
        }
        let (layout, first, count) = Self::header(bytes)?;
        let mut model = [0; 32];
        model.copy_from_slice(&bytes[3..35]);
        let data_len = data_bytes(&layout, count).ok_or(Error::Malformed)?;
        let rest = &bytes[HEADER_LEN..];
        if rest.len() != count * 4 + data_len {
            return Err(Error::Malformed);
        }
        let (tokens, data) = rest.split_at(count * 4);
        Ok(Self {
            model,
            layout,
            first,
            tokens: tokens
                .chunks_exact(4)
                .map(|t| u32::from_le_bytes([t[0], t[1], t[2], t[3]]))
                .collect(),
            data: data.to_vec(),
        })
    }

    /// The layout, first position and token count of the header `bytes`
    /// start with (at least [`HEADER_LEN`] of them).
    fn header(bytes: &[u8]) -> Result<(Layout, u32, usize), Error> {
        if bytes.len() < HEADER_LEN {
            return Err(Error::Malformed);
        }
        if bytes[..2] != MAGIC || bytes[2] != VERSION {
            return Err(Error::Foreign);
        }
        let u16_at = |i: usize| u16::from_le_bytes([bytes[i], bytes[i + 1]]);
        let u32_at =
            |i: usize| u32::from_le_bytes([bytes[i], bytes[i + 1], bytes[i + 2], bytes[i + 3]]);
        let layout = Layout {
            layers: u16_at(35),
            kv_heads: u16_at(37),
            head_dim: u16_at(39),
            dtype: dtype(bytes[41]).ok_or(Error::Malformed)?,
            rope_theta: u32_at(42),
        };
        let (first, count) = (u32_at(46), u32_at(50) as usize);
        if count > MAX_TOKENS || first.checked_add(count as u32).is_none() {
            return Err(Error::Malformed);
        }
        Ok((layout, first, count))
    }

    /// Whether the data's length fits the layout and the tokens.
    pub fn is_whole(&self) -> bool {
        self.tokens.len() <= MAX_TOKENS
            && data_bytes(&self.layout, self.tokens.len()) == Some(self.data.len())
    }

    /// The block cut into blocks of `n` tokens (the last one shorter), in
    /// order; `None` for a block that is not whole, or `n` 0.
    pub fn split(&self, n: usize) -> Option<Vec<KvBlock>> {
        if n == 0 || !self.is_whole() {
            return None;
        }
        let row = row_bytes(&self.layout)?;
        let len = self.tokens.len();
        let out = (0..len)
            .step_by(n)
            .map(|from| {
                let to = (from + n).min(len);
                // Each layer's keys, then its values: 2 * layers sections.
                let data = (0..2 * usize::from(self.layout.layers))
                    .flat_map(|s| &self.data[(s * len + from) * row..(s * len + to) * row])
                    .copied()
                    .collect();
                KvBlock {
                    model: self.model,
                    layout: self.layout,
                    first: self.first + from as u32,
                    tokens: self.tokens[from..to].to_vec(),
                    data,
                }
            })
            .collect();
        Some(out)
    }

    /// Blocks that follow one another (same model and layout, each one
    /// starting where the one before ends) joined into one.
    pub fn join(blocks: &[KvBlock]) -> Result<KvBlock, Error> {
        let first = blocks.first().ok_or(Error::Malformed)?;
        let row = row_bytes(&first.layout).ok_or(Error::Malformed)?;
        let mut next = first.first;
        for b in blocks {
            if b.model != first.model
                || b.layout != first.layout
                || b.first != next
                || !b.is_whole()
            {
                return Err(Error::Malformed);
            }
            next = next
                .checked_add(b.tokens.len() as u32)
                .ok_or(Error::Malformed)?;
        }
        let tokens: Vec<u32> = blocks
            .iter()
            .flat_map(|b| b.tokens.iter().copied())
            .collect();
        if tokens.len() > MAX_TOKENS {
            return Err(Error::Malformed);
        }
        let mut data =
            Vec::with_capacity(data_bytes(&first.layout, tokens.len()).ok_or(Error::Malformed)?);
        for section in 0..2 * usize::from(first.layout.layers) {
            for b in blocks {
                let len = row * b.tokens.len();
                data.extend_from_slice(&b.data[section * len..(section + 1) * len]);
            }
        }
        Ok(KvBlock {
            model: first.model,
            layout: first.layout,
            first: first.first,
            tokens,
            data,
        })
    }
}

/// A block in a [`KvIndex`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct BlockId(u32);

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct Key {
    domain: u32,
    model: Fingerprint,
    /// The block before it in its sequence; `None` for a first block.
    parent: Option<BlockId>,
    tokens: Vec<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Entry<T> {
    key: Key,
    refs: u32,
    value: T,
}

/// Blocks by content (design D7): a block is found by its domain, its
/// model, the block before it and its own tokens, so a hit means the same
/// whole prefix, with no hash that could collide. Blocks are shared only
/// within a domain: the same prompt in two domains makes two blocks.
///
/// `T` is where a block lives (the kernel's frames). A block holds a
/// reference on the block before it, so a sequence's blocks stay
/// reachable while any of its later blocks is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KvIndex<T> {
    keys: BTreeMap<Key, BlockId>,
    entries: BTreeMap<BlockId, Entry<T>>,
    next: u32,
}

impl<T> Default for KvIndex<T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T> KvIndex<T> {
    /// An empty index (a `const` one, for the kernel's global).
    pub const fn new() -> Self {
        Self {
            keys: BTreeMap::new(),
            entries: BTreeMap::new(),
            next: 1,
        }
    }

    /// The block of `domain` with these tokens after `parent`.
    pub fn find(
        &self,
        domain: u32,
        model: &Fingerprint,
        parent: Option<BlockId>,
        tokens: &[u32],
    ) -> Option<BlockId> {
        let key = Key {
            domain,
            model: *model,
            parent,
            tokens: tokens.to_vec(),
        };
        self.keys.get(&key).copied()
    }

    /// The blocks of `domain` holding the longest prefix of `tokens` in
    /// blocks of `n` tokens, in order.
    pub fn prefix(
        &self,
        domain: u32,
        model: &Fingerprint,
        tokens: &[u32],
        n: usize,
    ) -> Vec<BlockId> {
        let mut out = Vec::new();
        if n == 0 {
            return out;
        }
        let mut parent = None;
        for chunk in tokens.chunks(n) {
            match self.find(domain, model, parent, chunk) {
                Some(id) => {
                    out.push(id);
                    parent = Some(id);
                }
                None => break,
            }
        }
        out
    }

    /// A reference on the block of `domain` with these tokens after
    /// `parent`: the one already there, or a new one holding `value()`.
    /// `None` if `parent` is not a block of the same domain and model.
    pub fn insert(
        &mut self,
        domain: u32,
        model: &Fingerprint,
        parent: Option<BlockId>,
        tokens: &[u32],
        value: impl FnOnce() -> T,
    ) -> Option<BlockId> {
        if let Some(p) = parent {
            let e = self.entries.get(&p)?;
            if e.key.domain != domain || e.key.model != *model {
                return None;
            }
        }
        if let Some(id) = self.find(domain, model, parent, tokens) {
            self.entries.get_mut(&id)?.refs += 1;
            return Some(id);
        }
        let id = BlockId(self.next);
        self.next = self.next.checked_add(1)?;
        if let Some(p) = parent.and_then(|p| self.entries.get_mut(&p)) {
            p.refs += 1;
        }
        let key = Key {
            domain,
            model: *model,
            parent,
            tokens: tokens.to_vec(),
        };
        self.keys.insert(key.clone(), id);
        self.entries.insert(
            id,
            Entry {
                key,
                refs: 1,
                value: value(),
            },
        );
        Some(id)
    }

    /// What block `id` holds, if it is a block of `domain`.
    pub fn get(&self, domain: u32, id: BlockId) -> Option<&T> {
        self.entries
            .get(&id)
            .filter(|e| e.key.domain == domain)
            .map(|e| &e.value)
    }

    /// Drops a reference of `domain` on block `id`; what the blocks that
    /// no one references any more held, the block's first, then those
    /// before it.
    pub fn release(&mut self, domain: u32, id: BlockId) -> Vec<T> {
        let mut freed = Vec::new();
        if self.get(domain, id).is_none() {
            return freed;
        }
        let mut next = Some(id);
        while let Some(id) = next.take() {
            let Some(e) = self.entries.get_mut(&id) else {
                break;
            };
            e.refs -= 1;
            if e.refs == 0 {
                let e = self.entries.remove(&id).expect("present");
                self.keys.remove(&e.key);
                next = e.key.parent;
                freed.push(e.value);
            }
        }
        freed
    }

    /// Blocks in the index.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether the index holds no block.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}
