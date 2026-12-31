//! Accelerators as the kernel sees them (change `add-accelerators`, design
//! D3 to D5): the frames it exchanges with the accelerator broker outside
//! the VM, the sessions a cell holds on a handle, their rights and budgets,
//! the fingerprint that names a model, KV state outside the engine
//! (design D7), the routing of sessions on hosted models (design D8), and
//! the proof both ends of the link give (`greet`). Plain data, host-tested:
//! no device code lives in the kernel (design D2).
//!
//! The handle itself (which cell holds an accelerator, with which rights,
//! models and budget) is a grant of `rhizo-cap`. This crate takes what that
//! grant allows as a [`Rights`] and a [`Budget`] and keeps the sessions
//! opened under it within them.

#![cfg_attr(not(test), no_std)]

extern crate alloc;

pub mod cost;
pub mod frame;
pub mod greet;
pub mod kv;
pub mod routing;
pub mod session;
pub mod turn;

/// What a session may do (design D5): a subset of its handle's rights, and
/// never more than the session it was forked from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Rights(u8);

impl Rights {
    pub const NONE: Self = Self(0);
    /// Model sessions on the models the handle lists.
    pub const INFER: Self = Self(1);
    /// Compute sessions (phase E).
    pub const COMPUTE: Self = Self(1 << 1);
    /// The use of the handle's subtree.
    pub const STATS: Self = Self(1 << 2);
    /// Every right there is.
    pub const ALL: Self = Self(0b111);

    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }
    /// The rights both hold: how rights are reduced, never grown.
    pub const fn intersection(self, other: Self) -> Self {
        Self(self.0 & other.0)
    }
    /// Whether every right of `other` is here.
    pub const fn contains(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }
    pub const fn bits(self) -> u8 {
        self.0
    }
    /// Rights from bits, `None` for bits no right has.
    pub const fn from_bits(bits: u8) -> Option<Self> {
        match bits & !Self::ALL.0 {
            0 => Some(Self(bits)),
            _ => None,
        }
    }
}

/// The accelerator budgets of design D5: device memory and KV bytes in
/// host memory in bytes, device time in milliseconds per second, open
/// sessions. Reserved, not measured: a session's is carved from what its
/// handle has left and returned when it closes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Budget {
    pub mem: u64,
    pub kv_host: u64,
    pub time: u32,
    pub sessions: u32,
}

impl Budget {
    pub const ZERO: Self = Self {
        mem: 0,
        kv_host: 0,
        time: 0,
        sessions: 0,
    };

    /// `self + b`, `None` past the fields' range.
    pub fn plus(self, b: Self) -> Option<Self> {
        Some(Self {
            mem: self.mem.checked_add(b.mem)?,
            kv_host: self.kv_host.checked_add(b.kv_host)?,
            time: self.time.checked_add(b.time)?,
            sessions: self.sessions.checked_add(b.sessions)?,
        })
    }

    /// `self - b`, `None` if a field would go below zero.
    pub fn minus(self, b: Self) -> Option<Self> {
        Some(Self {
            mem: self.mem.checked_sub(b.mem)?,
            kv_host: self.kv_host.checked_sub(b.kv_host)?,
            time: self.time.checked_sub(b.time)?,
            sessions: self.sessions.checked_sub(b.sessions)?,
        })
    }

    /// Whether every field is at most `room`'s.
    pub fn fits(self, room: Self) -> bool {
        room.minus(self).is_some()
    }
}

/// A model's name across brokers (design D3): SHA-256 of [`preimage`].
/// Two brokers whose models have the same fingerprint may exchange KV
/// blocks; any other difference re-prefills.
pub type Fingerprint = [u8; 32];

/// Element type of a model's KV cache.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Dtype {
    F32 = 1,
    F16 = 2,
    Bf16 = 3,
    Q8_0 = 4,
}

/// How a model lays out its KV cache (design D3): what, besides the
/// weights and the tokenizer, must match for KV blocks to move.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Layout {
    pub layers: u16,
    pub kv_heads: u16,
    pub head_dim: u16,
    pub dtype: Dtype,
    /// The rotary embedding's base, as the bits of an `f32`.
    pub rope_theta: u32,
}

/// The bytes a broker hashes with SHA-256 into a model's [`Fingerprint`]:
/// a domain tag, the digest of the weights file set, the digest of the
/// tokenizer, then the [`Layout`], little endian. Every broker hashes the
/// same bytes for the same model, whatever its engine.
pub fn preimage(weights: &[u8; 32], tokenizer: &[u8; 32], layout: &Layout) -> [u8; 91] {
    let mut out = [0; 91];
    out[..16].copy_from_slice(b"rhizo-model/v1\0\0");
    out[16..48].copy_from_slice(weights);
    out[48..80].copy_from_slice(tokenizer);
    out[80..82].copy_from_slice(&layout.layers.to_le_bytes());
    out[82..84].copy_from_slice(&layout.kv_heads.to_le_bytes());
    out[84..86].copy_from_slice(&layout.head_dim.to_le_bytes());
    out[86] = layout.dtype as u8;
    out[87..91].copy_from_slice(&layout.rope_theta.to_le_bytes());
    out
}

#[cfg(test)]
mod tests;
