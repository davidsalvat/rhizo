//! Accelerators (spec `accelerators`, task 1.4 of `add-accelerators`): a
//! cell chats with the fake broker `xtask` starts (`accel=`) through its
//! handle, within its handle's budgets; a cell without one reaches neither
//! the entry nor the broker; a copy of a cell continues its sessions from
//! where they were (task 2.2); forks on a hosted model the same broker
//! serves share one cached prefix (task 3.2). The cell is
//! `cells/src/bin/accel.rs`.

use super::cells::{ended, spawn};
use super::handles::go;
use super::*;
use crate::cell::{AccelBind, FAKE_MODEL, drag_work_for, hosted_model, no_files, now_ns};
use alloc::format;
use alloc::string::String;
use rhizo_accel::greet::{Key, TEST_KEY};
use rhizo_cap::{AccelBudget, AccelTerms, Actor, Object, Rights};
use rhizo_cell::quota::Quota;
use rhizo_snapshot::Session;

/// This area's tests, in execution order.
pub(super) const BEATS: &[TestCase] = &[ktest_case!(beats, 600)];

#[allow(dead_code)]
pub(super) const ALL: &[TestCase] = &[
    ktest_case!(a_cell_chats_through_its_accelerator),
    ktest_case!(a_turn_is_paid_by_its_cell, 30),
    ktest_case!(no_handle_no_accelerator),
    ktest_case!(a_false_broker_gets_no_request),
    ktest_case!(a_silent_broker_ends_a_turn),
    ktest_case!(a_turn_waits_for_the_brokers_proof),
    ktest_case!(a_turn_waits_for_the_cards_address),
    ktest_case!(a_turn_without_an_address_ends),
    ktest_case!(an_idle_session_uses_no_turns_wait),
    ktest_case!(a_cell_waiting_for_an_address_suspends_at_once),
    ktest_case!(a_session_the_link_lost_goes_on),
    ktest_case!(a_session_the_broker_lost_goes_on),
    ktest_case!(a_turn_behind_a_lost_context_fails_once),
    ktest_case!(a_context_refused_is_put_back_again),
    ktest_case!(a_context_past_one_frame_is_put_back),
    ktest_case!(a_context_refused_half_way_goes_on_from_there),
    ktest_case!(copies_of_a_session_on_its_way_go_on),
    ktest_case!(a_copy_the_broker_refused_goes_on),
    ktest_case!(answers_in_another_order_reach_their_sessions),
    ktest_case!(a_close_answered_before_its_turn_owes_nothing),
    ktest_case!(a_context_on_its_way_holds_no_suspend),
    ktest_case!(a_context_not_kept_fails_every_turn),
    ktest_case!(a_request_of_nobody_waits_quietly),
    ktest_case!(every_answer_arrives_whole),
    ktest_case!(each_turn_is_answered_in_order),
    ktest_case!(turns_that_wait_for_room_fail_with_the_link),
    ktest_case!(a_cell_that_never_reads_holds_up_nobody),
    ktest_case!(an_answer_past_what_was_asked_is_garbage),
    ktest_case!(forked_sessions_continue_without_prefill),
    ktest_case!(suspended_sessions_resume_without_prefill),
    ktest_case!(sessions_past_the_export_deadline_resume_by_prefill),
    ktest_case!(loaded_sessions_resume_without_prefill),
    ktest_case!(turns_queued_at_capture_come_back_after_a_load),
    ktest_case!(a_failed_turn_leaves_nothing),
    ktest_case!(an_answer_no_message_carries_is_refused),
    ktest_case!(a_copy_of_a_failing_turn_goes_on),
    ktest_case!(loaded_sessions_need_a_binding),
    ktest_case!(an_entry_bound_at_load_counts_once),
    ktest_case!(a_row_says_the_sessions_of_a_cell),
    ktest_case!(a_late_answer_reaches_no_other_session),
    ktest_case!(late_replies_miss_a_session_not_used_yet),
    ktest_case!(a_session_not_used_yet_is_saved_empty),
    ktest_case!(a_session_made_too_late_is_closed),
    ktest_case!(another_model_prefills_a_loaded_session_again),
    ktest_case!(a_turn_of_max_0_appends_only),
    ktest_case!(ten_forks_one_cache_write),
    ktest_case!(kv_frames_shared_within_a_domain),
    ktest_case!(kv_frames_shared_are_set_aside),
    ktest_case!(kv_frames_never_shared_across_domains),
];

/// Accelerator 1, as the host registers it.
const ACCEL: u32 = 1;

/// What one handle may hold: 64 tokens of the fake's 16 bytes, one
/// session.
const HANDLE: AccelBudget = AccelBudget {
    mem: 1024,
    kv_host: 0,
    time: 0,
    sessions: 1,
};

/// Spec `accelerators`, "A granted model session": two cells, each with a
/// handle on the fake model, read its tokens back, the same for the same
/// turns; a turn beyond the handle's `accel.mem` and a second session
/// beyond its `accel.sessions` fail with `EDQUOT` and change nothing, the
/// next turn goes on from the same context.
fn a_cell_chats_through_its_accelerator() {
    if crate::wire::options().accel.is_none() {
        arch::console::BootConsole.write_bytes(b"(no accelerator broker: not run) ");
        return;
    }
    let mut host = Host::new();
    let budget = AccelBudget {
        mem: 1 << 20,
        kv_host: 0,
        time: 0,
        sessions: 4,
    };
    host.register_accel(ACCEL, &[FAKE_MODEL], budget)
        .expect("register the fake");
    let terms = AccelTerms {
        models: 1,
        budget: HANDLE,
    };
    let cells = [0; 2].map(|_| spawn(&mut host, "accel", &[b"chat", b"chat"]));
    for id in cells {
        host.grant_accel(id, ACCEL, Rights::INFER, terms, b"chat")
            .expect("a handle");
    }
    host.run(|_| false);
    let [(e0, a), (e1, b)] = cells.map(|id| ended(&host, id));
    assert_eq!((e0, e1), (Ending::Exit(0), Ending::Exit(0)), "{a}{b}");
    assert_eq!(a, b, "the same tokens for the same turns");
    let lines: Vec<&str> = a.lines().collect();
    assert_eq!(lines.len(), 5, "{a}");
    assert_eq!(lines[0].split(' ').count(), 9, "eight tokens: {a}");
    assert!(lines[1].starts_with("more "), "{a}");
    assert_eq!(lines[2], "big 122", "over its accel.mem: EDQUOT");
    assert_eq!(lines[3], "second 122", "over its accel.sessions: EDQUOT");
    assert!(lines[4].starts_with("after "), "{a}");
    assert!(host.tree().is_empty());
}

fn beats() {
    use core::fmt::Write;
    use core::sync::atomic::Ordering::Relaxed;
    if no_broker() {
        return;
    }
    let (mut host, _) = fake_host();
    let terms = AccelTerms {
        models: 1,
        budget: AccelBudget {
            mem: 30 << 20,
            kv_host: 0,
            time: 0,
            sessions: 1,
        },
    };
    let capped = super::answers::keep_weights(&mut host);
    let one = mode_cell(&mut host, terms, b"beat");
    let two = mode_cell(&mut host, terms, b"beats");
    host.run(|h| {
        [one, two].iter().all(|&i| h.output(i) == Some(b"ready\n")) && Host::accel_settled()
    });
    let part = |id: u32| crate::cell::PARTS[id as usize % 64].load(Relaxed);
    let mut dots = [6, 6];
    for round in 0..4 {
        for both in [false, true] {
            let mut took: Vec<u64> = Vec::new();
            let mut late: Vec<u64> = Vec::new();
            for _ in 0..30 {
                Host::hold_accel_turns(true);
                go(&mut host, one);
                dots[0] += 1;
                if both {
                    go(&mut host, two);
                    dots[1] += 1;
                }
                host.run_until(now_ns() + 3_000_000, |_| false);
                let (was, from) = (part(one), now_ns());
                Host::hold_accel_turns(false);
                host.run(|h| {
                    h.output(one).is_some_and(|o| o.len() >= dots[0])
                        && h.output(two).is_some_and(|o| o.len() >= dots[1])
                });
                host.run_until(now_ns() + 2_000_000, |_| false);
                took.push(part(one) - was);
                late.push(crate::cell::AT[one as usize % 64].load(Relaxed) - from);
            }
            took.sort_unstable();
            late.sort_unstable();
            let mut console = rhizo_hal::ConsoleWriter(&mut arch::console::BootConsole);
            let _ = writeln!(
                console,
                "\nWORK beat {round} {}: {:?} then {:?}",
                u32::from(both),
                [0, 7, 15, 22, 29].map(|n: usize| took[n]),
                [0, 7, 15, 22, 29].map(|n: usize| late[n])
            );
        }
    }
    for id in [one, two, capped] {
        assert!(host.kill(id));
    }
}

/// Spec `accelerators`, "Turns count as the cell's CPU time": what the
/// kernel does to send a turn and to take its answer, however long, is in
/// the share of the cell whose turn it is.
fn a_turn_is_paid_by_its_cell() {
    if no_broker() {
        return;
    }
    let (mut host, terms) = fake_host();
    let still = spawn(&mut host, "idle", &[]);
    let capped = super::answers::keep_weights(&mut host);
    let id = waiting_cell(&mut host, terms);
    let each = 200_000_000;
    drag_work_for(id, each);
    host.run(|h| h.output(id) == Some(b"ready\n"));
    drag_work_for(0, 0);
    let [paid, other] = [id, still].map(|id| host.charged_ns(id).expect("by weight"));
    assert!(paid >= 2 * each && other < each, "{paid} and {other} ns");
    for id in [id, still, capped] {
        assert!(host.kill(id));
    }
}

/// Spec `accelerators`, "A cell without a handle": opening
/// `/run/rhizo/accel/chat` fails with `ENOENT`, connecting to the broker
/// with `EACCES` (its address is the host's, in the deny floor).
fn no_handle_no_accelerator() {
    let Some((ip, port)) = crate::wire::options().accel else {
        arch::console::BootConsole.write_bytes(b"(no accelerator broker: not run) ");
        return;
    };
    let mut host = Host::new();
    let port = format!("{port}");
    let ip = format!("{}.{}.{}.{}", ip[0], ip[1], ip[2], ip[3]);
    let id = spawn(
        &mut host,
        "accel",
        &[b"none", b"chat", port.as_bytes(), ip.as_bytes()],
    );
    host.run(|_| false);
    assert_eq!(
        ended(&host, id),
        (Ending::Exit(0), "open 2 connect 13\n".into())
    );
}

/// Spec `accelerators`, "A false broker": one that holds another key than
/// the kernel gets no byte of a turn, which fails with `EIO`, and the
/// console says so once, not at each turn. The next cell, with the
/// broker's key, chats; a broker that is false after that is told again.
fn a_false_broker_gets_no_request() {
    if crate::wire::options().accel.is_none() {
        arch::console::BootConsole.write_bytes(b"(no accelerator broker: not run) ");
        return;
    }
    let (mut host, terms) = fake_host();
    for told in [1, 0, 1] {
        if told == 1 {
            opened_alone(&mut host, terms);
        }
        let before = Host::accel_told();
        let sent = refused_turn(&mut host, terms, || Host::set_accel_key(Key([0; 32])));
        Host::set_accel_key(TEST_KEY);
        assert_eq!(sent, 0, "bytes of requests it got");
        assert_eq!(Host::accel_told() - before, told);
    }
    opened_alone(&mut host, terms);
    assert!(host.tree().is_empty());
}

/// Spec `accelerators`, "A broker that says nothing": the turn fails with
/// `EIO` once the broker's time to prove itself is up.
fn a_silent_broker_ends_a_turn() {
    if crate::wire::options().accel.is_none() {
        arch::console::BootConsole.write_bytes(b"(no accelerator broker: not run) ");
        return;
    }
    let (mut host, terms) = fake_host();
    let sent = refused_turn(&mut host, terms, || {
        Host::set_proof_deadline(100_000_000);
        Host::hold_accel_replies(true);
    });
    Host::set_proof_deadline(10_000_000_000);
    Host::hold_accel_replies(false);
    assert_eq!(sent, 0, "bytes of requests it got");
    opened_alone(&mut host, terms);
    assert!(host.tree().is_empty());
}

/// An `accel opened` cell whose first turn, on a link that is closed and
/// after `spoil`, fails with `EIO`: the bytes of requests sent for it.
fn refused_turn(host: &mut Host, terms: AccelTerms, spoil: impl Fn()) -> u64 {
    let id = mode_cell(host, terms, b"opened");
    host.run(|h| h.output(id) == Some(b"open\n"));
    // No session has sent a turn: the link closes.
    pass(host);
    let sent = Host::accel_sent();
    spoil();
    go(host, id);
    host.run_until(now_ns() + 20_000_000_000, |h| h.finished(id).is_some());
    let out = host.finished(id).map(|_| ended(host, id).1);
    let out = out.expect("the turn never ended");
    assert!(out.starts_with("open\nerror 5\n"), "{out}");
    Host::accel_sent() - sent
}

/// A turn sent before the broker proved itself waits, with nothing of it
/// sent, and is answered after.
fn a_turn_waits_for_the_brokers_proof() {
    if crate::wire::options().accel.is_none() {
        arch::console::BootConsole.write_bytes(b"(no accelerator broker: not run) ");
        return;
    }
    let (mut host, terms) = fake_host();
    let expected = opened_alone(&mut host, terms);
    let id = mode_cell(&mut host, terms, b"opened");
    host.run(|h| h.output(id) == Some(b"open\n"));
    pass(&mut host);
    let sent = Host::accel_sent();
    Host::hold_accel_replies(true);
    go(&mut host, id);
    pass(&mut host);
    let (early, said) = (Host::accel_sent(), host.output(id).map(<[u8]>::to_vec));
    Host::hold_accel_replies(false);
    host.run(|_| false);
    assert_eq!(early, sent, "bytes of requests sent before its proof");
    assert_eq!(said.as_deref(), Some(b"open\n".as_slice()));
    assert_eq!(ended(&host, id), (Ending::Exit(0), expected));
    assert!(host.tree().is_empty());
}

/// Spec `accelerators`, "A turn without an address": the card lost its
/// lease as a cell sent the first turn of a link, before the connection
/// to the broker or before the broker proved itself on it. The turn waits
/// for the next lease and is answered, also when the lease is back before
/// the link was looked at.
fn a_turn_waits_for_the_cards_address() {
    if crate::wire::options().accel.is_none() {
        arch::console::BootConsole.write_bytes(b"(no accelerator broker: not run) ");
        return;
    }
    let (mut host, terms) = fake_host();
    let expected = opened_alone(&mut host, terms);
    let holds = [Host::hold_accel_link, Host::hold_accel_replies];
    for (hold, back) in [(holds[0], false), (holds[1], false), (holds[1], true)] {
        let Some(id) = turn_without_address(&mut host, terms, hold, back) else {
            arch::console::BootConsole.write_bytes(b"(no lease to lose: not run) ");
            return;
        };
        host.run(|_| false);
        assert_eq!(ended(&host, id), (Ending::Exit(0), expected.clone()));
    }
    assert!(host.tree().is_empty());
}

/// Spec `accelerators`, "An address that does not come": the turn fails
/// with `EIO` once its time is up, and the next one, with an address, is
/// answered.
fn a_turn_without_an_address_ends() {
    if crate::wire::options().accel.is_none() {
        arch::console::BootConsole.write_bytes(b"(no accelerator broker: not run) ");
        return;
    }
    let (mut host, terms) = fake_host();
    // Less than a poll of the card takes: no lease comes in time.
    Host::set_address_deadline(0);
    let id = turn_without_address(&mut host, terms, Host::hold_accel_link, false);
    if id.is_some() {
        host.run(|_| false);
    }
    Host::set_address_deadline(120_000_000_000);
    let Some(id) = id else {
        arch::console::BootConsole.write_bytes(b"(no lease to lose: not run) ");
        return;
    };
    let (_, out) = ended(&host, id);
    assert!(out.starts_with("open\nerror 5\n"), "{out}");
    opened_alone(&mut host, terms);
    assert!(host.tree().is_empty());
}

/// Spec `accelerators`, "An address lost before the turn": the card loses
/// its lease under a session with no turn to answer, and a turn comes when
/// nearly all the time one may wait has passed. It has all of it.
fn an_idle_session_uses_no_turns_wait() {
    if crate::wire::options().accel.is_none() {
        arch::console::BootConsole.write_bytes(b"(no accelerator broker: not run) ");
        return;
    }
    const WAIT: u64 = 1_000_000_000;
    let (mut host, terms) = fake_host();
    let id = waiting_cell(&mut host, terms);
    host.run(|h| h.output(id) == Some(b"ready\n"));
    Host::set_address_deadline(WAIT);
    Host::hold_address(true);
    let lost = Host::lose_lease();
    let start = now_ns();
    host.run_until(start + WAIT * 9 / 10, |_| false);
    go(&mut host, id);
    host.run_until(start + WAIT * 11 / 10, |_| false);
    Host::hold_address(false);
    host.run(|_| false);
    Host::set_address_deadline(120_000_000_000);
    if !lost {
        arch::console::BootConsole.write_bytes(b"(no lease to lose: not run) ");
        return;
    }
    let (ending, out) = ended(&host, id);
    assert!(out.starts_with("ready\ntokens "), "{out}");
    assert_eq!(ending, Ending::Exit(0));
    assert!(host.tree().is_empty());
}

/// Spec `accelerators`, "Suspended without an address": the broker has
/// nothing of a session whose turn waits for an address, so its cell is
/// suspended at once, and the turn is answered once it is back.
fn a_cell_waiting_for_an_address_suspends_at_once() {
    if crate::wire::options().accel.is_none() {
        arch::console::BootConsole.write_bytes(b"(no accelerator broker: not run) ");
        return;
    }
    let (mut host, terms) = fake_host();
    let expected = opened_alone(&mut host, terms);
    let id = mode_cell(&mut host, terms, b"opened");
    host.run(|h| h.output(id) == Some(b"open\n"));
    pass(&mut host);
    Host::hold_address(true);
    go(&mut host, id);
    pass(&mut host);
    let start = now_ns();
    let snapshot = host.suspend(id);
    let took = now_ns() - start;
    Host::hold_address(false);
    let id = host
        .resume(snapshot.expect("suspend"), Resume::Lazy, true, false)
        .expect("resume");
    host.run(|_| false);
    // A save waits 5 s for what the broker owes.
    assert!(took < 2_500_000_000, "suspended in {took} ns");
    let after = expected.strip_prefix("open\n").expect("open first");
    assert_eq!(ended(&host, id), (Ending::Exit(0), after.into()));
    assert!(host.tree().is_empty());
}

/// An `accel opened` cell whose first turn meets a card that lost its
/// lease: at the next poll, before the link does what `hold` kept it from.
/// `None` if the card's address is not from a lease.
fn turn_without_address(
    host: &mut Host,
    terms: AccelTerms,
    hold: fn(bool),
    back: bool,
) -> Option<u32> {
    let id = mode_cell(host, terms, b"opened");
    host.run(|h| h.output(id) == Some(b"open\n"));
    // No session has sent a turn: the link closes.
    pass(host);
    hold(true);
    go(host, id);
    pass(host);
    let lost = Host::lose_lease();
    if back {
        Host::hold_accel_link(true);
        assert!(host.wire_address(10_000_000_000).is_some(), "no new lease");
        Host::hold_accel_link(false);
    }
    hold(false);
    if !lost {
        host.run(|_| false);
    }
    lost.then_some(id)
}

/// Spec `accelerators`, "Fork without prefill": a cell with a 4,096-token
/// session, forked into four copies as it sends its next turn and then
/// killed, while a cell that is never forked runs the same turns. Each
/// copy's answer is the unforked cell's, the broker prefilled nothing
/// again for the forks, and the copies' sessions outlive their source.
fn forked_sessions_continue_without_prefill() {
    if crate::wire::options().accel.is_none() {
        arch::console::BootConsole.write_bytes(b"(no accelerator broker: not run) ");
        return;
    }
    let mut host = Host::new();
    let budget = AccelBudget {
        mem: 64 << 20,
        kv_host: 0,
        time: 0,
        sessions: 16,
    };
    host.register_accel(ACCEL, &[FAKE_MODEL], budget)
        .expect("register the fake");
    // The source's session and its four copies'.
    let terms = AccelTerms {
        models: 1,
        budget: AccelBudget {
            mem: 1 << 20,
            sessions: 5,
            ..HANDLE
        },
    };
    let [source, fresh] = [0; 2].map(|_| spawn(&mut host, "accel", &[b"fork", b"chat"]));
    for id in [source, fresh] {
        host.grant_accel(id, ACCEL, Rights::INFER, terms, b"chat")
            .expect("a handle");
    }
    while host.output(source) != Some(b"ready\n") {
        host.step();
    }
    let refilled = Host::accel_refilled();
    let copies = host.fork(source, 4).expect("fork");
    assert!(host.kill(source));
    host.run(|_| false);
    let (ending, out) = ended(&host, fresh);
    assert_eq!(ending, Ending::Exit(0), "{out}");
    let expected = out.strip_prefix("ready\n").expect("ready first");
    assert!(expected.starts_with("tokens "), "{out}");
    for id in copies {
        assert_eq!(ended(&host, id), (Ending::Exit(0), expected.into()));
    }
    assert_eq!(Host::accel_refilled(), refilled, "nothing prefilled again");
    assert!(host.tree().is_empty());
}

/// An `accel resume` cell that suspended with its session's context and
/// resumed after its broker evicted the session, with the broker's export of its
/// KV waited for `deadline` ns, and the output of a cell that went through
/// the same turns unsuspended: the resumed cell's ending and output, the
/// reference's, the session its snapshot recorded, and the tokens
/// prefilled again to put it back (task 2.5).
fn suspend_and_resume(deadline: u64) -> ((Ending, String), String, Session, u64) {
    let mut host = Host::new();
    let budget = AccelBudget {
        mem: 64 << 20,
        kv_host: 64 << 20,
        time: 0,
        sessions: 16,
    };
    host.register_accel(ACCEL, &[FAKE_MODEL], budget)
        .expect("register the fake");
    let terms = AccelTerms {
        models: 1,
        budget: AccelBudget {
            mem: 1 << 20,
            kv_host: 1 << 20,
            ..HANDLE
        },
    };
    let cell = waiting_cell(&mut host, terms);
    host.run(|h| h.output(cell) == Some(b"ready\n"));
    Host::set_export_deadline(deadline);
    let snapshot = host.suspend(cell);
    Host::set_export_deadline(5_000_000_000);
    let snapshot = snapshot.expect("suspend");
    let mut sessions = snapshot.handles().sessions;
    assert_eq!(sessions.len(), 1, "the snapshot records the session");
    // The reference, then the broker evicts every session.
    let fresh = waiting_cell(&mut host, terms);
    go(&mut host, fresh);
    host.run(|_| false);
    let (ending, out) = ended(&host, fresh);
    assert_eq!(ending, Ending::Exit(0), "{out}");
    let expected = out.strip_prefix("ready\n").expect("ready first").into();
    Host::evict_accel_sessions();
    let prefilled = Host::accel_reprefilled();
    let id = host
        .resume(snapshot, Resume::Eager, true, false)
        .unwrap_or_else(|_| panic!("resume"));
    go(&mut host, id);
    host.run(|_| false);
    let (ending, out) = ended(&host, id);
    let out = out.strip_prefix("ready\n").unwrap_or(&out).into();
    assert!(host.tree().is_empty());
    let prefilled = Host::accel_reprefilled() - prefilled;
    ((ending, out), expected, sessions.remove(0), prefilled)
}

/// Spec `accelerators`, "Answers that do not fit together": five turns for
/// the longest answer, all sent before the first is read.
fn every_answer_arrives_whole() {
    if no_broker() {
        return;
    }
    let (mut host, terms) = roomy_host();
    let id = mode_cell(&mut host, terms, b"whole");
    host.run(|h| h.output(id) == Some(b"sent\n"));
    host.run_until(now_ns() + 2_000_000_000, |_| Host::accel_settled());
    go(&mut host, id);
    host.run_until(now_ns() + 30_000_000_000, |_| false);
    assert_eq!(last_line(&host, id), "whole 5");
    assert!(host.tree().is_empty());
}

/// The turns a session takes of a cell that reads no answer: those a queue
/// holds the answers of, and those that wait in another.
const UNREAD: u32 = 2 * rhizo_cap::limits::QUEUE_MESSAGES_MAX;

/// An `accel flood` cell on `terms` that reads no answer, once it stopped
/// sending.
fn flooded(host: &mut Host, terms: AccelTerms) -> u32 {
    let id = mode_cell(host, terms, b"flood");
    host.run(|h| h.output(id).is_some_and(|o| o.ends_with(b"\n")));
    let sent = format!("sent {UNREAD}\n");
    assert_eq!(host.output(id), Some(sent.as_bytes()));
    id
}

/// Spec `accelerators`, "A cell that reads no answers": its sends wait once
/// the queues of its answers and of its turns are full, and each turn it
/// sent is then answered, in order: in the cell, in its copy, and once
/// suspended, saved to bytes and loaded.
fn each_turn_is_answered_in_order() {
    if no_broker() {
        return;
    }
    let (mut host, terms) = fake_host();
    let id = flooded(&mut host, copied(terms));
    let copy = host.fork(id, 1).expect("fork")[0];
    let all = format!("answered {UNREAD} failed 0");
    all_go_on(&mut host, &[id, copy], &all);

    let id = flooded(&mut host, terms);
    let snapshot = host.suspend(id).expect("suspend");
    let session = &snapshot.handles().sessions[0];
    let kept = (session.turns.len() + session.answers.len()) as u32;
    assert_eq!(kept, UNREAD, "none lost");
    let crc = crate::arch::mem::crc32c;
    let bytes = snapshot.export(&DirectMap, crc);
    crate::cell::close_parked(&snapshot);
    host.drop_snapshot(&snapshot);
    drop(snapshot);
    let loaded = Snapshot::from_bytes(bytes, crate::arch::user::MACHINE, crc).expect("valid");
    let given = chat(terms);
    let mut bound = Binds {
        accels: &given,
        ..Binds::default()
    };
    let id = host
        .resume_bound(loaded, Resume::Lazy, true, false, &mut bound)
        .unwrap_or_else(|_| panic!("load"));
    all_go_on(&mut host, &[id], &all);
    assert!(host.tree().is_empty());
}

/// Spec `accelerators`, "The broker goes with turns waiting": those past
/// the room of the answers fail too, each as the cell reads.
fn turns_that_wait_for_room_fail_with_the_link() {
    if no_broker() {
        return;
    }
    let (mut host, terms) = fake_host();
    let id = flooded(&mut host, terms);
    Host::cut_accel_link();
    let half = UNREAD / 2;
    all_go_on(&mut host, &[id], &format!("answered {half} failed {half}"));
    assert!(host.tree().is_empty());
}

/// Spec `accelerators`, "A cell that never reads": it holds up no other
/// cell, and while its send waits it can be suspended and resumed, lose its
/// handle, and be killed.
fn a_cell_that_never_reads_holds_up_nobody() {
    if no_broker() {
        return;
    }
    let (mut host, terms) = fake_host();
    let stuck = [0; 2].map(|_| mode_cell(&mut host, terms, b"stuck"));
    pass(&mut host);
    pass(&mut host);
    let expected = never_lost_beside(&mut host, terms);
    assert!(expected.starts_with("tokens "), "{expected}");
    let snapshot = host.suspend(stuck[0]).expect("suspend");
    let resumed = host
        .resume(snapshot, Resume::Lazy, true, false)
        .unwrap_or_else(|_| panic!("resume"));
    pass(&mut host);
    let accel = |x: &(u32, Object)| matches!(x.1, Object::Accel(_));
    let grant = host.held(resumed).into_iter().find(accel).expect("held").0;
    host.revoke(Actor::Host, grant).expect("revoke");
    host.run(|h| h.finished(resumed).is_some());
    assert_eq!(last_line(&host, resumed), "refused 32");
    assert!(host.kill(stuck[1]));
    host.run(|_| false);
    assert!(host.tree().is_empty());
}

/// What an `accel resume` cell answers beside cells that never end.
fn never_lost_beside(host: &mut Host, terms: AccelTerms) -> String {
    let id = waiting_cell(host, terms);
    go(host, id);
    host.run_until(now_ns() + 30_000_000_000, |h| h.finished(id).is_some());
    last_line(host, id)
}

/// Spec `accelerators`, "A broker that says too much": an answer longer
/// than its turn asked for is garbage. The turn fails, and the next one is
/// answered.
fn an_answer_past_what_was_asked_is_garbage() {
    if no_broker() {
        return;
    }
    let (mut host, terms) = fake_host();
    let expected = never_lost_as(&mut host, terms, b"again");
    let id = with_context(&mut host, terms, b"again");
    Host::shorten_accel_room();
    all_go_on(&mut host, &[id], &expected);

    // One that does not try again shows the failure.
    let id = with_context(&mut host, terms, b"resume");
    Host::shorten_accel_room();
    go(&mut host, id);
    host.run(|_| false);
    let (ending, out) = ended(&host, id);
    assert_ne!(ending, Ending::Exit(0), "{out}");
    assert!(out.contains("eight tokens"), "{out}");
    assert!(host.tree().is_empty());
}

/// An `accel resume` cell with standard input from the host and a handle
/// on the fake under `terms`.
fn waiting_cell(host: &mut Host, terms: AccelTerms) -> u32 {
    mode_cell(host, terms, b"resume")
}

/// An `accel MODE` cell with standard input from the host and a handle on
/// the fake under `terms`.
fn mode_cell(host: &mut Host, terms: AccelTerms, mode: &[u8]) -> u32 {
    let mut files = no_files();
    files.host_input().expect("standard input");
    let argv: [&[u8]; 3] = [b"accel", mode, b"chat"];
    let id = host
        .spawn_with_files(crate::cell::test_image("accel"), &argv, files, true, false)
        .expect("spawn accel");
    host.grant_accel(id, ACCEL, Rights::INFER, terms, b"chat")
        .expect("a handle");
    id
}

/// Task 2.5: a suspended cell's session, which its broker lost, resumes
/// from the KV its snapshot kept in the cell's pages, nothing prefilled
/// again, and goes on as a cell never suspended does.
fn suspended_sessions_resume_without_prefill() {
    if crate::wire::options().accel.is_none() {
        arch::console::BootConsole.write_bytes(b"(no accelerator broker: not run) ");
        return;
    }
    let (resumed, expected, session, prefilled) = suspend_and_resume(5_000_000_000);
    assert!(!session.kv.is_empty(), "the KV is in the snapshot's pages");
    assert!(
        session
            .kv
            .iter()
            .all(|&a| (rhizo_cell::KV_BASE..rhizo_cell::KV_END).contains(&a)),
        "{:x?}",
        session.kv
    );
    assert!(session.tokens.len() >= 4096, "{}", session.tokens.len());
    assert_eq!(resumed, (Ending::Exit(0), expected));
    assert_eq!(prefilled, 0, "nothing prefilled again");
}

/// Task 2.5: a session whose KV the broker did not export by the deadline
/// is saved with its token ids only, and resumes by prefilling them again,
/// to the same tokens.
fn sessions_past_the_export_deadline_resume_by_prefill() {
    if crate::wire::options().accel.is_none() {
        arch::console::BootConsole.write_bytes(b"(no accelerator broker: not run) ");
        return;
    }
    let (resumed, expected, session, prefilled) = suspend_and_resume(0);
    assert!(session.kv.is_empty(), "no KV past the deadline");
    assert_eq!(resumed, (Ending::Exit(0), expected));
    assert_eq!(
        prefilled,
        session.tokens.len() as u64,
        "every token prefilled"
    );
}

/// An address and port.
type Endpoint = ([u8; 4], u16);

/// A host with the broker's two models registered, and an `accel hosted`
/// cell with a handle on the hosted one for itself and `copies` copies,
/// run until it printed `ready HEX`: the cell and its digits.
fn hosted_cell(host: &mut Host, model: [u8; 32], copies: u32) -> (u32, String) {
    let budget = AccelBudget {
        mem: 1 << 20,
        kv_host: 0,
        time: 0,
        sessions: 16,
    };
    host.register_accel(ACCEL, &[FAKE_MODEL, model], budget)
        .expect("register the broker's models");
    let mut files = no_files();
    files.host_input().expect("standard input");
    let id = host
        .spawn_with_files(
            crate::cell::test_image("accel"),
            &[b"accel", b"hosted", b"chat"],
            files,
            true,
            false,
        )
        .expect("spawn accel");
    // The hosted model is the second.
    let terms = AccelTerms {
        models: 0b10,
        budget: AccelBudget {
            sessions: 1 + copies,
            ..budget
        },
    };
    host.grant_accel(id, ACCEL, Rights::INFER, terms, b"chat")
        .expect("a handle");
    host.run(|h| h.finished(id).is_some() || h.output(id).is_some_and(|o| o.ends_with(b"\n")));
    let ready = String::from_utf8_lossy(host.output(id).unwrap_or_default()).into_owned();
    let nonce = ready
        .strip_prefix("ready ")
        .and_then(|n| n.strip_suffix('\n'))
        .unwrap_or_else(|| panic!("the cell printed {ready:?}"));
    (id, nonce.into())
}

/// The fake API's counts of the requests about the prompt starting with
/// `nonce`: `writes=W reads=R keys=K`.
fn api_counts(host: &mut Host, (ip, port): Endpoint, nonce: &str) -> String {
    let request = format!("GET /counts?containing={nonce} HTTP/1.1\r\n\r\n");
    let reply = host
        .exchange(ip, port, request.as_bytes())
        .expect("the fake API's counts");
    let reply = String::from_utf8_lossy(&reply);
    reply.split("\r\n\r\n").nth(1).unwrap_or(&reply).into()
}

/// Spec `accelerators`, "A turn that asks for no tokens": a cell's long
/// prompt in a turn of `max` 0, on a hosted model, is answered with no
/// tokens and reaches no API, nor does a turn with neither tokens nor
/// `max`; the next turn that asks for tokens sends that prompt.
fn a_turn_of_max_0_appends_only() {
    let (Some(_), Some((model, api))) = (crate::wire::options().accel, hosted_model()) else {
        arch::console::BootConsole.write_bytes(b"(no accelerator broker: not run) ");
        return;
    };
    let mut host = Host::new();
    let (id, nonce) = hosted_cell(&mut host, model, 0);
    assert_eq!(
        api_counts(&mut host, api, &nonce),
        "writes=0 reads=0 keys=0\n"
    );
    go(&mut host, id);
    host.run(|_| false);
    let (ending, out) = ended(&host, id);
    assert_eq!(ending, Ending::Exit(0), "{out}");
    assert!(out.contains("\nsaid "), "{out}");
    assert_eq!(
        api_counts(&mut host, api, &nonce),
        "writes=1 reads=0 keys=1\n"
    );
    assert!(host.tree().is_empty());
}

/// Spec `accelerators`, "Ten forks on a hosted model": a cell sends a long
/// prompt that asks for no tokens to a hosted model the broker serves
/// besides the fake, through a handle on that model, and is forked into
/// ten copies that each send a turn. The fake API server records one
/// cache write (the shared prefix, at the fork point) and ten reads, all
/// under one key of the cell's domain; each copy has the same answer.
fn ten_forks_one_cache_write() {
    let (Some(_), Some((model, api))) = (crate::wire::options().accel, hosted_model()) else {
        arch::console::BootConsole.write_bytes(b"(no accelerator broker: not run) ");
        return;
    };
    let mut host = Host::new();
    let (source, nonce) = hosted_cell(&mut host, model, 10);
    let copies = host.fork(source, 10).expect("fork");
    assert!(host.kill(source));
    for &id in &copies {
        go(&mut host, id);
    }
    host.run(|_| false);
    let (ending, said) = ended(&host, copies[0]);
    assert_eq!(ending, Ending::Exit(0), "{said}");
    assert!(said.starts_with("said "), "{said}");
    for &id in &copies {
        assert_eq!(ended(&host, id), (Ending::Exit(0), said.clone()));
    }
    assert_eq!(
        api_counts(&mut host, api, &nonce),
        "writes=1 reads=10 keys=1\n"
    );
    assert!(host.tree().is_empty());
}

/// How a cell is saved before it is loaded from its bytes.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Saved {
    /// `accel resume`, waiting before its turn.
    Waiting,
    /// `accel bytes`, waiting before its turn.
    WaitingBytes,
    /// `accel again`, waiting before its turn.
    WaitingAgain,
    /// `accel queue`, its turn sent and not answered by the kernel.
    TurnQueued,
    /// `accel queue`, its turn answered and the answer not read.
    AnswerQueued,
    /// `accel refused`, its turn answered with a failure.
    TurnFailed,
    /// `accel retry`, its turn sent to the broker and the answer not come
    /// when the suspend stops waiting.
    TurnInFlight,
}

/// A cell with a session on the fake, saved as `saved` says, its
/// snapshot exported to bytes and loaded with the handles `binds` gives
/// (models of accelerator [`ACCEL`] as `models` registers them), and the
/// output of a cell that went through the same turns unsaved: the loaded
/// cell's ending and last line, the reference's last line, the session
/// the snapshot recorded, and the tokens prefilled again (task 2.5).
fn save_and_load(
    saved: Saved,
    models: &[[u8; 32]],
    binds: &dyn Fn(AccelTerms) -> Vec<AccelBind>,
) -> ((Ending, String), String, Session, u64) {
    let mut host = Host::new();
    let budget = AccelBudget {
        mem: 64 << 20,
        kv_host: 64 << 20,
        time: 0,
        sessions: 16,
    };
    host.register_accel(ACCEL, models, budget)
        .expect("register the broker's models");
    let terms = AccelTerms {
        models: 1,
        budget: AccelBudget {
            mem: OVER_MEM,
            kv_host: 1 << 20,
            ..HANDLE
        },
    };
    let mode: &[u8] = match saved {
        Saved::Waiting => b"resume",
        Saved::WaitingBytes => b"bytes",
        Saved::WaitingAgain => b"again",
        Saved::TurnFailed => b"refused",
        Saved::TurnInFlight => b"retry",
        _ => b"queue",
    };
    let cell = mode_cell(&mut host, terms, mode);
    let last = match saved {
        Saved::Waiting | Saved::WaitingBytes | Saved::WaitingAgain => b"ready\n".as_slice(),
        Saved::TurnFailed => b"failed 122\nfailed 122\n",
        _ => b"sent\n",
    };
    // Its context first, answered; then its turn held, if it is to wait.
    host.run(|h| h.output(cell).is_some_and(|o| o.starts_with(b"ready\n")));
    let in_flight = saved == Saved::TurnInFlight;
    Host::hold_accel_turns(saved == Saved::TurnQueued || in_flight);
    host.run(|h| h.output(cell).is_some_and(|o| o.ends_with(last)));
    if saved == Saved::AnswerQueued {
        host.run(|_| Host::accel_settled());
    }
    if in_flight {
        Host::hold_accel_replies(true);
        Host::hold_accel_turns(false);
        pass(&mut host);
        Host::set_export_deadline(0);
    }
    let snapshot = host.suspend(cell);
    Host::hold_accel_turns(false);
    Host::hold_accel_replies(false);
    Host::set_export_deadline(5_000_000_000);
    let snapshot = snapshot.unwrap_or_else(|| match host.finished(cell) {
        Some(_) => panic!("it ended before its suspend: {:?}", ended(&host, cell)),
        None => panic!("a live cell was not suspended"),
    });
    let mut sessions = snapshot.handles().sessions;
    assert_eq!(sessions.len(), 1, "the snapshot records the session");
    let crc = crate::arch::mem::crc32c;
    let bytes = snapshot.export(&DirectMap, crc);
    crate::cell::close_parked(&snapshot);
    host.drop_snapshot(&snapshot);
    drop(snapshot);
    // One whose turn never fails.
    let mode = match saved {
        Saved::TurnFailed => b"resume",
        _ => mode,
    };
    let fresh = mode_cell(&mut host, terms, mode);
    go(&mut host, fresh);
    host.run(|_| false);
    let (ending, out) = ended(&host, fresh);
    assert_eq!(ending, Ending::Exit(0), "{out}");
    let expected = out.lines().last().unwrap_or_default().into();
    let loaded = Snapshot::from_bytes(bytes, crate::arch::user::MACHINE, crc).expect("valid");
    let prefilled = Host::accel_reprefilled();
    let given = binds(terms);
    let mut bound = Binds {
        accels: &given,
        ..Binds::default()
    };
    let id = host
        .resume_bound(loaded, Resume::Lazy, true, false, &mut bound)
        .unwrap_or_else(|_| panic!("load"));
    assert_eq!(bound.accel_refused, None);
    go(&mut host, id);
    host.run(|_| false);
    let (ending, out) = ended(&host, id);
    let out = out.lines().last().unwrap_or_default().into();
    assert!(host.tree().is_empty());
    let prefilled = Host::accel_reprefilled() - prefilled;
    ((ending, out), expected, sessions.remove(0), prefilled)
}

/// The fake under the label `chat`, on `terms`.
fn chat(terms: AccelTerms) -> Vec<AccelBind> {
    alloc::vec![AccelBind {
        label: b"chat".to_vec(),
        accel: ACCEL,
        rights: Rights::INFER,
        terms,
    }]
}

/// Spec `cell-hierarchy`, "Handles given by the host": the entry of an
/// accelerator bound as its cell loads counts as much as one granted to the
/// cell loaded.
fn an_entry_bound_at_load_counts_once() {
    let mut host = Host::new();
    let terms = AccelTerms {
        models: 1,
        budget: HANDLE,
    };
    host.register_accel(ACCEL, &[FAKE_MODEL], HANDLE)
        .expect("register the fake");
    let id = spawn(&mut host, "idle", &[]);
    while !host.asleep(id) {
        host.step();
    }
    let snapshot = host.suspend(id).expect("suspend");
    let crc = crate::arch::mem::crc32c;
    let bytes = snapshot.export(&DirectMap, crc);
    host.drop_snapshot(&snapshot);
    drop(snapshot);
    let given = chat(terms);
    let counted = [&given[..], &[]].map(|accels| {
        let machine = crate::arch::user::MACHINE;
        let loaded = Snapshot::from_bytes(bytes.clone(), machine, crc).expect("valid");
        let mut bound = Binds {
            accels,
            ..Binds::default()
        };
        let id = host
            .resume_bound(loaded, Resume::Eager, true, false, &mut bound)
            .unwrap_or_else(|_| panic!("load"));
        if accels.is_empty() {
            host.grant_accel(id, ACCEL, Rights::INFER, terms, b"chat")
                .expect("a handle");
        }
        // Its tables are its own by now.
        assert!(host.write_file(id, b"/its", b""));
        let counted = host.charged_heap(id).expect("live");
        assert!(host.kill(id));
        counted
    });
    assert_eq!(counted[0], counted[1]);
}

/// Spec `accelerators`, "Saved and loaded across a restart": a cell
/// loaded from its snapshot's bytes with its accelerator bound resumes
/// its session from the KV the snapshot kept, nothing prefilled again,
/// and goes on as a cell never saved does; its KV range never reaches it.
fn loaded_sessions_resume_without_prefill() {
    if crate::wire::options().accel.is_none() {
        arch::console::BootConsole.write_bytes(b"(no accelerator broker: not run) ");
        return;
    }
    let (loaded, expected, session, prefilled) =
        save_and_load(Saved::Waiting, &[FAKE_MODEL], &chat);
    assert!(!session.kv.is_empty(), "the KV is in the snapshot's pages");
    assert!(session.turns.is_empty() && session.answers.is_empty());
    assert!(expected.starts_with("tokens "), "{expected}");
    assert_eq!(loaded, (Ending::Exit(0), expected));
    assert_eq!(prefilled, 0, "nothing prefilled again");
}

/// Format version 17: a turn the kernel had not answered when the cell was
/// saved, and an answer the cell had not read, come back with the cell
/// loaded from bytes: the turn is answered, the answer read, as a cell
/// never saved has them.
fn turns_queued_at_capture_come_back_after_a_load() {
    if crate::wire::options().accel.is_none() {
        arch::console::BootConsole.write_bytes(b"(no accelerator broker: not run) ");
        return;
    }
    let (loaded, expected, session, prefilled) =
        save_and_load(Saved::TurnQueued, &[FAKE_MODEL], &chat);
    assert_eq!((session.turns.len(), session.answers.len()), (1, 0));
    assert!(expected.starts_with("tokens "), "{expected}");
    assert_eq!(loaded, (Ending::Exit(0), expected));
    assert_eq!(prefilled, 0, "nothing prefilled again");
    let (loaded, expected, session, _) = save_and_load(Saved::AnswerQueued, &[FAKE_MODEL], &chat);
    assert_eq!((session.turns.len(), session.answers.len()), (0, 1));
    assert_eq!(loaded, (Ending::Exit(0), expected));
}

/// Spec `accelerators`, "Saved after a failed turn": a turn that failed,
/// or whose answer had not come, is in no snapshot, and the loaded cell
/// that sends it again gets the tokens of a cell whose turn never failed.
fn a_failed_turn_leaves_nothing() {
    if crate::wire::options().accel.is_none() {
        arch::console::BootConsole.write_bytes(b"(no accelerator broker: not run) ");
        return;
    }
    for (saved, answers) in [(Saved::TurnFailed, 0), (Saved::TurnInFlight, 1)] {
        let (loaded, expected, session, _) = save_and_load(saved, &[FAKE_MODEL], &chat);
        assert_eq!((session.turns.len(), session.answers.len()), (0, answers));
        assert!(expected.starts_with("tokens "), "{expected}");
        assert_eq!(loaded, (Ending::Exit(0), expected));
        assert_eq!(session.tokens.len(), 4096, "the context before the turn");
    }
}

/// Spec `accelerators`, "More than an answer carries": such a turn fails
/// in its place and leaves nothing, and the longest answer arrives whole.
fn an_answer_no_message_carries_is_refused() {
    if no_broker() {
        return;
    }
    let (mut host, terms) = roomy_host();
    let id = mode_cell(&mut host, copied(terms), b"most");
    // An answer that never comes is a failure, not a hang.
    host.run_until(now_ns() + 30_000_000_000, |_| false);
    assert_eq!(last_line(&host, id), "most 16383");
    assert!(host.tree().is_empty());
}

/// A cell forked while its turn is in flight, and the turn then fails:
/// neither keeps its tokens, and the turn each sends next gives the
/// tokens of a cell whose turn never failed.
fn a_copy_of_a_failing_turn_goes_on() {
    if crate::wire::options().accel.is_none() {
        arch::console::BootConsole.write_bytes(b"(no accelerator broker: not run) ");
        return;
    }
    let (mut host, terms) = fake_host();
    let terms = AccelTerms {
        budget: AccelBudget {
            sessions: 2,
            mem: OVER_MEM,
            ..terms.budget
        },
        ..terms
    };
    let source = mode_cell(&mut host, terms, b"refused");
    let alone = waiting_cell(&mut host, terms);
    while host.output(source) != Some(b"ready\n") {
        host.step();
    }
    Host::hold_accel_replies(true);
    pass(&mut host);
    let copy = host.fork(source, 1).expect("fork")[0];
    Host::hold_accel_replies(false);
    // The copy's output starts at the fork.
    let failed = b"failed 122\nfailed 122\n".as_slice();
    host.run(|h| {
        let mut all = [source, copy].into_iter();
        all.all(|id| h.output(id).is_some_and(|o| o.ends_with(failed)))
    });
    let [source, copy] = [source, copy].map(|id| {
        let snapshot = host.suspend(id).expect("suspend");
        let kept = snapshot.handles().sessions[0].tokens.len();
        assert_eq!(kept, 4096, "the context before the turns that failed");
        host.resume(snapshot, Resume::Lazy, true, false)
            .unwrap_or_else(|_| panic!("resume"))
    });
    for id in [source, copy, alone] {
        go(&mut host, id);
    }
    host.run(|_| false);
    let last = |id| {
        let (ending, out) = ended(&host, id);
        assert_eq!(ending, Ending::Exit(0), "{out}");
        String::from(out.lines().last().unwrap_or_default())
    };
    let expected = last(alone);
    assert!(expected.starts_with("tokens "), "{expected}");
    assert_eq!((last(source), last(copy)), (expected.clone(), expected));
    assert!(host.tree().is_empty());
}

/// Spec `snapshots`, "Forged session": loaded with no accelerator bound,
/// a cell's session reads as closed: its turn fails, and the broker is
/// asked nothing.
fn loaded_sessions_need_a_binding() {
    if crate::wire::options().accel.is_none() {
        arch::console::BootConsole.write_bytes(b"(no accelerator broker: not run) ");
        return;
    }
    let ((ending, _), _, session, prefilled) =
        save_and_load(Saved::Waiting, &[FAKE_MODEL], &|_| Vec::new());
    assert!(!session.kv.is_empty());
    assert_ne!(ending, Ending::Exit(0), "its session is closed");
    assert_eq!(prefilled, 0);
}

/// A host with the fake registered, and the terms of a handle for one
/// session of `accel resume`.
fn fake_host() -> (Host, AccelTerms) {
    let mut host = Host::new();
    let budget = AccelBudget {
        mem: 64 << 20,
        kv_host: 0,
        time: 0,
        sessions: 16,
    };
    host.register_accel(ACCEL, &[FAKE_MODEL], budget)
        .expect("register the fake");
    let terms = AccelTerms {
        models: 1,
        budget: AccelBudget {
            mem: 1 << 20,
            ..HANDLE
        },
    };
    (host, terms)
}

/// Time for the kernel to take the turns waiting and send them.
fn pass(host: &mut Host) {
    host.run_until(now_ns() + 50_000_000, |_| false);
}

/// Spec `control-plane`, "What cells use": the row of a cell says its model
/// sessions and the tokens of their contexts, another cell's has none.
fn a_row_says_the_sessions_of_a_cell() {
    if crate::wire::options().accel.is_none() {
        arch::console::BootConsole.write_bytes(b"(no accelerator broker: not run) ");
        return;
    }
    let (mut host, terms) = fake_host();
    let idle = spawn(&mut host, "idle", &[]);
    let id = waiting_cell(&mut host, terms);
    host.run(|h| h.output(id) == Some(b"ready\n"));
    let of = |host: &mut Host, id| {
        let open = super::usage::row(host, id).open.expect("it runs");
        (open.sessions, open.tokens)
    };
    let (sessions, tokens) = of(&mut host, id);
    assert_eq!(sessions, 1);
    assert!(tokens.is_some_and(|t| t > 0), "{tokens:?}");
    assert_eq!(of(&mut host, idle), (0, Some(0)));
    for id in [id, idle] {
        assert!(host.kill(id));
    }
}

/// A cell ends with a turn in flight at the broker, and a cell of another
/// domain opens its session before the answer comes, on the end number the
/// first one left. The late answer does not reach it: it reads what a cell
/// alone reads.
fn a_late_answer_reaches_no_other_session() {
    if crate::wire::options().accel.is_none() {
        arch::console::BootConsole.write_bytes(b"(no accelerator broker: not run) ");
        return;
    }
    let (mut host, terms) = fake_host();
    let first = waiting_cell(&mut host, terms);
    host.run(|h| h.output(first) == Some(b"ready\n"));
    // Its next turn is sent, its answer not read.
    Host::hold_accel_turns(true);
    go(&mut host, first);
    pass(&mut host);
    Host::hold_accel_replies(true);
    Host::hold_accel_turns(false);
    pass(&mut host);
    assert!(host.kill(first));
    pass(&mut host);
    let second = waiting_cell(&mut host, terms);
    pass(&mut host);
    Host::hold_accel_replies(false);
    go(&mut host, second);
    host.run(|_| false);
    let (ending, out) = ended(&host, second);
    assert_eq!(ending, Ending::Exit(0), "{out}");
    let alone = waiting_cell(&mut host, terms);
    go(&mut host, alone);
    host.run(|_| false);
    assert_eq!(ended(&host, alone), (Ending::Exit(0), out));
    assert!(host.tree().is_empty());
}

/// A cell in `mode` ends with its last turn in flight at the broker, and
/// before the kernel looks at the link again a cell of another domain
/// opens its session, on the end number the first one left, and sends no
/// turn yet: that cell (`accel opened`). The replies are still held.
fn opened_after_an_ended(host: &mut Host, terms: AccelTerms, mode: &[u8]) -> u32 {
    let first = mode_cell(host, terms, mode);
    host.run(|h| h.output(first) == Some(b"ready\n"));
    Host::hold_accel_turns(true);
    go(host, first);
    pass(host);
    Host::hold_accel_replies(true);
    Host::hold_accel_turns(false);
    pass(host);
    Host::hold_accel_link(true);
    assert!(host.kill(first));
    let second = mode_cell(host, terms, b"opened");
    host.run(|h| h.output(second) == Some(b"open\n"));
    Host::hold_accel_link(false);
    pass(host);
    second
}

/// What an `accel opened` cell prints when no other cell is there.
fn opened_alone(host: &mut Host, terms: AccelTerms) -> String {
    let alone = mode_cell(host, terms, b"opened");
    go(host, alone);
    host.run(|_| false);
    let (ending, out) = ended(host, alone);
    assert_eq!(ending, Ending::Exit(0), "{out}");
    out
}

/// Whatever the broker still owed an ended session (tokens, the count of
/// an append, a failure) reaches neither the session of another domain
/// that has its end number and sent no turn yet, nor that one's copy.
fn late_replies_miss_a_session_not_used_yet() {
    if crate::wire::options().accel.is_none() {
        arch::console::BootConsole.write_bytes(b"(no accelerator broker: not run) ");
        return;
    }
    let (mut host, mut terms) = fake_host();
    (terms.budget.sessions, terms.budget.mem) = (2, OVER_MEM);
    let expected = opened_alone(&mut host, terms);
    for mode in [b"resume".as_slice(), b"append", b"over"] {
        let second = opened_after_an_ended(&mut host, terms, mode);
        let copy = host.fork(second, 1).expect("fork")[0];
        Host::hold_accel_replies(false);
        pass(&mut host);
        go(&mut host, second);
        go(&mut host, copy);
        host.run(|_| false);
        assert_eq!(ended(&host, second), (Ending::Exit(0), expected.clone()));
        let after = expected.strip_prefix("open\n").expect("open first");
        assert_eq!(ended(&host, copy), (Ending::Exit(0), after.into()));
    }
    assert!(host.tree().is_empty());
}

/// The snapshot of a cell whose session sent no turn yet holds nothing of
/// the ended session of another domain that had its end number; resumed,
/// the cell reads what a cell alone reads.
fn a_session_not_used_yet_is_saved_empty() {
    if crate::wire::options().accel.is_none() {
        arch::console::BootConsole.write_bytes(b"(no accelerator broker: not run) ");
        return;
    }
    let (mut host, terms) = fake_host();
    let expected = opened_alone(&mut host, terms);
    let second = opened_after_an_ended(&mut host, terms, b"resume");
    Host::hold_accel_replies(false);
    pass(&mut host);
    let snapshot = host.suspend(second).expect("suspend");
    let kept: Vec<usize> = snapshot
        .handles()
        .sessions
        .iter()
        .map(|s| s.tokens.len())
        .collect();
    assert!(kept.is_empty(), "sessions of {kept:?} tokens saved");
    let resumed = host
        .resume(snapshot, Resume::Lazy, true, false)
        .expect("resume");
    go(&mut host, resumed);
    host.run(|_| false);
    let after = expected.strip_prefix("open\n").expect("open first");
    assert_eq!(ended(&host, resumed), (Ending::Exit(0), after.into()));
    assert!(host.tree().is_empty());
}

/// A cell ends while the broker makes its session: the session is closed
/// there once it is made, while another cell keeps the connection open.
fn a_session_made_too_late_is_closed() {
    if crate::wire::options().accel.is_none() {
        arch::console::BootConsole.write_bytes(b"(no accelerator broker: not run) ");
        return;
    }
    let (mut host, terms) = fake_host();
    let settle = |host: &mut Host| {
        while !Host::accel_settled() {
            host.step();
        }
    };
    let keeper = waiting_cell(&mut host, terms);
    host.run(|h| h.output(keeper) == Some(b"ready\n"));
    settle(&mut host);
    let made = Host::accel_sessions_made();
    Host::hold_accel_replies(true);
    let cell = waiting_cell(&mut host, terms);
    pass(&mut host);
    assert!(host.kill(cell));
    pass(&mut host);
    Host::hold_accel_replies(false);
    settle(&mut host);
    assert_eq!(Host::accel_sessions_made(), made, "only the other cell's");
    go(&mut host, keeper);
    host.run(|_| false);
    assert_eq!(ended(&host, keeper).0, Ending::Exit(0));
    assert!(host.tree().is_empty());
}

/// Spec `accelerators`, "Another model": a cell loaded with its label
/// bound to a handle on another model prefills its session again from
/// its token ids, importing no KV block, and goes on. If the model refuses
/// them, as a hosted one does with tokens that are not bytes, the cell's
/// turn fails, and so does the one it sends after: none is answered
/// without its context.
fn another_model_prefills_a_loaded_session_again() {
    let Some((hosted, _)) = hosted_model().filter(|_| crate::wire::options().accel.is_some())
    else {
        arch::console::BootConsole.write_bytes(b"(no hosted model: not run) ");
        return;
    };
    let other = |terms: AccelTerms| {
        chat(AccelTerms {
            models: 0b10,
            ..terms
        })
    };
    let ((ending, out), _, session, prefilled) =
        save_and_load(Saved::WaitingBytes, &[FAKE_MODEL, hosted], &other);
    assert_eq!(ending, Ending::Exit(0), "{out}");
    assert!(out.starts_with("tokens "), "{out}");
    assert_eq!(
        prefilled,
        session.tokens.len() as u64,
        "every token prefilled"
    );
    let ((ending, out), ..) = save_and_load(Saved::WaitingAgain, &[FAKE_MODEL, hosted], &other);
    assert_eq!(ending, Ending::Exit(1), "{out}");
    assert!(out.contains("eight tokens"), "{out}");
}

/// The frames of `snapshot`'s KV range, in order; `None` for a page it
/// holds as bytes rather than as a frame it refers to.
fn kv_frames(snapshot: &Snapshot) -> Vec<Option<u64>> {
    (0..snapshot.pages())
        .map(|i| snapshot.page(i))
        .filter(|p| (rhizo_cell::KV_BASE..rhizo_cell::KV_END).contains(&p.virt))
        .map(|p| match p.data {
            rhizo_snapshot::Data::Frame(phys) => Some(phys),
            rhizo_snapshot::Data::Bytes(_) => None,
        })
        .collect()
}

/// A host with the fake registered, and `n` cells of `accel resume` with
/// a handle each that may keep 1 MiB of KV, run until their sessions
/// hold the context they wait with.
fn kv_cells<const N: usize>(host: &mut Host) -> [u32; N] {
    let budget = AccelBudget {
        mem: 64 << 20,
        kv_host: 64 << 20,
        time: 0,
        sessions: 16,
    };
    host.register_accel(ACCEL, &[FAKE_MODEL], budget)
        .expect("register the fake");
    let terms = AccelTerms {
        models: 1,
        budget: AccelBudget {
            mem: 1 << 20,
            kv_host: 1 << 20,
            sessions: 4,
            ..HANDLE
        },
    };
    let cells = [0; N].map(|_| waiting_cell(host, terms));
    host.run(|h| cells.iter().all(|&id| h.output(id) == Some(b"ready\n")));
    cells
}

/// Suspends `cells`, once the broker made every session (task 2.3).
fn suspend_all<const N: usize>(host: &mut Host, cells: [u32; N]) -> [Snapshot; N] {
    while !Host::accel_settled() {
        host.step();
    }
    cells.map(|id| host.suspend(id).expect("suspend"))
}

/// Drops suspended `snapshots`, their sessions closed.
fn drop_all(host: &mut Host, snapshots: impl IntoIterator<Item = Snapshot>) {
    for snapshot in snapshots {
        crate::cell::close_parked(&snapshot);
        host.drop_snapshot(&snapshot);
    }
}

/// Spec `accelerators`, "Suspended forks share their KV" (task 2.3,
/// design D7): a cell with a session, forked into two copies of its
/// domain, then the three suspended. Their snapshots refer to the same KV
/// frames, which the kernel keeps once; a copy resumed from its own goes
/// on without prefill, and once every snapshot is gone the kernel keeps no
/// KV frame.
fn kv_frames_shared_within_a_domain() {
    if crate::wire::options().accel.is_none() {
        arch::console::BootConsole.write_bytes(b"(no accelerator broker: not run) ");
        return;
    }
    let kept = Host::kv_kept_frames();
    let mut host = Host::new();
    let [source] = kv_cells(&mut host);
    let copies = host.fork(source, 2).expect("fork");
    assert!(
        copies
            .iter()
            .all(|&c| host.domain(c) == host.domain(source))
    );
    let [a, b, c] = suspend_all(&mut host, [source, copies[0], copies[1]]);
    let frames = [&a, &b, &c].map(kv_frames);
    assert!(!frames[0].is_empty(), "the KV is in the snapshot's pages");
    assert!(frames[0].iter().all(Option::is_some), "{:x?}", frames[0]);
    assert_eq!(frames[1], frames[0], "one domain, the same frames");
    assert_eq!(frames[2], frames[0], "one domain, the same frames");
    assert_eq!(Host::kv_kept_frames(), kept + frames[0].len(), "kept once");
    // One of the copies goes on from the shared KV, nothing prefilled.
    Host::evict_accel_sessions();
    let prefilled = Host::accel_reprefilled();
    let id = host
        .resume(c, Resume::Eager, true, false)
        .unwrap_or_else(|_| panic!("resume"));
    go(&mut host, id);
    host.run(|h| h.finished(id).is_some());
    let (ending, out) = ended(&host, id);
    assert_eq!(ending, Ending::Exit(0), "{out}");
    assert_eq!(
        Host::accel_reprefilled(),
        prefilled,
        "nothing prefilled again"
    );
    assert_eq!(Host::kv_kept_frames(), kept + frames[0].len(), "still held");
    drop_all(&mut host, [a, b]);
    assert_eq!(Host::kv_kept_frames(), kept, "freed with the last holder");
    assert!(host.tree().is_empty());
}

/// Spec `cell-hierarchy`, "Memory shared by forks": the KV frames that
/// suspended cells with a memory limit share count in full for each, and are
/// set aside for each but one until it goes. A cell resumed lazily lets go of
/// them at once, as it counts them no more.
fn kv_frames_shared_are_set_aside() {
    if crate::wire::options().accel.is_none() {
        arch::console::BootConsole.write_bytes(b"(no accelerator broker: not run) ");
        return;
    }
    let promised = || crate::memory::RESERVE.promised();
    let kept = Host::kv_kept_frames();
    let mut host = Host::new();
    let [source, alone] = kv_cells(&mut host);
    let limit = Quota {
        memory: 16 << 20,
        ..Quota::DEFAULT
    };
    assert!(host.set_quota(source, limit) && host.set_quota(alone, limit));
    let copies = host.fork(source, 2).expect("fork");
    let [a, b, c] = suspend_all(&mut host, [source, copies[0], copies[1]]);
    let kv = kv_frames(&a).len() as u64;
    assert_ne!(kv, 0);
    let lazily = |host: &mut Host, snapshot| {
        host.resume(snapshot, Resume::Lazy, true, false)
            .unwrap_or_else(|_| panic!("resume"))
    };
    let c = lazily(&mut host, c);
    let left = hierarchy::left(&mut host, None);
    assert_eq!(promised(), left + kv, "two hold them");
    drop_all(&mut host, [a]);
    assert_eq!(promised(), hierarchy::left(&mut host, None), "one");
    drop_all(&mut host, [b]);
    assert_eq!(promised(), hierarchy::left(&mut host, None), "none");
    assert_eq!(Host::kv_kept_frames(), kept, "freed with the last");

    let [snapshot] = suspend_all(&mut host, [alone]);
    assert_eq!(Host::kv_kept_frames() - kept, kv_frames(&snapshot).len());
    let alone = lazily(&mut host, snapshot);
    assert_eq!(Host::kv_kept_frames(), kept, "let go of at the resume");
    assert_eq!(promised(), hierarchy::left(&mut host, None), "resumed");
    assert!(host.kill(c) && host.kill(alone));
    assert_eq!(promised(), 0, "all of it back");
}

/// Spec `accelerators`, "Same prompt in two domains" (task 2.3, design
/// D7 and D9): two cells of different domains with the same context,
/// suspended. Each snapshot refers to KV frames of its own, none shared
/// with the other, and the kernel keeps both sets until they are dropped.
fn kv_frames_never_shared_across_domains() {
    if crate::wire::options().accel.is_none() {
        arch::console::BootConsole.write_bytes(b"(no accelerator broker: not run) ");
        return;
    }
    let kept = Host::kv_kept_frames();
    let mut host = Host::new();
    let cells = kv_cells::<2>(&mut host);
    assert_ne!(host.domain(cells[0]), host.domain(cells[1]), "two domains");
    let [a, b] = suspend_all(&mut host, cells);
    let frames = [&a, &b].map(kv_frames);
    assert!(!frames[0].is_empty(), "the KV is in the snapshot's pages");
    assert_eq!(frames[0].len(), frames[1].len(), "the same context");
    assert!(
        frames[0]
            .iter()
            .all(|f| f.is_some() && !frames[1].contains(f)),
        "{frames:x?}"
    );
    assert_eq!(Host::kv_kept_frames(), kept + 2 * frames[0].len());
    drop_all(&mut host, [a, b]);
    assert_eq!(Host::kv_kept_frames(), kept, "freed with their holders");
    assert!(host.tree().is_empty());
}

/// Whether the tests of lost sessions can run: with a broker.
fn no_broker() -> bool {
    let none = crate::wire::options().accel.is_none();
    if none {
        arch::console::BootConsole.write_bytes(b"(no accelerator broker: not run) ");
    }
    none
}

/// [`fake_host`]'s terms for a cell and copies of it.
fn copied(terms: AccelTerms) -> AccelTerms {
    AccelTerms {
        budget: AccelBudget {
            sessions: 5,
            ..terms.budget
        },
        ..terms
    }
}

/// An `accel` cell in `mode` whose session holds its context at the
/// broker, and that waits for its line.
fn with_context(host: &mut Host, terms: AccelTerms, mode: &[u8]) -> u32 {
    let id = mode_cell(host, copied(terms), mode);
    host.run(|h| h.output(id).is_some_and(|o| o.starts_with(b"ready\n")) && Host::accel_settled());
    id
}

/// The last line of a cell whose session was never lost.
fn never_lost(host: &mut Host, terms: AccelTerms) -> String {
    never_lost_as(host, terms, b"resume")
}

/// The same of a cell in `mode`.
fn never_lost_as(host: &mut Host, terms: AccelTerms, mode: &[u8]) -> String {
    let id = with_context(host, terms, mode);
    go(host, id);
    host.run(|_| false);
    last_line(host, id)
}

/// Cell `id` ended well: the last line it printed.
fn last_line(host: &Host, id: u32) -> String {
    let (ending, out) = ended(host, id);
    assert_eq!(ending, Ending::Exit(0), "{out}");
    out.lines().last().unwrap_or_default().into()
}

/// Each of `cells` goes on and answers `expected`.
fn all_go_on(host: &mut Host, cells: &[u32], expected: &str) {
    for &id in cells {
        go(host, id);
    }
    // A session nobody answers is a failure, not a hang.
    host.run_until(now_ns() + 30_000_000_000, |_| false);
    for &id in cells {
        assert_eq!(last_line(host, id), expected, "cell {id}");
    }
}

/// Spec `accelerators`, "A lost device's context": the connection breaks
/// between two turns. The session answers as one that was never lost, and
/// so does a copy made while the broker has nothing of it.
fn a_session_the_link_lost_goes_on() {
    if no_broker() {
        return;
    }
    let (mut host, terms) = fake_host();
    let expected = never_lost(&mut host, terms);
    let source = with_context(&mut host, terms, b"resume");
    Host::cut_accel_link();
    let copy = host.fork(source, 1).expect("fork")[0];
    all_go_on(&mut host, &[source, copy], &expected);
    assert!(host.tree().is_empty());
}

/// Spec `accelerators`, "A lost device's context": the broker lost the
/// session, and the kernel learns it from the turn that fails, or from the
/// copy it cannot make. The turn sent again, and the copy's first, are
/// answered as if nothing was lost.
fn a_session_the_broker_lost_goes_on() {
    if no_broker() {
        return;
    }
    let (mut host, terms) = fake_host();
    let expected = never_lost(&mut host, terms);
    let source = with_context(&mut host, terms, b"again");
    Host::drop_accel_sessions();
    let copy = host.fork(source, 1).expect("fork")[0];
    host.run(|_| Host::accel_settled());
    all_go_on(&mut host, &[source, copy], &expected);
    assert!(host.tree().is_empty());
}

/// An `accel again` cell whose session the broker made again, and whose
/// context is not back there yet: its replies are held from then on.
fn half_back(host: &mut Host, terms: AccelTerms) -> u32 {
    let id = with_context(host, terms, b"again");
    Host::evict_accel_sessions();
    host.run(|_| Host::accel_settled());
    let made = Host::accel_sessions_made();
    go(host, id);
    host.run(|_| Host::accel_sessions_made() > made);
    id
}

/// The connection breaks while a context is put back, with a turn waiting
/// behind it. The cell reads one failure, sends the turn again and is
/// answered.
fn a_turn_behind_a_lost_context_fails_once() {
    if no_broker() {
        return;
    }
    let (mut host, terms) = fake_host();
    let expected = never_lost(&mut host, terms);
    let id = half_back(&mut host, terms);
    Host::hold_accel_replies(true);
    pass(&mut host);
    Host::cut_accel_link();
    Host::hold_accel_replies(false);
    all_go_on(&mut host, &[id], &expected);
    assert!(host.tree().is_empty());
}

/// The broker loses the session again before its context is back: the turn
/// behind it fails, and does not go without its context.
fn a_context_refused_is_put_back_again() {
    if no_broker() {
        return;
    }
    let (mut host, terms) = fake_host();
    let expected = never_lost(&mut host, terms);
    let id = half_back(&mut host, terms);
    Host::drop_accel_sessions();
    all_go_on(&mut host, &[id], &expected);
    assert!(host.tree().is_empty());
}

/// Room for a context of 4,096 of the fake's tokens and its turns, but not
/// for the 16,000 more that the cell's `refused` and `over` ask for.
const OVER_MEM: u64 = 256 << 10;

/// [`fake_host`]'s, for contexts of some megabytes.
fn roomy_host() -> (Host, AccelTerms) {
    let (host, mut terms) = fake_host();
    terms.budget.mem = 8 << 20;
    (host, terms)
}

/// Spec `accelerators`, "A lost device's context", with more token ids than
/// one frame holds: the link is lost, or the cell is suspended without its
/// KV. The session goes on with its whole context.
fn a_context_past_one_frame_is_put_back() {
    if no_broker() {
        return;
    }
    let (mut host, terms) = roomy_host();
    let expected = never_lost_as(&mut host, terms, b"huge");
    let id = with_context(&mut host, terms, b"huge");
    Host::cut_accel_link();
    all_go_on(&mut host, &[id], &expected);

    let id = with_context(&mut host, terms, b"huge");
    let snapshot = host.suspend(id).expect("suspend");
    let session = &snapshot.handles().sessions[0];
    assert!(session.kv.is_empty(), "suspended with its KV");
    assert!(4 * session.tokens.len() > rhizo_accel::frame::MAX_PAYLOAD);
    let id = host
        .resume(snapshot, Resume::Eager, true, false)
        .unwrap_or_else(|_| panic!("resume"));
    all_go_on(&mut host, &[id], &expected);
    assert!(host.tree().is_empty());
}

/// The broker refuses a later part of a context on its way back: the turn
/// behind it fails, and the next one puts back what is missing, once.
fn a_context_refused_half_way_goes_on_from_there() {
    if no_broker() {
        return;
    }
    let (mut host, terms) = roomy_host();
    let expected = never_lost_as(&mut host, terms, b"parts");
    let id = with_context(&mut host, terms, b"parts");
    Host::cut_accel_link();
    Host::refuse_accel_part(true);
    let before = Host::accel_reprefilled();
    all_go_on(&mut host, &[id], &expected);
    assert!(!Host::refuse_accel_part(false), "no part was refused");
    let twice = Host::accel_reprefilled() - before;
    assert_eq!(twice, 9 * 4096, "tokens the broker took again");
    assert!(host.tree().is_empty());
}

/// A copy made before its source's context is back, and a copy of a copy
/// made while a turn is in flight, answer as their source does.
fn copies_of_a_session_on_its_way_go_on() {
    if no_broker() {
        return;
    }
    let (mut host, terms) = fake_host();
    let expected = never_lost(&mut host, terms);
    let source = half_back(&mut host, terms);
    Host::hold_accel_turns(true);
    let copy = host.fork(source, 1).expect("fork")[0];
    pass(&mut host);
    Host::hold_accel_turns(false);
    all_go_on(&mut host, &[source, copy], &expected);

    let source = mode_cell(&mut host, copied(terms), b"opened");
    host.run(|h| h.output(source) == Some(b"open\n"));
    // The connection of the cells before closes.
    pass(&mut host);
    go(&mut host, source);
    host.run(|_| Host::accel_sessions_made() > 0);
    Host::hold_accel_replies(true);
    pass(&mut host);
    let copy = host.fork(source, 1).expect("fork")[0];
    let second = host.fork(copy, 1).expect("fork")[0];
    Host::hold_accel_replies(false);
    all_go_on(&mut host, &[source, copy, second], &expected);
    assert!(host.tree().is_empty());
}

/// Spec `accelerators`, "Copied without its context": the broker refuses
/// the copy of a session that it holds. The copy opens one of its own, with
/// its context.
fn a_copy_the_broker_refused_goes_on() {
    if no_broker() {
        return;
    }
    let (mut host, terms) = fake_host();
    let expected = never_lost(&mut host, terms);
    let source = with_context(&mut host, terms, b"resume");
    let made = Host::accel_sessions_made();
    Host::refuse_accel_forks(true);
    let copy = host.fork(source, 1).expect("fork")[0];
    host.run(|_| Host::accel_settled());
    Host::refuse_accel_forks(false);
    assert_eq!(Host::accel_sessions_made(), made, "the copy was refused");
    all_go_on(&mut host, &[source, copy], &expected);
    assert!(host.tree().is_empty());
}

/// Task 1.6 of `broker-provider-calls`: the turns of two domains are in
/// flight and the broker answers the last one first. Each cell reads its
/// own answer.
fn answers_in_another_order_reach_their_sessions() {
    if no_broker() {
        return;
    }
    let (mut host, terms) = fake_host();
    let modes: [&[u8]; 2] = [b"resume", b"bytes"];
    let alone = modes.map(|mode| {
        let id = with_context(&mut host, terms, mode);
        go(&mut host, id);
        host.run(|_| false);
        last_line(&host, id)
    });
    assert_ne!(alone[0], alone[1]);
    let cells = modes.map(|mode| with_context(&mut host, terms, mode));
    Host::reverse_accel_replies(2);
    for id in cells {
        go(&mut host, id);
    }
    host.run_until(now_ns() + 30_000_000_000, |_| false);
    assert!(Host::accel_replies_reversed(), "in their order");
    assert_eq!(cells.map(|id| last_line(&host, id)), alone);
    assert!(host.tree().is_empty());
}

/// Spec `accelerators`, "Closed while its provider thinks": a cell ends
/// with its turn in flight and the close is answered first. The late answer
/// reaches nobody, and neither side has anything left.
fn a_close_answered_before_its_turn_owes_nothing() {
    if no_broker() {
        return;
    }
    let (mut host, terms) = fake_host();
    let expected = never_lost(&mut host, terms);
    // It keeps the connection, whose sessions are counted.
    let other = with_context(&mut host, terms, b"resume");
    let made = Host::accel_sessions_made();
    let id = with_context(&mut host, terms, b"resume");
    assert_eq!(Host::accel_sessions_made(), made + 1);
    // Its turn, then its close.
    Host::reverse_accel_replies(2);
    let sent = Host::accel_sent();
    go(&mut host, id);
    host.run(|_| Host::accel_sent() > sent);
    assert!(host.kill(id));
    host.run_until(now_ns() + 30_000_000_000, |_| Host::accel_settled());
    assert!(Host::accel_replies_reversed(), "in their order");
    assert!(Host::accel_settled(), "the broker is owed something");
    assert_eq!(Host::accel_sessions_made(), made, "a session is left");
    all_go_on(&mut host, &[other], &expected);
    assert!(host.tree().is_empty());
}

/// A cell is suspended while its context is put back: at once, and it goes
/// on once resumed.
fn a_context_on_its_way_holds_no_suspend() {
    if no_broker() {
        return;
    }
    let (mut host, terms) = fake_host();
    let expected = never_lost(&mut host, terms);
    let id = half_back(&mut host, terms);
    Host::hold_accel_turns(true);
    pass(&mut host);
    let start = now_ns();
    let snapshot = host.suspend(id);
    let took = now_ns() - start;
    Host::hold_accel_turns(false);
    let id = host
        .resume(snapshot.expect("suspend"), Resume::Lazy, true, false)
        .expect("resume");
    host.run_until(now_ns() + 30_000_000_000, |_| false);
    // A save waits 5 s for what the broker owes.
    assert!(took < 2_500_000_000, "suspended in {took} ns");
    assert_eq!(last_line(&host, id), expected);
    assert!(host.tree().is_empty());
}

/// Spec `accelerators`, "A failed turn leaves nothing": a session lost by
/// the broker whose token ids the cell's memory could not hold has nothing
/// to put back. Its turns fail with `EIO`; none is answered without its
/// context.
fn a_context_not_kept_fails_every_turn() {
    if no_broker() {
        return;
    }
    let (mut host, terms) = fake_host();
    let id = with_context(&mut host, terms, b"again");
    let quota = rhizo_cell::quota::Quota {
        memory: FRAME_SIZE,
        ..rhizo_cell::quota::Quota::DEFAULT
    };
    assert!(host.set_limits(id, quota, 1), "a budget");
    Host::hold_accel_turns(true);
    go(&mut host, id);
    pass(&mut host);
    Host::cut_accel_link();
    Host::hold_accel_turns(false);
    host.run_until(now_ns() + 30_000_000_000, |_| false);
    let (ending, out) = ended(&host, id);
    assert_eq!(ending, Ending::Exit(1), "{out}");
    assert!(out.contains("eight tokens"), "{out}");
    assert!(host.tree().is_empty());
}

/// A cell ends while its opening waits for an address: the request it
/// leaves does not have the card polled every millisecond until one comes.
fn a_request_of_nobody_waits_quietly() {
    if no_broker() {
        return;
    }
    let (mut host, terms) = fake_host();
    host.wait_unwatched();
    let [id, idle] = [0; 2].map(|_| mode_cell(&mut host, terms, b"opened"));
    host.run(|h| [id, idle].iter().all(|&i| h.output(i) == Some(b"open\n")));
    pass(&mut host);
    Host::hold_address(true);
    go(&mut host, id);
    pass(&mut host);
    assert!(host.kill(id));
    pass(&mut host);
    let polls = Host::accel_polls();
    host.run_until(now_ns() + 500_000_000, |_| false);
    let polls = Host::accel_polls() - polls;
    Host::hold_address(false);
    assert!(polls < 50, "{polls} polls in 500 ms");
    assert!(host.kill(idle));
    host.run(|_| false);
    assert!(host.tree().is_empty());
}
