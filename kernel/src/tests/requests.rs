//! Requests of the host beside cells that want the CPUs (change
//! `requests-leave-the-cpu`, design D2 and D3).

use super::*;
use crate::cell::{Load, Stream, now_ns, read_frames};
use rhizo_cap::{HOST, Spec};
use rhizo_cell::quota::Quota;
use rhizo_control::{Decoder, Item, Request};
use rhizo_sched::{ASKS_NS, Pace, SLICE_NS, Turn};

/// This area's tests, in execution order.
pub(super) const ALL: &[TestCase] = &[
    ktest_case!(a_slice_runs_after_each_turn_of_requests),
    ktest_case!(short_requests_add_up),
    ktest_case!(a_cell_with_a_cpu_of_its_own_has_its_slice),
    ktest_case!(a_cell_whose_sleep_ends_among_requests_runs),
    ktest_case!(requests_go_on_while_nothing_is_ready),
    ktest_case!(requests_are_read_one_by_one),
    ktest_case!(a_transfer_moves_beside_a_cell_on_another_cpu),
    ktest_case!(a_transfer_leaves_cells_their_slices),
];

/// A request takes this long here.
const REQUEST_NS: u64 = 100_000;

/// What the control kernel does between two looks at the cells while there is
/// always one more request: answers them while it may, `most` at most.
/// Returns how many.
fn answer(host: &Host, turn: &mut Turn, most: usize) -> usize {
    for n in 0..most {
        if !host.may_ask(turn) {
            return n;
        }
        let from = now_ns();
        while now_ns() - from < REQUEST_NS {
            core::hint::spin_loop();
        }
        turn.moved(now_ns() - from);
    }
    most
}

/// Runs the cells until requests may be answered again, or `done`.
fn run(host: &mut Host, turn: &mut Turn, mut done: impl FnMut(&mut Host) -> bool) {
    host.look_every(Some(50_000));
    host.run_paced(&mut Pace::new(), turn, |h, _, turn| {
        h.may_ask(turn) || done(h)
    });
}

/// Cells that compute, one more than there are CPUs, and their CPU time
/// counted.
fn spinners(host: &mut Host) -> Vec<u32> {
    let quota = Quota {
        cpu_ns: u64::MAX - 1,
        ..Quota::NONE
    };
    (0..=crate::smp::count())
        .map(|_| {
            let id = spawn(host, "spin", &[]);
            assert!(host.set_quota(id, quota));
            id
        })
        .collect()
}

/// Spec `control-plane`, "Requests that never stop": with a request always
/// waiting, [`ASKS_NS`] of them are answered, then cells run a slice, over
/// and over, and every cell advances.
fn a_slice_runs_after_each_turn_of_requests() {
    let mut host = Host::new();
    let cells = spinners(&mut host);
    let mut turn = Turn::new();
    let rounds = 10 * cells.len() as u64;
    let mut slept = 0;
    for _ in 0..rounds {
        let n = answer(&host, &mut turn, 1000);
        assert!(n as u64 <= ASKS_NS / REQUEST_NS, "{n} requests in a turn");
        let from = now_ns();
        run(&mut host, &mut turn, |_| false);
        slept += now_ns() - from;
    }
    assert!(slept >= rounds * SLICE_NS, "{slept} ns for {rounds} slices");
    let used = |host: &mut Host, id| host.cpu_ns(id).expect("live");
    let had: Vec<u64> = cells.iter().map(|&id| used(&mut host, id)).collect();
    assert!(had.iter().all(|&ns| ns > 0), "all advance: {had:?}");
    // The quota misses a fixed part of every look.
    let all: u64 = had.iter().sum();
    assert!(all >= rounds * SLICE_NS / 2, "{all} ns in {rounds} slices");
    assert!(cells.iter().all(|&id| host.kill(id)));
}

/// Spec `control-plane`, "Requests with short pauses": requests of half of
/// [`ASKS_NS`], then a look at the cells, add up to a slice.
fn short_requests_add_up() {
    let mut host = Host::new();
    let cells = spinners(&mut host);
    let mut turn = Turn::new();
    for _ in 0..5 {
        answer(&host, &mut turn, (ASKS_NS / REQUEST_NS / 2) as usize);
        // A pause until the next look.
        let before = turn.clone();
        let (mut looks, mut pause) = (0, Vec::new());
        host.look_every(Some(50_000));
        let from = now_ns();
        host.run_paced(&mut Pace::new(), &mut turn, |_, _, _| {
            looks += 1;
            pause.push(now_ns() - from);
            looks == 2
        });
        let paused = turn.clone();
        let asked = answer(&host, &mut turn, 1000);
        // As `run` does, and what it saw: if the run is short, whether the
        // cells were owed less or none was ready tells whose fault it is.
        let owed = turn.clone();
        let mut looks = Vec::new();
        host.look_every(Some(50_000));
        let from = now_ns();
        host.run_paced(&mut Pace::new(), &mut turn, |h, _, turn| {
            let (ready, due) = (h.any_ready(), turn.is_due());
            looks.push((now_ns() - from, ready, due));
            due || !ready
        });
        let ran = now_ns() - from;
        assert!(
            ran >= SLICE_NS,
            "cells ran {ran} ns; looks (at, a cell ready, slice paid) {looks:?}; \
             pause looked at {pause:?}; {before:?}, after the pause {paused:?}, \
             after {asked} requests {owed:?}, at the end {turn:?}"
        );
    }
    assert!(cells.iter().all(|&id| host.kill(id)));
}

/// Spec `control-plane`, "Cells on other CPUs only": the boot CPU has no
/// cell to run, and still leaves the only one there is, which has CPUs of
/// its own, a slice after each turn of requests.
fn a_cell_with_a_cpu_of_its_own_has_its_slice() {
    if crate::smp::count() < 4 {
        return;
    }
    let mut host = Host::new();
    let spin = spawn(&mut host, "spin", &[]);
    let spec = Spec {
        cpus: 0b1100,
        ..Spec::default()
    };
    host.place(spin, HOST, spec, 0).expect("its set");
    let mut turn = Turn::new();
    for _ in 0..10 {
        let n = answer(&host, &mut turn, 1000);
        assert!(n as u64 <= ASKS_NS / REQUEST_NS, "{n} requests in a turn");
        assert!(!host.wants_cpu(), "not for the boot CPU");
        let from = now_ns();
        run(&mut host, &mut turn, |_| false);
        let ran = now_ns() - from;
        assert!(ran >= SLICE_NS, "it ran for {ran} ns");
    }
    assert!(host.kill(spin));
}

/// Spec `control-plane`, "A sleep that ends meanwhile": the only cell sleeps
/// 100 ms, and there is always one more request.
fn a_cell_whose_sleep_ends_among_requests_runs() {
    let mut host = Host::new();
    let cell = spawn(&mut host, "sleeper", &[b"100"]);
    let mut turn = Turn::new();
    let mut asked = 0;
    while host.finished(cell).is_none() {
        asked += answer(&host, &mut turn, 100_000);
        run(&mut host, &mut turn, |h| h.finished(cell).is_some());
    }
    assert!(asked >= 20, "{asked} requests while it slept");
    assert_eq!(ended(&host, cell).1, "slept ok\n");
}

/// Spec `control-plane`, "Nothing to run": 1,000 requests are answered one
/// after another while every cell waits.
fn requests_go_on_while_nothing_is_ready() {
    let mut host = Host::new();
    let cell = spawn(&mut host, "idle", &[]);
    step_until(&mut host, "a cell that sleeps", |h| !h.any_ready());
    assert_eq!(answer(&host, &mut Turn::new(), 1000), 1000);
    assert!(host.kill(cell));
}

/// Requests that came together are read one at a time, the time looked at
/// between two, and none while cells are owed their slice.
fn requests_are_read_one_by_one() {
    let mut sent = [Request::List.encode(1), Request::List.encode(2)]
        .concat()
        .into_iter();
    let mut link = |take: &mut dyn FnMut(u8) -> bool| while sent.next().is_some_and(&mut *take) {};
    let (mut decoder, mut items) = (Decoder::new(), Vec::new());
    for (asks, ids) in [
        (false, &[][..]),
        (true, &[1]),
        (false, &[1]),
        (true, &[1, 2]),
    ] {
        read_frames(&mut decoder, &mut items, &mut link, 0, asks);
        let got: Vec<u32> = items
            .iter()
            .filter_map(|i| match i {
                Item::Frame(f) => Some(f.id),
                _ => None,
            })
            .collect();
        assert_eq!(got, ids);
    }
}

/// Spec `control-plane`, "A transfer beside a cell on another CPU": the only
/// cell computes, and a transfer that always waits for more bytes moves from
/// the stop condition, as in the control kernel. They have the CPUs at the
/// same time (one after the other, their times add up to no more than all),
/// and requests that take all the time they get have their turns.
fn a_transfer_moves_beside_a_cell_on_another_cpu() {
    const TURNS: u64 = 10;
    let Some((ip, port)) = crate::wire::options().echo else {
        return;
    };
    let mut host = Host::new();
    if crate::smp::count() < 2 || host.wire_address(10_000_000_000).is_none() {
        return;
    }
    let spin = spawn(&mut host, "spin", &[]);
    let quota = Quota {
        cpu_ns: u64::MAX - 1,
        ..Quota::NONE
    };
    assert!(host.set_quota(spin, quota));
    // The host sends the eight bytes of the token back, and no more.
    let mut stream =
        Stream::fetching(ip, port, 1, Load::new(1 << 20).expect("room")).expect("a socket");
    let (mut turn, mut turns, mut moved) = (Turn::new(), 0, 0);
    host.look_every(Some(50_000));
    host.wait_unwatched();
    let start = now_ns();
    host.run_paced(&mut Pace::new(), &mut turn, |h, _, turn| {
        if turn.is_due() {
            turns += 1;
            turn.moved(ASKS_NS);
        }
        let from = now_ns();
        assert_eq!(
            h.meanwhile(turn, |h, until| h.part(&mut stream, until)),
            None
        );
        moved += now_ns() - from;
        turns > TURNS
    });
    let all = now_ns() - start;
    stream.cut();
    let ran = host.cpu_ns(spin).expect("live");
    assert!(all >= TURNS * SLICE_NS, "{TURNS} turns in {all} ns");
    assert!(
        moved > all / 4 && ran > all / 2 && moved + ran > all + all / 10,
        "in {all} ns: moved {moved}, ran {ran}"
    );
    assert!(host.kill(spin));
}

/// Spec `control-plane`, "Cells run during a transfer": with more cells than
/// CPUs the boot CPU's have a slice after each turn of parts. A transfer that
/// ends as soon as it moves shows when it does.
fn a_transfer_leaves_cells_their_slices() {
    const TURNS: u64 = 10;
    if crate::smp::count() < 2 {
        return;
    }
    let mut host = Host::new();
    // One that nothing answers is over in its first step, with no time left.
    let load = Load::new(1).expect("room");
    let mut stream = Stream::fetching([0; 4], 0, 1, load).expect("a socket");
    assert!(host.part(&mut stream, 0).is_some_and(|end| end.is_err()));
    let cells = spinners(&mut host);
    let (mut turn, mut turns, mut running) = (Turn::new(), 0, false);
    let start = now_ns();
    host.run_paced(&mut Pace::new(), &mut turn, |h, _, turn| {
        // Nothing listens there.
        let mut stream =
            Stream::fetching([0; 4], 0, 1, Load::new(1).expect("room")).expect("a socket");
        let due = running && turn.is_due();
        match h.meanwhile(turn, |h, until| h.part(&mut stream, until)) {
            Some(end) => {
                assert!(due && end.is_err(), "{end:?}");
                turns += 1;
                turn.moved(ASKS_NS);
            }
            None => {
                assert!(!due, "it had its time");
                stream.cut();
            }
        }
        running = true; // the first look is before the run
        turns > TURNS
    });
    assert!(now_ns() - start >= TURNS * SLICE_NS);
    assert!(cells.iter().all(|&id| host.kill(id)));
}
