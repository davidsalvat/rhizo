//! Cells run between two passes that move their bytes to the host and from
//! it (design D6 of `publish-ports`).

use super::*;
use rhizo_control::{Decoder, Item};
use rhizo_sched::{PASS_NS, Pace};

/// Longest gap between two bytes of a frame the host began.
const FRAME_GAP_NS: u64 = 1_000_000_000;

/// The way from the host: gives its bytes, as they come, to a function until
/// that returns `false` or no more are there.
pub type Link<'a> = dyn FnMut(&mut dyn FnMut(u8) -> bool) + 'a;

/// Reads the frames the host sent, whole, into `items`. Those with cells'
/// bytes are read only if `moves`, and for half a pass at most, so that the
/// other way has its half; the first that waits holds all behind it. Returns
/// the time they took.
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
        if inside && !(moves && spent < PASS_NS / 2) {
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
        } else if decoder.in_frame() && now - last < FRAME_GAP_NS {
            core::hint::spin_loop();
        } else {
            return spent;
        }
    }
}

/// Looks for a frame from the host while cells run: whether it is to be read
/// now. One with cells' bytes is only if `moves`.
pub fn frame_waits(
    decoder: &mut Decoder,
    items: &mut Vec<Item>,
    link: &mut Link,
    moves: bool,
) -> bool {
    if items.is_empty() && !decoder.in_bytes() {
        link(&mut |byte| {
            items.extend(decoder.push(byte));
            items.is_empty() && !decoder.in_bytes()
        });
    }
    !items.is_empty() || decoder.in_frame() && (moves || !decoder.in_bytes())
}

impl Host {
    /// [`run`](Self::run), telling `pace` what the cells had of this CPU.
    /// `stop` is also told, after each slice, whether bytes may move again:
    /// the cells had their time since the last pass, or none is ready for
    /// this CPU.
    pub fn run_paced(&mut self, pace: &mut Pace, mut stop: impl FnMut(&mut Self, bool) -> bool) {
        let mut since = now_ns();
        self.run(|h| {
            pace.ran(now_ns() - since);
            let stops = stop(h, pace.is_due() || !h.wants_cpu());
            since = now_ns();
            stops
        });
    }
}
