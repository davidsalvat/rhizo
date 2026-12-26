//! Cells run between two passes that move their bytes to the host and from
//! it (design D6 of `publish-ports`).

use super::*;
use rhizo_control::{Decoder, Item};
use rhizo_sched::{ASKS_NS, Pace, Turn};

/// Longest gap between two bytes of a frame the host began.
const FRAME_GAP_NS: u64 = 1_000_000_000;
/// The same for cells' bytes: the VMM is at it, or the cells run meanwhile.
const BYTES_GAP_NS: u64 = 100_000;

/// The way from the host: gives its bytes, as they come, to a function until
/// that returns `false` or no more are there.
pub type Link<'a> = dyn FnMut(&mut dyn FnMut(u8) -> bool) + 'a;

/// Reads the frames the host sent into `items`, up to the first that is a
/// request, which is read to its end: the caller looks at the time between
/// two. Those with cells' bytes are read as far as they come, and for `most`
/// ns; the first that waits holds all behind it. No other frame is begun
/// or gone on with unless requests may be answered (`asks`). Returns the
/// time cells' bytes took.
pub fn read_frames(
    decoder: &mut Decoder,
    items: &mut Vec<Item>,
    link: &mut Link,
    most: u64,
    asks: bool,
) -> u64 {
    let (mut spent, mut from) = (0, now_ns());
    let mut last = from;
    loop {
        let inside = decoder.in_bytes();
        if !inside && !asks {
            return spent;
        }
        if inside && spent + (last - from) >= most {
            // Given no time, it read the head alone and moved nothing.
            return if most == 0 {
                spent
            } else {
                spent + (last - from)
            };
        }
        let (mut came, mut found) = (false, None);
        link(&mut |byte| {
            came = true;
            found = decoder.push(byte);
            found.is_none() && (inside || !decoder.in_bytes())
        });
        let now = now_ns();
        if let Some(item) = found {
            let bytes = item.is_bytes();
            items.push(item);
            if !bytes {
                return spent;
            }
            spent += now - from;
            from = now;
        }
        if came {
            last = now;
        } else if inside {
            if now - last >= BYTES_GAP_NS {
                return spent + (now - from);
            }
            core::hint::spin_loop();
        } else if decoder.in_frame() && now - last < FRAME_GAP_NS {
            core::hint::spin_loop();
        } else {
            return spent;
        }
    }
}

/// Looks for frames from the host while cells run: whether there is something
/// to read now. Cells' bytes are only if `moves`, and nothing else is unless
/// requests may be answered (`asks`).
pub fn frame_waits(
    decoder: &mut Decoder,
    items: &mut Vec<Item>,
    link: &mut Link,
    moves: bool,
    asks: bool,
) -> bool {
    let mut came = false;
    let reads = if decoder.in_bytes() { moves } else { asks };
    if reads {
        link(&mut |byte| {
            came = true;
            items.extend(decoder.push(byte));
            items.is_empty() && !decoder.in_bytes()
        });
    }
    match decoder.in_bytes() {
        true => moves && came || !items.is_empty(),
        false => !items.is_empty() || asks && decoder.in_frame(),
    }
}

impl Host {
    /// Moving bytes for live cell `id` took this CPU `ns`: its CPU time, as
    /// a slice's is, against its limit from its next slice on. Between runs.
    /// Only a cell with a limit is looked for among those ready.
    pub fn charge_moved(&mut self, id: u32, ns: u64) {
        if self.own_quota(id).1 != u64::MAX {
            // Past its limit, its next slice ends it.
            let _ = self.with_live(id, |live| live.cell.charge_cpu(ns));
        }
        let cpu = crate::arch::cpu::index();
        self.locked(|s| {
            if s.sched.takes_slices() {
                s.sched.charge(cpu, id, ns, now_ns());
            }
        });
    }

    /// [`run`](Self::run), telling `pace` and `turn` what the cells had of
    /// this CPU. `stop` is also told, after each slice, whether bytes may
    /// move again: the cells had their time since the last pass, or none is
    /// ready for this CPU; and is given `turn`, for what it does itself
    /// ([`part_meanwhile`](Self::part_meanwhile)).
    pub fn run_paced(
        &mut self,
        pace: &mut Pace,
        turn: &mut Turn,
        mut stop: impl FnMut(&mut Self, bool, &mut Turn) -> bool,
    ) {
        let mut since = now_ns();
        self.run(|h| {
            let ran = now_ns() - since;
            pace.ran(ran);
            turn.ran(ran);
            let stops = stop(h, pace.is_due() || !h.wants_cpu(), turn);
            since = now_ns();
            stops
        });
    }

    /// Whether a transfer moves between two runs: no cell is ready, or there
    /// is no other CPU to run it, and it has its time. Else it moves in a run
    /// ([`part_meanwhile`](Self::part_meanwhile)), as between two no CPU runs
    /// a cell.
    #[cfg(feature = "control")]
    pub fn moves_alone(&self, turn: &Turn) -> bool {
        !self.any_ready() || crate::smp::count() == 1 && turn.is_due()
    }

    /// From the stop condition of a run: moves `stream` for [`ASKS_NS`] while
    /// the other CPUs run cells, this one's too if one of them idles. If a
    /// cell still wants this CPU, only for what is left of the requests'
    /// time. Else the cells ran meanwhile, which counts for `turn`. Returns
    /// the end of `stream`, if it came.
    pub fn part_meanwhile(
        &mut self,
        stream: &mut Stream,
        turn: &mut Turn,
    ) -> Option<Result<(), Transfer>> {
        if !self.others {
            return None;
        }
        let woken = self.working(|s| left_by_host(s));
        wake_cpus(woken);
        // A CPU woken for a cell takes it once it is there: this one, back at
        // its cells before that, would take it again each time.
        let own = woken == 0 && self.wants_cpu();
        let ns = if own { turn.left_ns() } else { ASKS_NS };
        if ns == 0 {
            return None;
        }
        let from = now_ns();
        let end = self.part(stream, from + ns);
        let took = now_ns() - from;
        if own || self.wants_cpu() {
            turn.moved(took);
        } else {
            turn.ran(took);
        }
        end
    }
}
