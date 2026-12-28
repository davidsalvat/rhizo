//! `bench-cell`: what a save holds its CPU for at a time (task 3.1b of
//! `speed-up-snapshot-transfers`).

use super::*;

/// How long the CPU is held while the CPython agent is saved, in
/// nanoseconds.
pub(super) struct Holds {
    /// The longest step but the next one.
    pub step: u64,
    /// Giving the cell a snapshot of its own, for a resume meanwhile.
    pub beside: u64,
    /// One whole pass over the file for its checksum, which is taken twice.
    pub sum: u64,
    /// The snapshot's pages and its file's bytes.
    pub pages: usize,
    pub bytes: usize,
}

/// The CPython agent of [`cpython`] suspended once warm and saved a step at a
/// time, a snapshot of its own made for it between the two passes. Medians over 7 rounds; `None` when
/// CPython was not built.
pub(super) fn saves() -> Option<Holds> {
    const ROUNDS: usize = 7;
    const ARGV: [&[u8]; 2] = [b"/usr/bin/python3", b"/app/agent_demo.py"];
    let files = cpython_files()?;
    let mut host = Host::new();
    let id = host
        .spawn_with_files(test_image("cpython"), &ARGV, files, true, false)
        .expect("spawn");
    host.run_to_pause(id, b"warm", Pause::Waits)
        .unwrap_or_else(|why| panic!("{why}"));
    let mut snapshot = Some(host.suspend(id).expect("suspend"));
    let (mut pages, mut bytes) = (0, 0);
    let mut rounds = [(); ROUNDS].map(|()| {
        let mut step = Longest(0);
        let theirs = snapshot.as_mut().expect("there");
        let mut saved = step.of(|| Saved::of_cell(theirs, |s| s.outgoing()).expect("fits"));
        (pages, bytes) = (theirs.pages(), saved.len());
        let t0 = Counter.cycles();
        while step.of(|| saved.sum(Some(theirs), 0)).is_none() {}
        let sum = ns(t0);
        let whole = snapshot.take().expect("there");
        let t0 = Counter.cycles();
        let own = host.beside(&mut saved, whole).expect("both fit");
        let beside = ns(t0);
        // As if that resume was refused: the next round has the files again.
        let whole = snapshot.insert(host.take_lent().expect("lent"));
        saved.undo(own, whole);
        while saved.sent() < saved.len() {
            step.of(|| {
                saved
                    .send(Some(whole), &mut |b| b.len())
                    .expect("unchanged")
            });
        }
        [step.0, beside, sum]
    });
    let mut whole = snapshot.expect("there");
    let mut saved = Saved::of_cell(&mut whole, |s| s.outgoing()).expect("fits");
    host.drop_snapshot(&whole);
    saved.keep(whole);
    let (mut freed, mut below) = (Longest(0), saved.pages());
    while !freed.of(|| saved.free(&mut below, 0)) {}
    let mut median = |k: usize| {
        rounds.sort_unstable_by_key(|r| r[k]);
        rounds[ROUNDS / 2][k]
    };
    Some(Holds {
        step: median(0).max(freed.0),
        beside: median(1),
        sum: median(2),
        pages,
        bytes,
    })
}

/// The longest of some steps, in nanoseconds.
struct Longest(u64);

impl Longest {
    fn of<T>(&mut self, step: impl FnOnce() -> T) -> T {
        let t0 = Counter.cycles();
        let made = step();
        self.0 = self.0.max(ns(t0));
        made
    }
}

fn ns(t0: u64) -> u64 {
    timer::cycles_to_ns(Counter.cycles() - t0).unwrap_or(0)
}
