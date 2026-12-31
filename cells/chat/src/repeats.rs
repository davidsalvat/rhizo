//! Calls that get the model no nearer (design D3 of `guide-chat-agents`): the
//! same call with the same result again, and errors that stay the same.

use crate::json::{self, Json};
use std::hash::{DefaultHasher, Hasher};

/// What the model reads after the result of a call it made before.
const AGAIN: &[u8] =
    b"\n[the same call gave the same result before: another way will tell you more]";
/// What it reads in place of a third result.
pub const REFUSED: &[u8] = b"error: not run: this call gave the same result twice, and nothing has changed since. Look for another way, or answer with what you have.";
/// After the third error in a row that says the same.
const SAME_ERROR: &[u8] =
    b"\n[three calls in a row failed in the same way: look for the cause, or for another way]";

/// The calls of one message of the user.
#[derive(Debug, Default)]
pub struct Repeats {
    /// Each call and its last result, as digests, and how often it gave that
    /// with nothing new in between.
    calls: Vec<(u64, u64, u32)>,
    /// What the last calls failed with, and how many did.
    failed: (u64, u32),
    /// A call failed or repeated since that was asked, and a repetition was
    /// told or refused.
    stuck: (bool, bool),
}

/// What tells one call from another: its tool and its arguments, in any order.
pub fn digest(name: &[u8], args: &[(Vec<u8>, Json)]) -> u64 {
    let mut args: Vec<_> = args.iter().collect();
    args.sort_by_key(|(name, _)| name);
    let mut text = Vec::new();
    json::write_text(&mut text, name);
    for (name, value) in args {
        json::write_text(&mut text, name);
        value.write(&mut text);
    }
    of(&text)
}

fn of(bytes: &[u8]) -> u64 {
    let mut hash = DefaultHasher::new();
    hash.write(bytes);
    hash.finish()
}

impl Repeats {
    /// Whether `call` is not worth running once more.
    pub fn refuses(&mut self, call: u64) -> bool {
        let refused = self.calls.iter().any(|c| c.0 == call && c.2 > 1);
        if refused {
            self.stuck = (true, true);
        }
        refused
    }

    /// Whether a call failed or repeated since this was last asked, and
    /// whether that is reason enough to look at the way at once.
    pub fn stuck(&mut self) -> (bool, bool) {
        std::mem::take(&mut self.stuck)
    }

    /// `call` gave `result`, which is told what it repeats.
    pub fn note(&mut self, call: u64, result: &mut Vec<u8>) {
        let gave = of(result);
        let error = error(result).map(of);
        self.stuck.0 |= error.is_some();
        match self.calls.iter_mut().find(|c| c.0 == call) {
            Some((_, before, times)) if *before == gave => {
                *times += 1;
                self.stuck.0 = true;
                result.extend(AGAIN);
            }
            known => {
                match known {
                    Some((_, before, _)) => *before = gave,
                    None => self.calls.push((call, gave, 1)),
                }
                // Something new: what was known may be another thing now.
                for (_, _, times) in &mut self.calls {
                    *times = 1;
                }
            }
        }
        self.failed = match error {
            Some(error) if self.failed == (error, 2) => {
                result.extend(SAME_ERROR);
                self.stuck.1 = true;
                (error, 0)
            }
            Some(error) if self.failed.0 == error => (error, self.failed.1 + 1),
            Some(error) => (error, 1),
            None => (0, 0),
        };
    }
}

/// What a failed call says is wrong: the first line of an error, the last of
/// what Python prints of one.
fn error(result: &[u8]) -> Option<&[u8]> {
    let mut lines = result.split(|b| *b == b'\n').filter(|l| !l.is_empty());
    let first = lines.next()?;
    match first {
        _ if first.starts_with(b"error: ") => Some(first),
        _ if first.starts_with(b"Traceback (") => lines.next_back(),
        _ => None,
    }
}
