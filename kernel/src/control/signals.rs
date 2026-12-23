//! Signals from the host (protocol version 10, design D9 of
//! `add-signals`): `rhizo kill --signal`, to a cell or every cell of its
//! subtree. Each goes in as a notice between cells would, within the same
//! bounds; a suspended cell holds it for its resume, except `SIGKILL`,
//! which ends it at once as `rhizo kill` does.

use super::{Body, Error, Outcome, Place, Server, State, tree::tree_error};
use crate::audit::{self, Kind};
use crate::cell::Posted;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use rhizo_cell::signals::{NSIG, SIGKILL};

impl Server {
    /// Sends signal `sig` to host cell `target`, or with `tree` to every
    /// running or suspended cell of its subtree, parents first. A cell
    /// that ends before its turn (a suspended parent's `SIGKILL` reaching
    /// it) is skipped, and the others still get theirs. Replies which
    /// cells it was posted to and which hold it until they are resumed;
    /// one it reaches in neither way (a real-time signal to a suspended
    /// cell, as for a cell's own) is in neither list.
    pub(super) fn signal(&mut self, target: u32, sig: u8, tree: bool) -> Outcome {
        if sig == 0 || sig > NSIG {
            return Err((Error::Invalid, format!("no signal {sig}")));
        }
        let ids = match tree {
            true => {
                let cell = self.node_of(target)?;
                let sub = self.host.tree().subtree(cell).map_err(tree_error)?;
                sub.iter()
                    .filter_map(|&c| self.cells.iter().find(|e| e.cell == c && runs(&e.place)))
                    .map(|e| e.id)
                    .collect()
            }
            false if runs(&self.entry(target)?.place) => alloc::vec![target],
            false => {
                let why = String::from("it neither runs nor is suspended");
                return Err((Error::NotRunning, why));
            }
        };
        let (mut sent, mut pending) = (Vec::new(), Vec::new());
        for id in ids {
            let Ok(entry) = self.entry(id) else {
                continue;
            };
            let cell = entry.cell;
            let posted = match &entry.place {
                Place::Suspended(_) if sig == SIGKILL => {
                    let place = core::mem::replace(&mut entry.place, Place::Ended(State::Killed));
                    entry.signal = Some(SIGKILL);
                    if let Place::Suspended(snapshot) = place {
                        self.end_suspended(id, &snapshot);
                    }
                    Posted::Live
                }
                Place::Live(c) => {
                    let c = *c;
                    self.host.signal(c, sig)
                }
                Place::Suspended(_) => self.host.signal(cell, sig),
                // Ended before its turn.
                _ => continue,
            };
            let to = match posted {
                Posted::Live => {
                    sent.push(id);
                    "sent"
                }
                Posted::Held => {
                    pending.push(id);
                    "held until its resume"
                }
                Posted::Dropped | Posted::Gone => "dropped",
            };
            let detail = format!("signal {sig} from the host to cell {id}: {to}");
            audit::record(Kind::Signaled, cell, 0, detail.as_bytes());
        }
        self.reap();
        Ok(Body::Signaled { sent, pending })
    }
}

/// Whether a cell in `place` can take a signal: it runs, or is suspended.
fn runs(place: &Place) -> bool {
    matches!(place, Place::Live(_) | Place::Suspended(_))
}
