//! Sockets and pipes (spec `networking`).

use super::*;
use rhizo_cap::Actor;
use rhizo_cell::quota::Quota;

/// This area's tests, in execution order.
pub(super) const ALL: &[TestCase] = &[
    ktest_case!(sockets_and_pipes_behave_as_on_linux),
    ktest_case!(cells_talk_over_loopback),
    ktest_case!(separate_loopback_networks),
    ktest_case!(networks_follow_the_tree_while_cells_end),
    ktest_case!(a_waiting_cell_uses_no_cpu),
    ktest_case!(only_the_cells_waiting_on_a_socket_wake),
    ktest_case!(a_cell_taken_before_it_was_queued_counts),
    ktest_case!(latencies_count_from_the_first_idle_moment),
    ktest_case!(sockets_across_suspend_and_resume),
    ktest_case!(loaded_copies_take_no_connection),
    ktest_case!(a_loaded_copy_takes_no_connection_through_the_card),
    ktest_case!(a_discarded_snapshot_closes_its_connections),
    ktest_case!(a_suspended_cell_that_ends_gives_back_its_network),
    ktest_case!(loopback_connection_across_suspend_of_one_end),
    ktest_case!(a_connection_to_the_host_survives_suspend),
    ktest_case!(connections_of_a_template_reset_in_its_cells),
    ktest_case!(a_blocked_cell_survives_suspend),
    ktest_case!(forked_servers_in_their_network),
    ktest_case!(a_fork_of_a_waiting_server_serves),
    ktest_case!(pipes_and_sockets_of_a_fork),
    ktest_case!(a_cell_reaches_the_host, 31),
    ktest_case!(a_silent_connection_outlasts_the_timeout_and_reconnects_at_once),
    ktest_case!(a_connection_nobody_answers_times_out),
    ktest_case!(limits_hold_beside_connections_closed_later),
    ktest_case!(limits_hold_beside_connections_closed_before),
    ktest_case!(files_fill_a_limit_beside_closing_connections),
    ktest_case!(closing_connections_of_an_ended_child_give_way),
    ktest_case!(closing_connections_stay_within_a_domains_sockets),
    ktest_case!(the_card_takes_only_memory_the_kernel_has),
    ktest_case!(egress_levels_against_the_echo_server),
    ktest_case!(an_opening_of_the_floor_is_the_cells_own),
    ktest_case!(a_loaded_file_opens_nothing),
    ktest_case!(ports_of_other_domains_do_not_show),
];

const MIB: u64 = 1 << 20;

/// What the cell of [`closer`] is limited to: its sockets count 25 MiB.
const CLOSER_MIB: u64 = 40;

/// A cell that opens 100 connections to the echo server and closes them,
/// and once told takes memory, as pages or with `how` `write` as a file;
/// and the cell for as long as which the server's sides stay open. `None`
/// without a card, said so.
fn closer(host: &mut Host, how: &[u8]) -> Option<(u32, u32)> {
    let Some((ip, port)) = crate::wire::options().echo else {
        arch::console::BootConsole.write_bytes(b"(no network card and echo server: not run) ");
        return None;
    };
    assert!(
        host.wire_address(10_000_000_000).is_some(),
        "the card gets an address"
    );
    let ip = alloc::format!("{}.{}.{}.{}", ip[0], ip[1], ip[2], ip[3]);
    let port = alloc::format!("{port}");
    // Tests of other VMs share the server.
    let tag = alloc::format!("{}", crate::cell::now_ns());
    let mut hog = |role: &[u8]| {
        let args = [role, port.as_bytes(), ip.as_bytes(), tag.as_bytes(), how];
        let id = spawn(host, "hog", &args);
        assert!(host.set_egress(id, crate::wire::echo_egress()));
        id
    };
    let (keeper, closer) = (hog(b"keeps"), hog(b"closes"));
    until(host, keeper, b"keeps\n");
    Some((closer, keeper))
}

/// Ends the cells, and with the last, the keeper, the server's sides: no
/// connection is left for the tests that follow.
fn end(mut host: Host, ids: &[u32]) {
    for &id in ids {
        assert!(host.kill(id));
    }
    let limit = crate::cell::now_ns() + 5_000_000_000;
    while crate::cell::wire_sockets() > 0 {
        assert!(crate::cell::now_ns() < limit, "connections are left");
        host.step();
    }
}

/// Steps the host until cell `id` printed `said`.
fn until(host: &mut Host, id: u32, said: &[u8]) {
    while host.output(id) != Some(said) {
        assert!(host.finished(id).is_none(), "{:?}", ended(host, id));
        host.step();
    }
}

fn mib(n: u64) -> Quota {
    Quota {
        memory: n * MIB,
        ..Quota::DEFAULT
    }
}

/// Has cell `id`, limited to `limit` MiB, take memory until refused, which
/// is once it has all of its limit.
fn takes_its_limit(host: &mut Host, id: u32, limit: u64, said: &[u8]) {
    assert!(host.write_file(id, b"/go", b""));
    until(host, id, said);
    let charged = host.charged_frames(id).expect("still live") * FRAME_SIZE;
    // `mmap` takes 1 MiB at a time, then `brk` 64 KiB.
    assert!(
        charged > limit * MIB - (128 << 10),
        "{charged} of {limit} MiB"
    );
}

/// All the memory cells may take is set aside for two of them; one closes
/// 100 connections whose peers do not, which its limit no longer counts.
/// Both still get all of theirs, and the kernel keeps running.
fn limits_hold_beside_connections_closed_later() {
    limits_beside_closing_connections(true, b"hold");
}

/// As [`limits_hold_beside_connections_closed_later`], with the connections
/// closed before the limits are set.
fn limits_hold_beside_connections_closed_before() {
    limits_beside_closing_connections(false, b"hold");
}

/// As [`limits_hold_beside_connections_closed_later`], with a file for the
/// memory of each: it is in the kernel's heap, which must not run out.
fn files_fill_a_limit_beside_closing_connections() {
    limits_beside_closing_connections(true, b"write");
}

fn limits_beside_closing_connections(limits_first: bool, how: &[u8]) {
    let mut host = Host::new();
    let Some((closer, keeper)) = closer(&mut host, how) else {
        return;
    };
    let other = spawn(&mut host, "hog", &[b"wait", how]);
    // The connections that stay keep some 2 MiB from limits set later.
    let rest = memory::free_for_cells() * FRAME_SIZE / MIB - CLOSER_MIB - 3;
    if !limits_first {
        until(&mut host, closer, b"closed\n");
    }
    assert!(host.set_quota(closer, mib(CLOSER_MIB)), "room for one");
    assert!(host.set_quota(other, mib(rest)), "room for the other");
    until(&mut host, closer, b"closed\n");
    takes_its_limit(&mut host, other, rest, b"exhausted\n");
    takes_its_limit(&mut host, closer, CLOSER_MIB, b"closed\nexhausted\n");
    end(host, &[closer, other, keeper]);
}

/// As [`limits_hold_beside_connections_closed_later`], with a child that ended:
/// its limit is its parent's again while its connections still close.
fn closing_connections_of_an_ended_child_give_way() {
    let mut host = Host::new();
    let Some((child, keeper)) = closer(&mut host, b"hold") else {
        return;
    };
    let parent = spawn(&mut host, "idle", &[]);
    assert!(host.set_egress(parent, crate::wire::echo_egress()));
    let other = spawn(&mut host, "hog", &[b"wait", b"hold"]);
    let rest = memory::free_for_cells() * FRAME_SIZE / MIB - CLOSER_MIB - 3;
    assert!(host.set_limits(parent, mib(CLOSER_MIB + 2), 1));
    let mut spec = host.tree().spec(child).expect("live");
    (spec.limits.memory, spec.limits.sockets) = (CLOSER_MIB * MIB, 120);
    spec.limits.cells = 0;
    host.place(child, parent, spec, 0).expect("placed");
    assert!(host.set_quota(other, mib(rest)), "room for the other");
    until(&mut host, child, b"closed\n");
    assert!(host.kill(child));
    takes_its_limit(&mut host, other, rest, b"exhausted\n");
    end(host, &[parent, other, keeper]);
}

/// A cell with connections closing gives a child most of its sockets: the
/// two together keep within what the cell was given.
fn closing_connections_stay_within_a_domains_sockets() {
    let mut host = Host::new();
    let Some((parent, keeper)) = closer(&mut host, b"hold") else {
        return;
    };
    let limits = Quota {
        sockets: 110,
        ..mib(CLOSER_MIB)
    };
    assert!(host.set_limits(parent, limits, 1));
    until(&mut host, parent, b"closed\n");
    let child = spawn(&mut host, "idle", &[]);
    let mut spec = host.tree().spec(child).expect("live");
    (spec.limits.memory, spec.limits.sockets) = (2 * MIB, 90);
    spec.limits.cells = 0;
    host.place(child, parent, spec, 0).expect("placed");
    let closing = crate::cell::wire_sockets() - 1; // not the keeper's
    assert!(closing <= 20, "{closing} beside a child's 90, of 110");
    end(host, &[child, parent, keeper]);
}

/// A cell without a memory limit makes 250 sockets, takes all the memory
/// it can, and then connects them, or sends a first datagram on each: the
/// buffers of the card are refused (`ENOMEM`), the next cell runs, and every
/// frame comes back. Not run without a card.
fn the_card_takes_only_memory_the_kernel_has() {
    if crate::wire::options().echo.is_none() {
        arch::console::BootConsole.write_bytes(b"(no network card and echo server: not run) ");
        return;
    }
    let before = memory_balance();
    for how in [&b"connects"[..], b"datagrams"] {
        let mut host = Host::new();
        assert!(
            host.wire_address(10_000_000_000).is_some(),
            "the card gets an address"
        );
        let hog = spawn(&mut host, "hog", &[how]);
        assert!(host.set_egress(hog, rhizo_cap::Egress::Full));
        while !host
            .output(hog)
            .is_some_and(|o| o.ends_with(b"exhausted\n"))
        {
            assert_eq!(host.finished(hog).map(|f| &f.output), None, "it ended");
            host.step();
        }
        assert_eq!(host.output(hog), Some(&b"reached 0\nexhausted\n"[..]));
        assert!(host.kill(hog));
        let hello = spawn(&mut host, "hello", &[]);
        host.run(|_| false);
        assert_eq!(
            ended(&host, hello),
            (Ending::Exit(0), "hello from a cell\n".into())
        );
    }
    assert_eq!(memory_balance(), before, "every frame came back");
}

/// `ADDR:PORT` of `at`.
pub(super) fn endpoint((ip, port): ([u8; 4], u16)) -> alloc::string::String {
    alloc::format!("{}.{}.{}.{}:{port}", ip[0], ip[1], ip[2], ip[3])
}

/// Each egress level against the host (spec `networking`, "Each level",
/// "Default" and "Host services behind the gateway"; design D7 of
/// `add-cell-hierarchy`): cells with no policy, `model`, a rule for the
/// echo server and `full` connect to the model endpoint, the echo server
/// and another port of the host. Each connects exactly where its policy
/// allows, and the host's other port, behind its gateway, is in the deny
/// floor for all of them, `full` included. Not run without a card, an echo
/// server and a model server.
fn egress_levels_against_the_echo_server() {
    let opts = crate::wire::options();
    let (Some(echo), Some(model)) = (opts.echo, opts.llm) else {
        arch::console::BootConsole
            .write_bytes(b"(no network card, echo and model servers: not run) ");
        return;
    };
    let mut host = Host::new();
    assert!(
        host.wire_address(10_000_000_000).is_some(),
        "the card gets an address"
    );
    let targets = [endpoint(model), endpoint(echo), endpoint((echo.0, 1))];
    let argv: Vec<&[u8]> = targets.iter().map(|t| t.as_bytes()).collect();
    for (egress, want) in [
        (None, "DDD\n"),
        (Some(crate::wire::model_egress()), "CDD\n"),
        (Some(crate::wire::echo_egress()), "DCD\n"),
        (Some(rhizo_net::Egress::Full), "CCD\n"),
    ] {
        // Records of earlier tests out of the way: nothing empties the ring
        // in a test build.
        crate::audit::forget();
        let id = spawn(&mut host, "reach", &argv);
        if let Some(egress) = egress {
            assert!(host.set_egress(id, egress));
        }
        host.run(|h| h.finished(id).is_some());
        assert_eq!(ended(&host, id), (Ending::Exit(0), want.into()));
        // Each refusal is audited, naming the cell and the destination;
        // those of one second fold into one more record, which leaves once
        // the second is over (spec `networking`, "Egress denials are
        // audited").
        let pause = spawn(&mut host, "sleeper", &[b"1100"]);
        host.run(|h| h.finished(pause).is_some());
        let mut denied = Vec::new();
        while let Some(r) = crate::audit::take() {
            if r.kind == crate::audit::Kind::Egress && r.cell == id {
                denied.push((r.count, r.detail));
            }
        }
        let refusals = want.bytes().filter(|&b| b == b'D').count() as u32;
        let first = alloc::format!("tcp {}", targets[want.find('D').unwrap_or(0)]);
        match denied.first() {
            Some((_, detail)) => assert_eq!(detail.as_slice(), first.as_bytes(), "{want}"),
            None => assert_eq!(refusals, 0, "{want}: audited"),
        }
        let counted: u32 = denied.iter().map(|&(count, _)| count).sum();
        assert_eq!(counted, refusals, "{want}: {denied:?}");
    }
    drop(host);
    assert_eq!(crate::cell::open_sockets(), 0);
}

/// Hostile (spec `networking`, "Ports of other domains"; design D6 of
/// `add-cell-hierarchy`): while a cell of another domain takes card ports
/// (connections to the outside) and loopback ports, an observer's own
/// ephemeral ports follow one another as when it runs alone. Not run
/// without a card and an echo server.
fn ports_of_other_domains_do_not_show() {
    let Some(echo) = crate::wire::options().echo else {
        arch::console::BootConsole.write_bytes(b"(no network card and echo server: not run) ");
        return;
    };
    let mut host = Host::new();
    assert!(
        host.wire_address(10_000_000_000).is_some(),
        "the card gets an address"
    );
    let observer = spawn(&mut host, "observer", &[b"ports"]);
    while host.output(observer) != Some(b"ready\n") {
        host.step();
    }
    let at = endpoint(echo);
    let neighbour = spawn(&mut host, "reach", &[b"take", b"100", at.as_bytes()]);
    assert!(host.set_egress(neighbour, crate::wire::echo_egress()));
    assert_ne!(host.domain(neighbour), host.domain(observer));
    while host.output(neighbour) != Some(b"holding\n") {
        assert!(
            host.finished(neighbour).is_none(),
            "{:?}",
            ended(&host, neighbour)
        );
        host.step();
    }
    assert!(host.wake(observer));
    host.run(|h| h.finished(observer).is_some());
    assert_eq!(
        ended(&host, observer),
        (Ending::Exit(0), "ready\nports +1\n".into())
    );
    assert!(host.wake(neighbour));
    host.run(|_| false);
    assert_eq!(
        ended(&host, neighbour),
        (Ending::Exit(0), "holding\n".into())
    );
}

/// Pipes, event counters, `poll`, `epoll`, `select` and sockets through a
/// real libc print what they print on Linux; every frame comes back.
fn sockets_and_pipes_behave_as_on_linux() {
    assert_no_leak("libc_net");
    for name in ["loopback", "piper", "netstate"] {
        run_expected(name);
    }
    assert_eq!(crate::cell::open_sockets(), 0, "every socket closed");
}

/// A server thread and a client thread of one cell exchange messages over
/// TCP on 127.0.0.1 (spec `networking`, "Echo inside a cell"); a client in
/// another cell is refused (the first half of "Echo between two cells":
/// the channel comes with phase 2 of `add-cell-hierarchy`).
fn cells_talk_over_loopback() {
    let mut host = Host::new();
    let pair = spawn(&mut host, "loopback", &[b"pair", b"7300", b"100"]);
    host.run(|_| false);
    assert_eq!(ended(&host, pair), (Ending::Exit(0), "paired\n".into()));
    let server = spawn(&mut host, "loopback", &[b"serve", b"7300", b"1"]);
    step_until_waiting(&mut host);
    let other = spawn(&mut host, "loopback", &[b"sibling", b"7300"]);
    host.run(|h| h.finished(other).is_some());
    assert_eq!(
        ended(&host, other),
        (Ending::Exit(0), "refused, then bound\n".into())
    );
    assert!(host.kill(server));
    assert_eq!(crate::cell::open_sockets(), 0);
}

/// Each cell has a loopback network of its own (spec `networking`,
/// "Separate networks"): a sibling's connection to a cell's listener on
/// 127.0.0.1:7300 is refused and it binds that port itself, while the two
/// threads of a third cell talk on that port too.
fn separate_loopback_networks() {
    let mut host = Host::new();
    let server = spawn(&mut host, "loopback", &[b"serve", b"7300", b"1"]);
    step_until_waiting(&mut host);
    let sibling = spawn(&mut host, "loopback", &[b"sibling", b"7300"]);
    let pair = spawn(&mut host, "loopback", &[b"pair", b"7300", b"10"]);
    host.run(|h| h.finished(sibling).is_some() && h.finished(pair).is_some());
    assert_eq!(
        ended(&host, sibling),
        (Ending::Exit(0), "refused, then bound\n".into())
    );
    assert_eq!(ended(&host, pair), (Ending::Exit(0), "paired\n".into()));
    assert!(host.finished(server).is_none(), "nobody reached the server");
    assert_eq!(host.waiting(), 1);
    assert!(host.kill(server));
    assert_eq!(crate::cell::open_sockets(), 0);
}

/// A server thread waiting in `accept` does not run while another cell
/// works; it runs once its cell's client thread, woken by the host,
/// connects.
fn a_waiting_cell_uses_no_cpu() {
    let mut host = Host::new();
    let pair = spawn(&mut host, "loopback", &[b"pair", b"7301", b"1", b"wait"]);
    step_until_waiting(&mut host); // in `accept`, its client asleep
    let chatter = spawn(&mut host, "chatter", &[]);
    host.wait_unwatched();
    host.run(|h| h.finished(chatter).is_some());
    assert!(host.finished(pair).is_none(), "the server still waits");
    assert_eq!(host.waiting(), 1, "and it is not runnable");
    assert!(host.wake(pair));
    host.run(|_| false);
    assert_eq!(ended(&host, pair), (Ending::Exit(0), "paired\n".into()));
}

/// A socket change wakes only the cells waiting on that socket (design D1
/// of `add-socket-wait-queues`): a server waiting for a client that never
/// comes stays asleep while the two threads of another cell talk, and no
/// wake-up finds nothing to do.
fn only_the_cells_waiting_on_a_socket_wake() {
    use crate::prof::{self, Count};
    let mut host = Host::new();
    host.wait_unwatched();
    let idle = spawn(&mut host, "loopback", &[b"serve", b"7310", b"1"]);
    step_until_waiting(&mut host); // it reaches `accept` and waits
    prof::start();
    let pair = spawn(&mut host, "loopback", &[b"pair", b"7311", b"50"]);
    host.run(|h| h.finished(pair).is_some());
    let report = prof::stop();
    assert_eq!(ended(&host, pair), (Ending::Exit(0), "paired\n".into()));
    assert_eq!(report.count(Count::IoWasted), 0, "no wake-up found nothing");
    assert!(host.finished(idle).is_none());
    assert_eq!(host.waiting(), 1, "the idle server was never woken");
    assert!(host.kill(idle));
    assert_eq!(crate::cell::open_sockets(), 0);
}

/// A cell another CPU queued counts though this CPU's clock read is some
/// nanoseconds before the other's, as happens on some machines: it waited no
/// time. A deadline still to come does not count.
fn a_cell_taken_before_it_was_queued_counts() {
    use crate::prof::{self, Count, Ready};
    prof::start();
    let queued = crate::cell::now_ns();
    Ready::queued(queued).ran(queued - 100);
    Ready::event(queued + 1_000_000_000).ran(queued);
    let report = prof::stop();
    assert_eq!(report.count(Count::Requeued), 1);
    assert_eq!(report.sched.count(), 1, "the cell queued");
    assert_eq!(report.wake.count(), 0, "no deadline passed");
}

/// After `prof::settle`, latencies count from the first moment no cell runs
/// or waits for a CPU (design D6 of `add-socket-wait-queues`): a cell that
/// yields 2,000 times once counting starts is not counted, the deadlines of
/// cells started after it, which pass once they all sleep, are, and so is
/// every time one of them is preempted, as on a busy host. Without it, every
/// latency counts.
fn latencies_count_from_the_first_idle_moment() {
    use crate::prof::{self, Count};
    const SLEEPERS: u64 = 4;
    for settle in [false, true] {
        let mut host = Host::new();
        host.wait_unwatched();
        prof::start();
        if settle {
            prof::settle();
        }
        let yielder = spawn(&mut host, "yielder", &[]);
        host.run(|h| h.finished(yielder).is_some());
        let sleepers: Vec<u32> = (0..SLEEPERS)
            .map(|_| spawn(&mut host, "sleeper", &[b"250"]))
            .collect();
        host.run(|h| sleepers.iter().all(|&id| h.finished(id).is_some()));
        let report = prof::stop();
        for &id in sleepers.iter().chain([&yielder]) {
            assert_eq!(ended(&host, id).0, Ending::Exit(0));
        }
        assert_eq!(report.wake.count(), SLEEPERS, "each deadline counts");
        let requeued = report.count(Count::Requeued);
        assert_eq!(
            report.sched.count(),
            SLEEPERS + requeued,
            "only the woken cells, and those that yield or are preempted"
        );
        if settle {
            assert!(report.settled_ns > 0, "a moment came when no cell ran");
            assert!(requeued < 1000, "the yields do not count: {requeued}");
        } else {
            assert_eq!(report.settled_ns, 0);
            assert!(report.sched.count() > SLEEPERS + 1000, "the yields count");
        }
    }
}

/// Runs `netstate` to its `ready` line.
fn netstate_ready(host: &mut Host) -> u32 {
    let id = spawn(host, "netstate", &[]);
    host.run_to_pause(id, b"ready", Pause::Waits)
        .unwrap_or_else(|why| panic!("{why}"));
    id
}

/// What `netstate` prints after `ready` with its own sockets back, and in
/// a copy, whose connection is reset and whose listener is its own.
const WHOLE: &str = "pipe kept\nconnection open\nlistener ok\n";
const COPIED: &str = "pipe kept\nconnection reset\nlistener ok\n";

/// The snapshot `bytes` hold.
fn loaded(bytes: &[u8]) -> Snapshot {
    let crc = crate::arch::mem::crc32c;
    Snapshot::from_bytes(bytes.to_vec(), crate::arch::user::MACHINE, crc).expect("valid")
}

/// Suspended at `ready` and resumed in place, `netstate` finds its pipe's
/// bytes, its listener and its connection (parked in the kernel
/// meanwhile); a copy loaded from its snapshot's bytes after it finds the
/// connection reset (spec `networking`).
fn sockets_across_suspend_and_resume() {
    let mut host = Host::new();
    let id = netstate_ready(&mut host);
    let snapshot = host.suspend(id).expect("live");
    assert_eq!(
        crate::cell::open_sockets(),
        3,
        "a suspended cell's listener and connection's two ends, parked"
    );
    let copy = loaded(&snapshot.export(&DirectMap, crate::arch::mem::crc32c));
    let resumes = [
        (snapshot, Resume::Lazy, WHOLE),
        (copy, Resume::Eager, COPIED),
    ];
    for (snapshot, mode, expected) in resumes {
        let id = host.resume(snapshot, mode, true, true).expect("resume");
        host.run(|_| false);
        assert_eq!(ended(&host, id), (Ending::Exit(0), expected.into()));
        assert_eq!(crate::cell::open_sockets(), 0);
    }
}

/// Spec `networking`, "Loaded cells take no parked socket" and "Discarded
/// copy": while `netstate` is suspended, copies of it are made from its
/// bytes every way a file is loaded, and ended. Each finds the connection
/// reset, and the original, resumed after it, finds everything whole.
fn loaded_copies_take_no_connection() {
    for way in [
        "file",
        "parent",
        "template",
        "subtree",
        "killed",
        "never resumed",
    ] {
        let mut host = Host::new();
        let id = netstate_ready(&mut host);
        let mut members = [(id, host.suspend(id).expect("live"))];
        let bytes = match way {
            "subtree" => host.bundle(&mut members).expect("a bundle"),
            _ => members[0].1.export(&DirectMap, crate::arch::mem::crc32c),
        };
        let [(_, original)] = members;
        let resume = |host: &mut Host| {
            host.resume(loaded(&bytes), Resume::Lazy, true, true)
                .expect("resume")
        };
        let copy = match way {
            "never resumed" => {
                crate::cell::close_parked(&loaded(&bytes));
                None
            }
            "killed" => {
                let copy = resume(&mut host);
                assert!(host.kill(copy));
                None
            }
            "file" => Some(resume(&mut host)),
            "parent" => {
                let parent = spawn(&mut host, "idle", &[]);
                assert!(host.set_limits(parent, mib(16), 1));
                let mut placed = loaded(&bytes);
                crate::cell::to_place(&mut placed); // as the control kernel does
                let copy = host
                    .resume(placed, Resume::Lazy, true, true)
                    .expect("resume");
                let mut spec = rhizo_cap::Spec::default();
                (spec.limits.memory, spec.limits.sockets) = (8 * MIB, 16);
                spec.limits.cells = 0;
                host.place(copy, parent, spec, 0).expect("placed");
                Some(copy)
            }
            "template" => {
                let template = host.load_template(loaded(&bytes)).expect("a template");
                Some(
                    host.spawn_from_template(template, true, true)
                        .expect("a copy"),
                )
            }
            _ => Some(
                host.load_bundle(&bytes, &mut Binds::default())
                    .expect("loaded")[0],
            ),
        };
        if let Some(copy) = copy {
            host.run(|h| h.finished(copy).is_some());
            let end = ended(&host, copy);
            assert_eq!(end, (Ending::Exit(0), COPIED.into()), "{way}");
        }
        let id = host
            .resume(original, Resume::Lazy, true, true)
            .expect("resume");
        host.run(|h| h.finished(id).is_some());
        let end = ended(&host, id);
        assert_eq!(end, (Ending::Exit(0), WHOLE.into()), "after {way}");
    }
}

/// Spec `networking`, "Copy with no network": a cell in the middle of an
/// exchange with the host's echo server is suspended and saved; the copy
/// loaded from its bytes, with no egress, gets nothing of the connection,
/// and the original then ends its exchange. Not run without a card.
fn a_loaded_copy_takes_no_connection_through_the_card() {
    let Some((ip, port)) = crate::wire::options().echo else {
        arch::console::BootConsole.write_bytes(b"(no network card and echo server: not run) ");
        return;
    };
    let mut host = Host::new();
    assert!(
        host.wire_address(10_000_000_000).is_some(),
        "the card gets an address"
    );
    let ip = alloc::format!("{}.{}.{}.{}", ip[0], ip[1], ip[2], ip[3]);
    let port = alloc::format!("{port}");
    let args: [&[u8]; 4] = [b"ping", port.as_bytes(), b"200", ip.as_bytes()];
    step_until(&mut host, "earlier connections to close", |_| {
        crate::cell::wire_connected() == 0
    });
    let id = spawn(&mut host, "loopback", &args);
    assert!(host.set_egress(id, crate::wire::echo_egress()));
    step_until(&mut host, "the connection to open", |_| {
        crate::cell::wire_connected() == 1
    });
    let original = host.suspend(id).expect("in the middle");
    let copy = loaded(&original.export(&DirectMap, crate::arch::mem::crc32c));
    let copy = host.resume(copy, Resume::Lazy, true, true).expect("resume");
    host.run(|h| h.finished(copy).is_some());
    let (ending, output) = ended(&host, copy);
    assert!(
        ending != Ending::Exit(0) && !output.contains("pinged"),
        "the copy used the connection: {ending:?} {output:?}"
    );
    let id = host
        .resume(original, Resume::Lazy, true, true)
        .expect("resume");
    host.run(|h| h.finished(id).is_some());
    assert_eq!(ended(&host, id), (Ending::Exit(0), "pinged\n".into()));
}

/// A snapshot dropped without a resume closes its parked connections.
fn a_discarded_snapshot_closes_its_connections() {
    let mut host = Host::new();
    let id = netstate_ready(&mut host);
    let snapshot = host.suspend(id).expect("live");
    assert_eq!(crate::cell::open_sockets(), 3, "parked");
    crate::cell::close_parked(&snapshot);
    assert_eq!(crate::cell::open_sockets(), 0, "closed");
}

/// A suspended cell that is killed, or whose snapshot is dropped, leaves
/// no policy of its network in the kernel; another suspended cell keeps its
/// own.
fn a_suspended_cell_that_ends_gives_back_its_network() {
    let mut host = Host::new();
    let before = crate::cell::network_policies();
    let [stays, killed, dropped] = [(); 3].map(|()| {
        let id = spawn(&mut host, "idle", &[]);
        assert!(host.set_egress(id, rhizo_net::Egress::Full));
        (id, host.suspend(id).expect("live"))
    });
    assert_eq!(crate::cell::network_policies(), before + 3, "kept");
    host.kill_tree(killed.0, Actor::Host).expect("killed");
    assert_eq!(crate::cell::network_policies(), before + 2, "a kill");
    host.drop_snapshot(&dropped.1);
    assert_eq!(crate::cell::network_policies(), before + 1, "a drop");
    let id = host
        .resume(stays.1, Resume::Lazy, true, true)
        .expect("resume");
    assert_eq!(crate::cell::network_policies(), before + 1, "it moved");
    assert!(host.kill(id));
    assert_eq!(crate::cell::network_policies(), before);
}

/// While cells end on other CPUs, the host places new ones, narrows them,
/// and copies, suspends and resumes one: after each of these every network
/// has the policy its cell has in the tree, and once all ended there is none
/// left (design D3 of `share-narrowed-policies`).
fn networks_follow_the_tree_while_cells_end() {
    use rhizo_net::Egress;
    let mut host = Host::new();
    let before = crate::cell::network_policies();
    let top = spawn(&mut host, "idle", &[]);
    let quota = Quota {
        memory: 64 << 20,
        ..Quota::DEFAULT
    };
    assert!(host.set_limits(top, quota, 64));
    let echo = crate::wire::echo_egress();
    assert!(host.set_egress(top, Egress::Full));
    let limits = rhizo_cap::Limits {
        memory: 1 << 20,
        cpu_ns: u64::MAX,
        sockets: 0,
        cells: 0,
    };
    let below = |h: &mut Host, program| {
        let id = spawn(h, program, &[]);
        let spec = rhizo_cap::Spec {
            limits,
            egress: Egress::Full,
            ..rhizo_cap::Spec::default()
        };
        // It may have ended already.
        h.adopt(id, top, spec, Actor::Host).is_ok().then_some(id)
    };
    let mut kept = below(&mut host, "idle").expect("placed");
    let mut round = 0;
    host.run(|h| {
        if h.tree().iter().count() > 32 {
            return false; // let them end
        }
        let ending = [(); 4].map(|()| below(h, "exit3"));
        assert!(h.networks_follow(), "placed, round {round}");
        for id in ending.into_iter().flatten() {
            // Refused once it ended.
            let _ = h.set_policy(id, echo.clone(), echo.clone(), Actor::Host);
            assert!(h.networks_follow(), "narrowed, round {round}");
        }
        let copy = h.fork(kept, 1).expect("a copy")[0];
        assert!(h.networks_follow(), "copied, round {round}");
        assert_eq!(h.tree().get(copy).map(|n| n.egress()), Some(&Egress::Full));
        assert!(h.kill(copy));
        let asleep = h.suspend(kept).expect("live");
        kept = h
            .resume(asleep, Resume::Eager, false, false)
            .expect("resumed");
        assert!(h.networks_follow(), "resumed, round {round}");
        round += 1;
        round == 100
    });
    host.set_policy(top, Egress::None, Egress::None, Actor::Host)
        .expect("cut");
    assert!(host.networks_follow());
    assert_eq!(crate::cell::network_policies(), before, "all cut");
    host.kill_tree(top, Actor::Host).expect("ended");
    assert_eq!(crate::cell::network_policies(), before);
}

/// Runs `loopback` with `argv`, suspending it after every scheduling step
/// and resuming it at once, after `pause` when given (a cell run
/// meanwhile); returns its whole output and the number of resumes.
fn suspended_every_step(
    host: &mut Host,
    argv: &[&[u8]],
    egress: rhizo_net::Egress,
    pause: Option<&str>,
) -> (Vec<u8>, usize) {
    let mut id = spawn(host, "loopback", argv);
    assert!(host.set_egress(id, egress));
    let mut output = Vec::new();
    let mut resumes = 0;
    loop {
        host.step();
        if let Some(done) = host.finished(id) {
            assert_eq!(done.ending, Ending::Exit(0));
            output.extend_from_slice(&done.output);
            break;
        }
        let snapshot = host.suspend(id).expect("live");
        output.extend_from_slice(&host.finished(id).expect("suspended").output);
        if let Some(cell) = pause {
            let other = spawn(host, cell, &[]);
            host.run(|h| h.finished(other).is_some());
        }
        id = host
            .resume(snapshot, Resume::Lazy, true, true)
            .expect("resume");
        resumes += 1;
    }
    (output, resumes)
}

/// A loopback TCP connection between the two threads of a cell keeps
/// working while the cell, both ends with it, is suspended and resumed
/// after every scheduling step (its client yields after each round trip) (cells no longer share a loopback network,
/// design D5 of `add-cell-hierarchy`).
fn loopback_connection_across_suspend_of_one_end() {
    let mut host = Host::new();
    let (output, resumes) = suspended_every_step(
        &mut host,
        &[b"pair", b"7304", b"20", b"yield"],
        Default::default(),
        None,
    );
    assert!(resumes >= 20, "suspended {resumes} times");
    assert_eq!(alloc::string::String::from_utf8_lossy(&output), "paired\n");
    drop(host);
    assert_eq!(crate::cell::open_sockets(), 0);
}

/// A connection to the host's echo server through the network card keeps
/// working while its cell is suspended after every step, with the card
/// polled meanwhile (a `sleeper` runs); not run without a card.
fn a_connection_to_the_host_survives_suspend() {
    let Some((ip, port)) = crate::wire::options().echo else {
        arch::console::BootConsole.write_bytes(b"(no network card and echo server: not run) ");
        return;
    };
    let mut host = Host::new();
    assert!(
        host.wire_address(10_000_000_000).is_some(),
        "the card gets an address"
    );
    let ip = alloc::format!("{}.{}.{}.{}", ip[0], ip[1], ip[2], ip[3]);
    let port = alloc::format!("{port}");
    let (output, resumes) = suspended_every_step(
        &mut host,
        &[b"ping", port.as_bytes(), b"10", ip.as_bytes()],
        crate::wire::echo_egress(),
        Some("sleeper"),
    );
    assert!(resumes >= 10, "suspended {resumes} times");
    assert_eq!(alloc::string::String::from_utf8_lossy(&output), "pinged\n");
    drop(host);
    assert_eq!(crate::cell::open_sockets(), 0);
}

/// Steps `host` until one cell waits on its descriptors (a server in
/// `accept`): a slice may end, preempted, before it gets there (under
/// emulation a tick can be due as the slice starts).
fn step_until_waiting(host: &mut Host) {
    for _ in 0..100 {
        if host.waiting() == 1 {
            return;
        }
        host.step();
    }
    assert_eq!(host.waiting(), 1, "the server waits in accept");
}

/// A server thread suspended while it waits in `accept` waits there again
/// after its cell's resume, and serves the cell's client thread, woken by
/// the host, when it comes.
fn a_blocked_cell_survives_suspend() {
    let mut host = Host::new();
    let pair = spawn(&mut host, "loopback", &[b"pair", b"7302", b"1", b"wait"]);
    step_until_waiting(&mut host);
    let snapshot = host.suspend(pair).expect("live");
    let pair = host
        .resume(snapshot, Resume::Eager, true, true)
        .expect("resume");
    step_until_waiting(&mut host);
    assert!(host.wake(pair));
    host.run(|_| false);
    assert_eq!(ended(&host, pair), (Ending::Exit(0), "paired\n".into()));
}

/// A live cell whose server thread waits in `accept` is forked while its
/// client thread runs (on another CPU, where there are several), and while
/// it sleeps: the copy's server waits on the copy's own listener, so that
/// each client is served by its own. The client's sleep is not cut short.
fn a_fork_of_a_waiting_server_serves() {
    const MS: u64 = 1_000_000;
    for how in [&b"spin"[..], b"wait"] {
        let mut host = Host::new();
        let args = [&b"pair"[..], b"7305", b"1", how, b"2000"];
        let before = crate::cell::now_ns();
        let pair = spawn(&mut host, "loopback", &args);
        // The server's wait begins well within the client's two seconds.
        host.run_until(before + 300 * MS, |_| false);
        assert!(host.finished(pair).is_none(), "forked while one waits");
        let copy = host.fork(pair, 1).expect("fork")[0];
        host.run_until(before + 20_000 * MS, |h| {
            [pair, copy].iter().all(|&c| h.finished(c).is_some())
        });
        for id in [pair, copy] {
            assert!(host.finished(id).is_some(), "cell {id} waits for ever");
            assert_eq!(ended(&host, id), (Ending::Exit(0), "paired\n".into()));
        }
        assert!(crate::cell::now_ns() - before >= 2_000 * MS);
        assert_eq!(crate::cell::open_sockets(), 0);
    }
}

/// A cell whose server thread waits in `accept` is frozen as a template;
/// two cells spawned from it each listen again in their own network, and
/// the client thread of each (its sleep expired in the copy) is served by
/// its own cell's server only (spec `networking`, "Forked servers"): the
/// template's listener got no connection.
fn forked_servers_in_their_network() {
    let mut host = Host::new();
    let template = spawn(&mut host, "loopback", &[b"pair", b"7303", b"1", b"wait"]);
    step_until_waiting(&mut host);
    assert!(host.freeze(template));
    assert_eq!(crate::cell::open_sockets(), 1, "the template's listener");
    let copies: Vec<u32> = (0..2)
        .map(|_| {
            host.spawn_from_template(template, true, true)
                .expect("fork")
        })
        .collect();
    host.run(|_| false);
    for id in copies {
        assert_eq!(ended(&host, id), (Ending::Exit(0), "paired\n".into()));
    }
    assert_eq!(
        crate::cell::open_sockets(),
        1,
        "the template's listener, with no connection waiting on it"
    );
    drop(host);
    assert_eq!(
        crate::cell::open_sockets(),
        0,
        "the template's listener closed"
    );
}

/// Forked at `ready`, `netstate` and its child both read the pipe's bytes;
/// the child's connection is reset, the parent's is not, and both accept
/// on their listener, the child's bound again in its own network.
fn pipes_and_sockets_of_a_fork() {
    let mut host = Host::new();
    let parent = netstate_ready(&mut host);
    let child = host.fork(parent, 1).expect("fork")[0];
    host.run(|_| false);
    assert_eq!(
        ended(&host, parent),
        (
            Ending::Exit(0),
            "ready\npipe kept\nconnection open\nlistener ok\n".into()
        )
    );
    assert_eq!(
        ended(&host, child),
        (
            Ending::Exit(0),
            "pipe kept\nconnection reset\nlistener ok\n".into()
        )
    );
    assert_eq!(crate::cell::open_sockets(), 0);
}

/// Frozen at `ready`, `netstate` keeps its connection as a template; a cell
/// spawned from it finds the connection reset and accepts on its own
/// listener, bound again at the template's address in its network.
fn connections_of_a_template_reset_in_its_cells() {
    let mut host = Host::new();
    let template = netstate_ready(&mut host);
    assert!(host.freeze(template));
    let id = host
        .spawn_from_template(template, true, true)
        .expect("spawn");
    host.run(|_| false);
    assert_eq!(
        ended(&host, id),
        (
            Ending::Exit(0),
            "pipe kept\nconnection reset\nlistener ok\n".into()
        )
    );
    assert_eq!(crate::cell::open_sockets(), 3, "the template's");
    drop(host);
    assert_eq!(crate::cell::open_sockets(), 0);
}

/// A cell reaches a TCP echo server on the host through the network card
/// (`echo=` on the command line, given by `xtask` where the VMM has a
/// card); without one the test says it did not run.
fn a_cell_reaches_the_host() {
    let Some((ip, port)) = crate::wire::options().echo else {
        arch::console::BootConsole.write_bytes(b"(no network card and echo server: not run) ");
        return;
    };
    let mut host = Host::new();
    assert!(
        host.wire_address(10_000_000_000).is_some(),
        "the card gets an address"
    );
    let ip = alloc::format!("{}.{}.{}.{}", ip[0], ip[1], ip[2], ip[3]);
    let port = alloc::format!("{port}");
    let id = spawn(
        &mut host,
        "loopback",
        &[b"ping", port.as_bytes(), b"20", ip.as_bytes()],
    );
    // Egress `none` by default: it reaches the echo server by a rule.
    assert!(host.set_egress(id, crate::wire::echo_egress()));
    host.run(|_| false);
    assert_eq!(ended(&host, id), (Ending::Exit(0), "pinged\n".into()));
}

/// Spec `networking`, "Nobody answers": a cell connects to an address of
/// the card's network that no machine has, first without blocking and then
/// blocking, and is told as on Linux after the timeout (shortened to 500 ms
/// here); one blocked in `connect` can be killed. Not run without a card.
fn a_connection_nobody_answers_times_out() {
    let Some((ip, port)) = crate::wire::options().echo else {
        arch::console::BootConsole.write_bytes(b"(no network card and echo server: not run) ");
        return;
    };
    let mut host = Host::new();
    assert!(
        host.wire_address(10_000_000_000).is_some(),
        "the card gets an address"
    );
    crate::cell::set_wire_timeout(500_000_000);
    // On the card's own network, which the deny floor holds.
    let nobody = [ip[0], ip[1], ip[2], 77];
    open_in_floor(Some(nobody));
    let nobody = endpoint((nobody, port));
    let start = |host: &mut Host| {
        let id = spawn(host, "reach", &[b"silent", nobody.as_bytes()]);
        assert!(host.set_egress(id, rhizo_net::Egress::Full));
        id
    };
    let blocked = start(&mut host);
    host.run(|h| h.output(blocked) == Some(b"timed out\nblocking\n"));
    assert!(host.kill(blocked));
    let told = start(&mut host);
    host.run(|h| h.finished(told).is_some());
    open_in_floor(None);
    crate::cell::set_wire_timeout(20_000_000_000);
    assert_eq!(
        ended(&host, told),
        (Ending::Exit(0), "timed out\nblocking\ntimed out\n".into())
    );
    assert_eq!(crate::cell::open_sockets(), 0);
}

/// The echo server's endpoint with nothing carved out of the deny floor,
/// its rule plain and as one that opens it, and `reach`'s arguments for
/// it; `None` without a card and an echo server.
fn shut_floor(host: &mut Host) -> Option<([rhizo_net::Rule; 2], alloc::string::String)> {
    let Some((ip, port)) = crate::wire::options().echo else {
        arch::console::BootConsole.write_bytes(b"(no network card and echo server: not run) ");
        return None;
    };
    assert!(
        host.wire_address(10_000_000_000).is_some(),
        "the card gets an address"
    );
    assert!(crate::cell::set_floor(&[], &[]));
    let plain = rhizo_net::Rule::new(rhizo_net::Proto::Tcp, ip, 32, port, port).expect("a rule");
    let opening = plain.opening().expect("one endpoint");
    Some(([plain, opening], endpoint((ip, port))))
}

/// What `reach asked` cell `id` says next, woken if it has spoken.
fn next_letter(host: &mut Host, id: u32) -> u8 {
    if host.output(id).is_some_and(|o| !o.is_empty()) {
        assert!(host.wake(id));
    }
    letter(host, id)
}

/// The next letter cell `id` prints.
fn letter(host: &mut Host, id: u32) -> u8 {
    let said = host.output(id).map_or(0, <[u8]>::len);
    host.run(|h| h.finished(id).is_some() || h.output(id).is_some_and(|o| o.len() > said));
    host.output(id).expect("live")[said]
}

/// Spec `networking`, "An opening of the deny floor belongs to a cell"
/// (change `floor-openings-per-cell`): the cell whose policy opens an
/// endpoint of the floor reaches it, and so do its forks, itself resumed,
/// a child whose rule is that endpoint and a copy of a template that opens
/// it; not a child with `full` or a range that holds it, nor one that was
/// there before the opening, until the host says so. A neighbour with
/// `full` that tries all the while never connects. The opening taken from
/// the cell goes from its child too.
fn an_opening_of_the_floor_is_the_cells_own() {
    use rhizo_cap::{Actor, Limits, Spec};
    let mut host = Host::new();
    let Some(([plain, opening], at)) = shut_floor(&mut host) else {
        return;
    };
    let (ip, _) = crate::wire::options().echo.expect("found above");
    let policy = |rules: &[rhizo_net::Rule]| rhizo_net::Egress::rules(rules).expect("few");
    let any = rhizo_net::Rule::new(rhizo_net::Proto::Any, [0; 4], 0, 0, 65535).expect("a rule");
    let asked: [&[u8]; 2] = [b"asked", at.as_bytes()];
    let neighbour = spawn(&mut host, "reach", &[b"until", at.as_bytes()]);
    assert!(host.set_egress(neighbour, rhizo_net::Egress::Full));

    let cell = spawn(&mut host, "reach", &asked);
    let quota = Quota {
        memory: 32 << 20,
        ..Quota::DEFAULT
    };
    assert!(host.set_limits(cell, quota, 4));
    let child = |host: &mut Host, egress| {
        let id = spawn(host, "reach", &asked);
        let spec = Spec {
            limits: Limits {
                memory: 4 << 20,
                cpu_ns: u64::MAX,
                sockets: 4,
                cells: 0,
            },
            egress,
            ..Spec::default()
        };
        host.place(id, cell, spec, 0).expect("placed");
        id
    };
    assert!(host.set_egress(cell, policy(&[any, plain])));
    assert_eq!(next_letter(&mut host, cell), b'D');
    let before = child(&mut host, policy(&[plain]));
    assert!(!host.set_egress(before, policy(&[opening])), "its parent's");
    assert!(host.set_egress(cell, policy(&[any, opening])));
    assert_eq!(next_letter(&mut host, cell), b'C');
    assert_eq!(next_letter(&mut host, before), b'D');
    assert!(host.set_egress(before, policy(&[opening])));
    assert_eq!(next_letter(&mut host, before), b'C');

    let wide = rhizo_net::Rule::new(
        rhizo_net::Proto::Tcp,
        [ip[0], ip[1], ip[2], 0],
        24,
        1,
        65535,
    );
    let children = [
        (policy(&[plain]), b'C'),
        (rhizo_net::Egress::Full, b'D'),
        (policy(&[wide.expect("a rule")]), b'D'),
    ]
    .map(|(egress, want)| (child(&mut host, egress), want));
    for (id, want) in children {
        assert_eq!(next_letter(&mut host, id), want, "child {id}");
    }
    let fork = host.fork(before, 1).map(|f| f[0]);
    assert_eq!(fork, None, "no fifth child");
    let snapshot = host.suspend(before).expect("live");
    let before = host
        .resume(snapshot, Resume::Lazy, true, false)
        .unwrap_or_else(|_| panic!("not resumed"));
    assert!(host.wake(before));
    assert_eq!(letter(&mut host, before), b'C', "resumed");

    // A narrowed ceiling of the parent's rule takes the opening from all.
    let (all, one) = (policy(&[any, plain]), children[0].0);
    host.set_policy(cell, all.clone(), all, Actor::Host)
        .expect("a root's");
    for id in [cell, before, one] {
        assert_eq!(next_letter(&mut host, id), b'D', "cell {id}");
    }
    assert!(host.kill(cell));

    // A root of its own, for its forks.
    let root = spawn(&mut host, "reach", &asked);
    assert!(host.set_egress(root, policy(&[opening])));
    assert_eq!(next_letter(&mut host, root), b'C');
    let forks = host.fork(root, 2).expect("forked");
    for id in forks.into_iter().chain([root]) {
        assert!(host.wake(id));
        assert_eq!(letter(&mut host, id), b'C', "fork {id}");
        assert!(host.kill(id));
    }

    // It tried from the start, for up to ten seconds: opened for it now, it
    // connects at last.
    match host.finished(neighbour).is_some() {
        true => assert_eq!(ended(&host, neighbour).1, "DD\n"),
        false => {
            assert_eq!(host.output(neighbour), Some(&b""[..]));
            assert!(host.set_egress(neighbour, policy(&[opening])));
            host.run(|h| h.finished(neighbour).is_some());
            assert_eq!(ended(&host, neighbour), (Ending::Exit(0), "DC\n".into()));
        }
    }
    host.run(|_| false);
    open_in_floor(None);
    drop(host);
    assert_eq!(crate::cell::open_sockets(), 0);
}

/// Spec `networking`, "A loaded file opens nothing": the bytes of a cell
/// that opens the echo server in the floor, loaded as a template and
/// placed with that destination, reach nothing; copies of it do once the
/// host opens it for the template.
fn a_loaded_file_opens_nothing() {
    let mut host = Host::new();
    let Some(([plain, opening], at)) = shut_floor(&mut host) else {
        return;
    };
    let policy = |rule| rhizo_net::Egress::rules(&[rule]).expect("one");
    let source = spawn(&mut host, "reach", &[b"asked", at.as_bytes()]);
    assert!(host.set_egress(source, policy(opening)));
    assert_eq!(next_letter(&mut host, source), b'C');
    // Its copies ask again as their sleep is over, if it slept.
    host.run(|h| h.asleep(source));
    let snapshot = host.suspend(source).expect("live");
    let bytes = snapshot.export(&DirectMap, crate::arch::mem::crc32c);
    host.drop_snapshot(&snapshot);
    drop(snapshot);
    let mut loaded = Snapshot::from_bytes(bytes, arch::user::MACHINE, crate::arch::mem::crc32c)
        .expect("just written");
    crate::cell::to_place(&mut loaded);
    let template = host
        .load_template(loaded)
        .unwrap_or_else(|_| panic!("not loaded"));
    let spec = rhizo_cap::Spec {
        egress: policy(plain),
        ..rhizo_cap::Spec::default()
    };
    host.place(template, rhizo_cap::HOST, spec, 0)
        .expect("placed");
    for want in *b"DC" {
        let copy = host.spawn_from_template(template, true, false);
        let copy = copy.expect("a copy");
        // Every deadline of a copy has expired: it asks on its own.
        host.run(|h| h.output(copy).is_some_and(|o| !o.is_empty()));
        assert_eq!(host.output(copy), Some(&[want][..]));
        assert!(host.kill(copy));
        assert!(host.set_egress(template, policy(opening)));
    }
    assert!(host.drop_template(template));
    host.run(|_| false);
    open_in_floor(None);
    drop(host);
    assert_eq!(crate::cell::open_sockets(), 0);
}

/// Opens `ip` in the deny floor beside what boot carved out of it, as
/// `rhizo up --allow` does; `None` puts the floor of boot back.
pub(super) fn open_in_floor(ip: Option<[u8; 4]>) {
    let mut carved = crate::wire::carved();
    carved.extend(ip.and_then(|ip| rhizo_net::Rule::new(rhizo_net::Proto::Any, ip, 32, 0, 65535)));
    assert!(crate::cell::set_floor(&[], &carved));
}

/// A connection through the network card that stays silent for three
/// times the card's timeout (shortened to 500 ms here, 20 s otherwise)
/// still carries the next echo, and a new connection after it closes is
/// open and echoing within a second (spec `networking`, change
/// `fix-tcp-long-wait`); not run without a card.
fn a_silent_connection_outlasts_the_timeout_and_reconnects_at_once() {
    let Some((ip, port)) = crate::wire::options().echo else {
        arch::console::BootConsole.write_bytes(b"(no network card and echo server: not run) ");
        return;
    };
    let mut host = Host::new();
    assert!(
        host.wire_address(10_000_000_000).is_some(),
        "the card gets an address"
    );
    crate::cell::set_wire_timeout(500_000_000);
    let ip = alloc::format!("{}.{}.{}.{}", ip[0], ip[1], ip[2], ip[3]);
    let port = alloc::format!("{port}");
    let id = spawn(
        &mut host,
        "quiet",
        &[port.as_bytes(), b"1500", ip.as_bytes()],
    );
    assert!(host.set_egress(id, crate::wire::echo_egress()));
    host.run(|_| false);
    crate::cell::set_wire_timeout(20_000_000_000);
    assert_eq!(ended(&host, id), (Ending::Exit(0), "quiet ok\n".into()));
}
