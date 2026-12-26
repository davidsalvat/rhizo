//! Cells run between two passes that move their bytes to the host (design
//! D6 of `publish-ports`).

use super::*;
use rhizo_sched::Pace;

impl Host {
    /// [`run`](Self::run), telling `pace` what the cells had of this CPU.
    /// `stop` is also told, after each slice, whether bytes may move again:
    /// the cells had their time since the last pass, or none is ready for
    /// this CPU.
    pub fn run_paced(&mut self, pace: &mut Pace, mut stop: impl FnMut(&mut Self, bool) -> bool) {
        let mut since = now_ns();
        self.run(|h| {
            pace.ran(now_ns() - since);
            let stops = stop(
                h,
                option_env!("P_PACE").is_none() || pace.is_due() || !h.wants_cpu(),
            );
            since = now_ns();
            stops
        });
    }
}
