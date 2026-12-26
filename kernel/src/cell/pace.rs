//! Cells run between two passes that move their bytes to the host and from
//! it (design D6 of `publish-ports`).

use super::*;
use rhizo_control::{Decoder, Item};
use rhizo_sched::{PASS_NS, Pace, Turn};

/// Longest gap between two bytes of a frame the host began.
const FRAME_GAP_NS: u64 = 1_000_000_000;
/// The same for cells' bytes: the VMM is at it, or the cells run meanwhile.
const BYTES_GAP_NS: u64 = 100_000;

/// The way from the host: gives its bytes, as they come, to a function until
/// that returns `false` or no more are there.
pub type Link<'a> = dyn FnMut(&mut dyn FnMut(u8) -> bool) + 'a;

/// Reads the frames the host sent into `items`. Those with cells' bytes are
/// read only if `moves`, as far as they come, and for half a pass at most, so
/// that the other way has its half; the first that waits holds all behind
/// it. Any other is read to its end. Returns the time cells' bytes took.
pub fn read_frames(
    decoder: &mut Decoder,
    items: &mut Vec<Item>,
    link: &mut Link,
    moves: bool,
) -> u64 {
    let (mut spent, mut from) = (0, now_ns());
    let mut last = from;
    loop {
        let inside = decoder.in_bytes();
        if inside && !(moves && spent + (last - from) < PASS_NS / 2) {
            return spent;
        }
        let (mut came, mut found) = (false, None);
        link(&mut |byte| {
            came = true;
            found = decoder.push(byte);
            found.is_none() && (inside || !decoder.in_bytes())
        });
        let now = now_ns();
        if let Some(item) = found {
            if item.is_bytes() {
                spent += now - from;
            }
            from = now;
            items.push(item);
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
/// to read now. Cells' bytes are only if `moves`.
pub fn frame_waits(
    decoder: &mut Decoder,
    items: &mut Vec<Item>,
    link: &mut Link,
    moves: bool,
) -> bool {
    let mut came = false;
    if !decoder.in_bytes() || moves {
        link(&mut |byte| {
            came = true;
            items.extend(decoder.push(byte));
            items.is_empty() && !decoder.in_bytes()
        });
    }
    match decoder.in_bytes() {
        true => moves && came || !items.is_empty(),
        false => !items.is_empty() || decoder.in_frame(),
    }
}

impl Host {
    /// [`run`](Self::run), telling `pace` and `turn` what the cells had of
    /// this CPU. `stop` is also told, after each slice, whether bytes may
    /// move again: the cells had their time since the last pass, or none is
    /// ready for this CPU; and is given `turn`.
    pub fn run_paced(
        &mut self,
        pace: &mut Pace,
        turn: &mut Turn,
        mut stop: impl FnMut(&mut Self, bool, &Turn) -> bool,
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
}
