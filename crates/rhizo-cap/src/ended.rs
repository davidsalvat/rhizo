//! Which rows of ended cells the kernel's table forgets (design D6 of
//! `bound-waiting-loads`): past the bounds, the domain with the most loses
//! the one that ended first, so no domain makes a quieter one's last output
//! and status disappear.

use crate::{Error, reserve};
use alloc::vec::Vec;

/// The rows of one domain not forgotten yet.
struct Rows {
    /// Those left are `order[next..end]`, in the order they ended.
    next: usize,
    end: usize,
    bytes: usize,
}

/// The indices of the `rows` to forget so that at most `max` rows stay, and
/// bytes of output. Each is the domain and the bytes of output of an ended
/// cell, in the order they ended.
pub fn forgotten(rows: &[(u32, usize)], max: (usize, usize)) -> Result<Vec<usize>, Error> {
    let mut gone = Vec::new();
    let mut bytes: usize = rows.iter().map(|r| r.1).sum();
    let mut over = rows.len().saturating_sub(max.0);
    if over == 0 && bytes <= max.1 {
        return Ok(gone);
    }
    reserve(&mut gone, rows.len())?;
    // By domain, each one's in the order they ended.
    let mut order = Vec::new();
    reserve(&mut order, rows.len())?;
    order.extend(0..rows.len());
    order.sort_unstable_by_key(|&i| (rows[i].0, i));
    let same = |a: &usize, b: &usize| rows[*a].0 == rows[*b].0;
    let mut domains = Vec::new();
    reserve(&mut domains, order.chunk_by(same).count())?;
    let mut next = 0;
    for of in order.chunk_by(same) {
        domains.push(Rows {
            next,
            end: next + of.len(),
            bytes: of.iter().map(|&i| rows[i].1).sum(),
        });
        next += of.len();
    }
    // The domain with the most of what `held` counts, a tie to the row that
    // ended first, and how much more it has than the next one.
    let most = |domains: &[Rows], held: fn(&Rows) -> usize| {
        let key = |d: &Rows| (held(d), core::cmp::Reverse(order.get(d.next).copied()));
        let at = (0..domains.len())
            .filter(|&k| domains[k].next < domains[k].end)
            .max_by_key(|&k| key(&domains[k]))?;
        let others = domains.iter().enumerate().filter(|(k, _)| *k != at);
        let second = others.map(|(_, d)| held(d)).max().unwrap_or(0);
        Some((at, held(&domains[at]) - second))
    };
    while over > 0 {
        let Some((at, ahead)) = most(&domains, |d| d.end - d.next) else {
            break;
        };
        let d = &mut domains[at];
        // All at once down to the next domain's: a subtree may end whole.
        for _ in 0..ahead.clamp(1, over) {
            let row = order[d.next];
            (d.next, d.bytes) = (d.next + 1, d.bytes - rows[row].1);
            (over, bytes) = (over - 1, bytes - rows[row].1);
            gone.push(row);
        }
    }
    while bytes > max.1 {
        let Some((at, _)) = most(&domains, |d| d.bytes) else {
            break;
        };
        let d = &mut domains[at];
        let row = order[d.next];
        (d.next, d.bytes) = (d.next + 1, d.bytes - rows[row].1);
        bytes -= rows[row].1;
        // One without output stays: forgetting it would make no room.
        if rows[row].1 > 0 {
            gone.push(row);
        }
    }
    Ok(gone)
}
