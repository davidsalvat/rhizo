//! `usage`: what each cell uses (change `show-cell-usage`, design D3).

use super::*;
use crate::cell::{Asked, Usages};

impl Server {
    /// The part of the table from host cell `from` on, or of `cell` alone
    /// unless it is 0; of the subtree of kernel cell `top` only, if given.
    /// Neither templates, but images, nor cells that ended have a row.
    pub(super) fn usage(&mut self, from: u32, cell: u32, top: Option<u32>) -> Outcome {
        let mut part = Usages::new(&mut self.host, from).map_err(no_memory)?;
        let (first, last) = match cell {
            0 => (from, u32::MAX),
            _ if matches!(self.entry(cell)?.place, Place::Ended(_)) => {
                return refuse(Error::NotRunning);
            }
            _ => (cell.max(from), cell),
        };
        for i in self.cells.partition_point(|e| e.id < first)..self.cells.len() {
            let e = &self.cells[i];
            if e.id > last {
                break;
            }
            let (id, shown) = (e.id, top.is_none_or(|top| self.holds(top, e)));
            let asked = self.asked(e).filter(|_| shown);
            if !part.read(&mut self.host, id, asked).map_err(no_memory)? {
                break;
            }
        }
        Ok(part.body(self.next, self.left_out(top)))
    }

    /// What of row `e` is read into the table, if it runs, is suspended or is
    /// an image.
    fn asked(&self, e: &Entry) -> Option<Asked> {
        let suspended = match &e.place {
            Place::Live(_) => None,
            Place::Suspended(snapshot) => Some(snapshot.held_bytes()),
            Place::Template(_) => Some(e.digest?.1),
            Place::Ended(_) => return None,
        };
        let placed = |p: &Pending| p.placement.as_ref().map(|p| p.limits.memory);
        let node = self.host.tree().get(e.cell);
        let limit = match e.pending.as_ref().and_then(placed) {
            None => node.map(|n| n.limits().memory),
            limit => limit,
        };
        Some(Asked {
            cell: e.cell,
            memory_limit: limit.unwrap_or(u64::MAX),
            suspended,
            before: e.counted,
        })
    }
}
