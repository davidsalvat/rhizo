//! Signals from the host (protocol version 10, design D9 of
//! `add-signals`): `rhizo kill --signal`, to a cell or every cell of its
//! subtree. Each goes in as a notice between cells would, within the same
//! bounds; a suspended cell holds it for its resume, except `SIGKILL`,
//! which ends it at once as `rhizo kill` does.

use super::{Body, Error, Outcome, Place, Server, State, tree::tree_error};
use crate::audit::{self, Kind};
use crate::cell::Posted;
use alloc::collections::BTreeSet;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use rhizo_cell::signals::{NSIG, SIGKILL};

impl Server {
    /// Sends signal `sig` to host cell `target`, or with `tree` to every
    /// running or suspended cell of its subtree, in one pass over the
    /// table. A cell that ends before its turn (a suspended parent's
    /// `SIGKILL` reaching it) is skipped, and the others still get theirs.
    /// Replies which cells it was posted to and which hold it until they
    /// are resumed; one it reaches in neither way (a real-time signal to a
    /// suspended cell, as for a cell's own) is in neither list. A cell
    /// loaded and never resumed has no kernel number to hold a signal
    /// under: it takes `SIGKILL` alone, and anything else is refused.
    pub(super) fn signal(&mut self, target: u32, sig: u8, tree: bool) -> Outcome {
        if sig == 0 || sig > NSIG {
            return Err((Error::Invalid, format!("no signal {sig}")));
        }
        let at: Vec<usize> = match tree {
            true => {
                let cell = self.node_of(target)?;
                let sub = self.host.tree().subtree(cell).map_err(tree_error)?;
                let sub: BTreeSet<u32> = sub.into_iter().collect();
                (0..self.cells.len())
                    .filter(|&i| sub.contains(&self.cells[i].cell) && runs(&self.cells[i].place))
                    .collect()
            }
            false => {
                let i = self.index(target)?;
                let e = &self.cells[i];
                let why = match &e.place {
                    Place::Suspended(_) if e.cell == 0 && sig != SIGKILL => {
                        "it was loaded and never resumed, so it holds no signal but SIGKILL: \
                         resume it first"
                    }
                    place if runs(place) => "",
                    _ => "it neither runs nor is suspended",
                };
                if !why.is_empty() {
                    return Err((Error::NotRunning, String::from(why)));
                }
                alloc::vec![i]
            }
        };
        let (mut sent, mut pending, mut dropped) = (Vec::new(), Vec::new(), 0u32);
        for i in at {
            let entry = &mut self.cells[i];
            let (id, cell) = (entry.id, entry.cell);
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
            match posted {
                Posted::Live => sent.push(id),
                Posted::Held => pending.push(id),
                Posted::Dropped | Posted::Gone => dropped += 1,
            }
        }
        // One record per request, whatever the subtree's size: a tree of
        // many cells must not push other records out of the ring.
        let detail = match tree {
            true => format!(
                "signal {sig} from the host to the subtree of cell {target}: {} sent, {} held \
                 until their resume, {dropped} dropped",
                sent.len(),
                pending.len(),
            ),
            false => {
                let to = match (sent.is_empty(), pending.is_empty()) {
                    (false, _) => "sent",
                    (_, false) => "held until its resume",
                    _ => "dropped",
                };
                format!("signal {sig} from the host to cell {target}: {to}")
            }
        };
        let cell = self.kernel_of(target);
        audit::record(Kind::Signaled, cell, 0, detail.as_bytes());
        self.reap();
        Ok(Body::Signaled { sent, pending })
    }
}

/// Whether a cell in `place` can take a signal: it runs, or is suspended.
fn runs(place: &Place) -> bool {
    matches!(place, Place::Live(_) | Place::Suspended(_))
}
