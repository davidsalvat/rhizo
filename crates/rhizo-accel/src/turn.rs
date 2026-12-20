//! The messages of a session endpoint, `/run/rhizo/accel/<label>` (design
//! D4): what a cell writes there and what the kernel answers, one message
//! each, little endian.
//!
//! ```text
//! cell to kernel   max:u32 token:u32 ...     a turn: append the tokens,
//!                                            then generate up to `max`
//! kernel to cell   status:u32 token:u32 ...  0 and the tokens generated,
//!                                            or a Linux error number alone
//! ```
//!
//! The cell's bytes are checked like the broker's: decoding never panics.

use alloc::vec::Vec;

/// One turn of a cell on its session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Turn {
    /// Most tokens to generate after the appended ones.
    pub max: u32,
    /// Tokens appended to the session's context.
    pub tokens: Vec<u32>,
}

impl Turn {
    /// The turn in `bytes`, one whole message; `None` if it is not one.
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        if bytes.len() < 4 || !bytes.len().is_multiple_of(4) {
            return None;
        }
        let mut words = bytes
            .chunks_exact(4)
            .map(|w| u32::from_le_bytes([w[0], w[1], w[2], w[3]]));
        let max = words.next()?;
        Some(Self {
            max,
            tokens: words.collect(),
        })
    }

    /// The message of this turn.
    pub fn encode(&self) -> Vec<u8> {
        words(self.max, &self.tokens)
    }
}

/// The kernel's answer to a turn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Answer {
    /// The tokens generated.
    Tokens(Vec<u32>),
    /// The turn failed with this Linux error number (not 0).
    Failed(u32),
}

impl Answer {
    /// The message of this answer.
    pub fn encode(&self) -> Vec<u8> {
        match self {
            Answer::Tokens(tokens) => words(0, tokens),
            Answer::Failed(errno) => words(*errno, &[]),
        }
    }

    /// The answer in `bytes`, one whole message; `None` if it is not one.
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        let turn = Turn::decode(bytes)?;
        match turn.max {
            0 => Some(Answer::Tokens(turn.tokens)),
            e if turn.tokens.is_empty() => Some(Answer::Failed(e)),
            _ => None,
        }
    }
}

fn words(first: u32, rest: &[u32]) -> Vec<u8> {
    core::iter::once(first)
        .chain(rest.iter().copied())
        .flat_map(u32::to_le_bytes)
        .collect()
}
