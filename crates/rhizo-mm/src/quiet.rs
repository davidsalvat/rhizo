//! When an idle CPU reports free blocks (task 2.7 of `park-idle-cells`):
//! the periods of [`FrameAllocator::take_aged`] the idle loop keeps, as
//! plain data, the time passed in. A period starts when a CPU about to idle
//! finds a block freed since the last one, and ends [`QUIET_NS`] later. The
//! first idle look after its end reports, one report a look, until none is
//! left. The report is not punctual: a CPU that something else wakes within
//! [`SLACK_NS`] of the end looks then, and only the first CPU to ask in a
//! period answers for it with a timer of its own, for the end of the slack.
//!
//! [`FrameAllocator::take_aged`]: crate::frames::FrameAllocator::take_aged

/// The length of a period.
pub const QUIET_NS: u64 = 1_000_000_000;

/// How long after a period's end its report may wait for a CPU to wake for
/// something else.
pub const SLACK_NS: u64 = 4_000_000_000;

/// What an idle CPU does about the period ([`Quiet::look`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Look {
    /// Sleep until this (`None`: until woken).
    Wake(Option<u64>),
    /// Send one report of the period's blocks, then [`Quiet::reported`]
    /// when none is left.
    Report,
    /// No period: start one ([`Quiet::start`]) if a block was freed since
    /// the last.
    Start,
}

/// The idle loop's period, kept under one lock.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Quiet {
    /// When the period ends; `None`: no period.
    until: Option<u64>,
    /// Ended, its blocks being reported.
    due: bool,
    /// The CPU that answers for the period.
    armed: Option<usize>,
}

impl Default for Quiet {
    fn default() -> Self {
        Self::new()
    }
}

impl Quiet {
    /// No period.
    pub const fn new() -> Self {
        Self {
            until: None,
            due: false,
            armed: None,
        }
    }

    /// CPU `cpu` is about to idle until `wake` at `now`.
    pub fn look(&mut self, cpu: usize, wake: Option<u64>, now: u64) -> Look {
        match self.until {
            _ if self.due => Look::Report,
            Some(end) if now >= end => {
                (self.due, self.armed) = (true, None);
                Look::Report
            }
            Some(end) => Look::Wake(self.arm(cpu, wake, end)),
            None => Look::Start,
        }
    }

    /// A block was freed since the last period: one starts at `now`, and
    /// `cpu`, about to idle until `wake`, answers for it.
    pub fn start(&mut self, cpu: usize, wake: Option<u64>, now: u64) -> Option<u64> {
        let end = now.saturating_add(QUIET_NS);
        *self = Self {
            until: Some(end),
            due: false,
            armed: None,
        };
        self.arm(cpu, wake, end)
    }

    /// The period's blocks are all reported: no period until the next
    /// [`start`](Self::start). Nothing if none is due: another CPU that
    /// reported too ended it and may have started the next.
    pub fn reported(&mut self) {
        if self.due {
            *self = Self::new();
        }
    }

    /// When `cpu` wakes: its own `wake`, or, if it answers for the period
    /// (the first to ask), the end of the slack at the latest.
    fn arm(&mut self, cpu: usize, wake: Option<u64>, end: u64) -> Option<u64> {
        if *self.armed.get_or_insert(cpu) != cpu {
            return wake;
        }
        let late = end.saturating_add(SLACK_NS);
        Some(wake.map_or(late, |w| w.min(late)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const T: u64 = 1_000_000;
    const LATE: u64 = T + QUIET_NS + SLACK_NS;

    fn started(cpu: usize) -> Quiet {
        let mut q = Quiet::new();
        assert_eq!(q.look(cpu, None, T), Look::Start);
        assert_eq!(q.start(cpu, None, T), Some(LATE));
        q
    }

    #[test]
    fn a_cpu_keeps_a_wake_before_the_end_or_within_the_slack() {
        let mut q = started(0);
        let end = T + QUIET_NS;
        for (wake, at) in [
            (Some(T + 1), Some(T + 1)),
            (Some(end + 1), Some(end + 1)),
            (Some(LATE - 1), Some(LATE - 1)),
            (None, Some(LATE)),
            (Some(LATE + 1), Some(LATE)),
        ] {
            assert_eq!(q.look(0, wake, T), Look::Wake(at), "{wake:?}");
        }
    }

    #[test]
    fn only_the_first_cpu_to_ask_answers_for_a_period() {
        let mut q = started(0);
        assert_eq!(q.look(1, None, T), Look::Wake(None));
        assert_eq!(q.look(1, Some(LATE + 1), T), Look::Wake(Some(LATE + 1)));
        assert_eq!(q.look(0, None, T), Look::Wake(Some(LATE)), "re-armed");
        // A period started by one CPU, asked first by another.
        let mut q = Quiet::new();
        assert_eq!(q.start(2, Some(5), T), Some(5));
        assert_eq!(q.look(3, None, T), Look::Wake(None));
    }

    #[test]
    fn any_cpu_reports_once_the_period_ended_until_none_is_left() {
        let mut q = started(0);
        let end = T + QUIET_NS;
        assert_eq!(q.look(1, None, end), Look::Report, "not the armed one");
        assert_eq!(q.look(0, None, end + 1), Look::Report, "still due");
        assert_eq!(q.look(2, Some(1), end + 2), Look::Report);
        q.reported();
        assert_eq!(q.look(1, None, end + 3), Look::Start);
    }

    #[test]
    fn the_next_period_has_its_own_cpu() {
        let mut q = started(0);
        assert_eq!(q.look(0, None, T + QUIET_NS), Look::Report);
        q.reported();
        // Another CPU starts the next one: it answers for it, not the old.
        let next = T + 2 * QUIET_NS;
        assert_eq!(q.look(1, None, next), Look::Start);
        let late = next + QUIET_NS + SLACK_NS;
        assert_eq!(q.start(1, None, next), Some(late));
        assert_eq!(q.look(0, None, next), Look::Wake(None));
        assert_eq!(q.look(1, None, next), Look::Wake(Some(late)));
    }

    #[test]
    fn a_late_report_leaves_the_next_period() {
        // Two CPUs report the same period; the first finishes, finds a
        // block freed and starts the next before the second finishes.
        let mut q = started(0);
        let end = T + QUIET_NS;
        assert_eq!(q.look(0, None, end), Look::Report);
        assert_eq!(q.look(1, None, end), Look::Report);
        q.reported();
        assert_eq!(q.look(0, None, end + 1), Look::Start);
        let late = end + 1 + QUIET_NS + SLACK_NS;
        assert_eq!(q.start(0, None, end + 1), Some(late));
        q.reported();
        assert_eq!(q.look(0, None, end + 2), Look::Wake(Some(late)), "kept");
        assert_eq!(q.look(1, None, end + 2), Look::Wake(None), "its CPU kept");
    }

    #[test]
    fn a_later_start_takes_the_period_over() {
        // Two CPUs both found blocks freed: the later start wins, whole.
        let mut q = started(0);
        let late = T + 1 + QUIET_NS + SLACK_NS;
        assert_eq!(q.start(1, None, T + 1), Some(late));
        assert_eq!(q.look(0, None, T + 1), Look::Wake(None));
    }
}
