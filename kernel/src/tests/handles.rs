//! Cell handles (spec `cell-hierarchy`, task 2.5 of `add-cell-hierarchy`):
//! the observe stream, input, channels opened through the message right
//! and accepted on an inbox, control as authority over a cell, and the
//! exposure check on promotion; and across suspend, fork, load and
//! bundles (specs `snapshots` and `fork`, task 2.6); and a TCP server
//! behind a channel (spec `networking`, task 2.8a). The cells are
//! `cells/src/bin/handles.rs` and `cells/src/bin/relay.rs`.

use super::*;
use crate::cell::no_files;
use alloc::string::String;
use rhizo_cap::{
    Actor, Egress, Error as CapError, HOST, Limits, Object, OnParentEnd, Rights, Spec,
};
use rhizo_cell::quota::Quota;
use rhizo_control::{Item, Message, State};

/// This area's tests, in execution order.
pub(super) const ALL: &[TestCase] = &[
    ktest_case!(cell_handles),
    ktest_case!(handles_across_suspend_and_fork),
    ktest_case!(tcp_tool_server_behind_a_channel),
    ktest_case!(a_refused_child_gives_its_limit_back),
];

const MIB: u64 = 1 << 20;

/// A `handles` cell in `mode`, its files `files`.
pub(super) fn handles(host: &mut Host, files: rhizo_fs::Fs, args: &[&[u8]]) -> u32 {
    let mut argv = alloc::vec![&b"handles"[..]];
    argv.extend_from_slice(args);
    host.spawn_with_files(
        crate::cell::test_image("handles"),
        &argv,
        files,
        true,
        false,
    )
    .expect("spawn handles")
}

/// The output of ended cell `id`.
pub(super) fn output(host: &Host, id: u32) -> String {
    ended(host, id).1
}

/// `bytes` split into their text and the messages of the control protocol
/// framed in them (what an observer copied of its observe stream).
fn decode(bytes: &[u8]) -> (String, Vec<Message>) {
    let mut decoder = rhizo_control::Decoder::default();
    let (mut text, mut messages) = (Vec::new(), Vec::new());
    for &b in bytes {
        match decoder.push(b) {
            Some(Item::Text(t)) => text.push(t),
            Some(Item::Frame(f)) => messages.push(Message::decode(&f).expect("a message")),
            Some(Item::Bad { .. }) => panic!("a bad frame"),
            None => {}
        }
    }
    (String::from_utf8_lossy(&text).into_owned(), messages)
}

/// The tests of task 2.5, one cell pair or group after the other.
fn cell_handles() {
    message_through_the_inbox();
    observe_and_input();
    input_waits_for_memory();
    input_reaches_a_busy_cell();
    revoked_handles_refuse();
    control_handles();
    promotion_keeps_exposure();
    promotion_under_a_cap_keeps_handles();
    more_promoted_than_a_parents_children();
}

/// Spec `cell-hierarchy`, "Accepting from the inbox": a cell with the
/// message right on a server connects to its handle, the server accepts
/// on its inbox and names the client by its own handle's label; a cell
/// without the right gets `EACCES` for every use.
fn message_through_the_inbox() {
    let mut host = Host::new();
    let server = handles(&mut host, no_files(), &[b"serve"]);
    let client = handles(&mut host, no_files(), &[b"client", b"server"]);
    let stranger = handles(&mut host, no_files(), &[b"refused", b"server"]);
    host.grant(Actor::Host, client, server, Rights::MESSAGE, b"server")
        .expect("message right");
    host.grant(Actor::Host, server, client, Rights::OBSERVE, b"client")
        .expect("the server's handle on its client");
    host.grant(Actor::Host, stranger, server, Rights::NONE, b"server")
        .expect("a handle with no right");
    host.run(|_| false);
    assert_eq!(
        output(&host, server),
        "peer client\ngot ping\nclosed\n",
        "the server"
    );
    assert_eq!(output(&host, client), "reply pong\n", "the client");
    assert_eq!(
        output(&host, stranger),
        "connect -13 observe -13 input -13\n",
        "no right, nothing works"
    );
    assert!(host.tree().is_empty());
}

/// An observer reads a cell's output from when it opened its handle, then
/// how the cell ended, then end of file; a cell holding the input right
/// writes the cell's standard input, which wakes it.
fn observe_and_input() {
    let mut host = Host::new();
    let watcher = handles(&mut host, no_files(), &[b"observe", b"agent"]);
    let mut files = no_files();
    files.host_input().expect("standard input");
    let agent = handles(&mut host, files, &[b"echo"]);
    host.grant(Actor::Host, watcher, agent, Rights::OBSERVE, b"agent")
        .expect("observe right");
    // The stream starts at open: the watcher observes before the agent can
    // have its input, on any number of CPUs.
    host.run(|h| h.output(watcher).is_some_and(|o| o == b"observing\n"));
    let writer = handles(&mut host, no_files(), &[b"input", b"agent", b"hello"]);
    host.grant(Actor::Host, writer, agent, Rights::INPUT, b"agent")
        .expect("input right");
    host.run(|_| false);
    assert_eq!(output(&host, writer), "sent\n");
    assert_eq!(output(&host, agent), "echo hello\n", "input arrived");
    let raw = &host.finished(watcher).expect("the watcher ended").output;
    let (text, messages) = decode(raw);
    assert_eq!(text, "observing\nend\n");
    let seen: Vec<u8> = messages
        .iter()
        .filter_map(|m| match m {
            Message::Output { data, .. } => Some(data.clone()),
            _ => None,
        })
        .flatten()
        .collect();
    assert_eq!(seen, b"echo hello\n", "its output");
    assert!(
        matches!(
            messages.last(),
            Some(Message::Ended {
                state: State::Exited(0),
                ..
            })
        ),
        "then how it ended: {messages:?}"
    );
    assert!(host.tree().is_empty());
}

/// Input for a cell that shares its standard input with a copy, while there
/// is no memory left: it waits, and arrives whole once there is some
/// (spec `isolation`, "A refused queue loses nothing").
fn input_waits_for_memory() {
    let mut host = Host::new();
    let agent = handles_in(&mut host, &[b"echo"]);
    let writer = handles_in(&mut host, &[b"input", b"agent", b"hello", b"late"]);
    // Its messages are counted, and so not refused.
    let quota = Quota {
        memory: 16 << 20,
        ..Quota::NONE
    };
    assert!(host.set_quota(writer, quota));
    host.grant(Actor::Host, writer, agent, Rights::INPUT, b"agent")
        .expect("input right");
    until_printed(&mut host, writer, "open\n");
    let copy = host.fork(agent, 1).expect("forked")[0];
    // The agent's tables are its own again: without memory for them its own
    // read is refused as it wakes.
    assert!(host.write_file(agent, b"/x", b""));
    go(&mut host, writer);
    // And what comes back meanwhile.
    let all = memory::free_for_cells() + 1024;
    memory::RESERVE.hold(all);
    let waits = || crate::cell::input_waits(agent);
    host.run_until(crate::cell::now_ns() + 5_000_000_000, |_| waits());
    host.run_until(crate::cell::now_ns() + 30_000_000, |_| false);
    assert!(waits() && host.finished(agent).is_none(), "nothing yet");
    memory::RESERVE.release(all);
    host.run_until(crate::cell::now_ns() + 5_000_000_000, |h| {
        h.finished(agent).is_some()
    });
    assert_eq!(output(&host, agent), "echo hello\n", "input arrived");
    assert!(host.kill(writer), "never cut off");
    assert!(host.kill(copy));
    assert!(host.tree().is_empty());
}

/// A cell that never waits gets its input too, also when it runs as the
/// input is sent.
fn input_reaches_a_busy_cell() {
    let mut host = Host::new();
    let mut files = no_files();
    files.host_input().expect("standard input");
    let agent = handles(&mut host, files, &[b"busy"]);
    host.run(|h| h.output(agent).is_some_and(|o| o == b"busy\n"));
    let writer = handles(&mut host, no_files(), &[b"input", b"agent", b"hello"]);
    host.grant(Actor::Host, writer, agent, Rights::INPUT, b"agent")
        .expect("input right");
    host.run(|_| false);
    assert_eq!(output(&host, writer), "sent\n");
    assert_eq!(output(&host, agent), "busy\necho hello\n", "input arrived");
}

/// Spec `cell-hierarchy`, revocation: what was opened through a revoked
/// cell handle ends at once, and the handle refuses every use with
/// `EACCES`.
fn revoked_handles_refuse() {
    let mut host = Host::new();
    let target = spawn(&mut host, "idle", &[]);
    // Its only output comes before the watcher exists, so the stream the
    // watcher opens carries none, on any number of CPUs.
    host.run(|h| h.output(target).is_some_and(|o| o == b"idle\n"));
    let watcher = handles(&mut host, no_files(), &[b"observe", b"t"]);
    let g = host
        .grant(Actor::Host, watcher, target, Rights::OBSERVE, b"t")
        .expect("observe right");
    host.run(|h| h.output(watcher).is_some_and(|o| o == b"observing\n"));
    host.revoke(Actor::Host, g).expect("revoked");
    host.run(|h| h.finished(watcher).is_some());
    assert_eq!(output(&host, watcher), "observing\nend\n", "no last word");
    let late = handles(&mut host, no_files(), &[b"refused", b"t"]);
    assert_eq!(
        host.revoke(Actor::Host, g),
        Err(CapError::NotFound),
        "gone already"
    );
    let g = host
        .grant(Actor::Host, late, target, Rights::OBSERVE, b"t")
        .expect("observe right");
    host.revoke(Actor::Host, g).expect("revoked");
    host.run(|h| h.finished(late).is_some());
    assert_eq!(
        output(&host, late),
        "connect -13 observe -13 input -13\n",
        "a revoked handle"
    );
    assert!(host.kill(target));
    assert!(host.tree().is_empty());
}

/// Design D2: a handle with the control right lets its holder do to the
/// cell what an ancestor may (here kill and suspend it), and is never
/// granted to the cell it names or to a descendant of it.
fn control_handles() {
    let mut host = Host::new();
    let holder = spawn(&mut host, "idle", &[]);
    let target = spawn(&mut host, "idle", &[]);
    let other = spawn(&mut host, "idle", &[]);
    assert!(host.set_limits(
        target,
        Quota {
            memory: 64 * MIB,
            ..Quota::DEFAULT
        },
        4
    ));
    let below = spawn(&mut host, "idle", &[]);
    let spec = Spec {
        limits: Limits {
            memory: 8 * MIB,
            cpu_ns: u64::MAX,
            sockets: 16,
            cells: 0,
        },
        ..Spec::default()
    };
    host.adopt(below, target, spec, Actor::Host)
        .expect("placed");
    let by = Actor::Cell(holder);
    assert_eq!(host.kill_tree(other, by), Err(CapError::Denied));
    assert_eq!(
        host.grant(Actor::Host, target, target, Rights::CONTROL, b"me"),
        Err(CapError::Denied),
        "never on itself"
    );
    assert_eq!(
        host.grant(Actor::Host, below, target, Rights::CONTROL, b"up"),
        Err(CapError::Denied),
        "never up the tree"
    );
    host.grant(Actor::Host, holder, other, Rights::CONTROL, b"other")
        .expect("control right");
    host.grant(Actor::Host, holder, target, Rights::OBSERVE, b"target")
        .expect("observe right");
    assert_eq!(
        host.grant(Actor::Host, holder, target, Rights::CONTROL, b"target"),
        Err(CapError::Exists),
        "a label once per directory"
    );
    assert_eq!(
        host.suspend_tree(target, by).map(|s| s.len()),
        Err(CapError::Denied),
        "observing is not controlling"
    );
    host.run_until(crate::cell::now_ns() + 20_000_000, |_| false);
    let suspended = host
        .suspend_tree(other, by)
        .expect("suspended by its holder");
    assert_eq!(suspended.len(), 1);
    host.grant(Actor::Host, holder, target, Rights::CONTROL, b"t2")
        .expect("control right");
    host.kill_tree(target, by).expect("killed by its holder");
    assert_eq!(host.finished(below).map(|f| f.ending), Some(Ending::Killed));
    assert!(host.kill(holder));
    for (_, snapshot) in &suspended {
        host.drop_snapshot(snapshot);
    }
    assert!(host.tree().is_empty());
}

/// The promote vs exposure rule (design D8, D21): a cell's ancestors are
/// its trusted base, so its handles may let its data reach them; promoted,
/// it leaves them, and a promotion after which a former ancestor's wider
/// egress would reach it through a handle is refused, changing nothing, or,
/// at its parent's end, ends the cell, as one that cannot take its private
/// copies does.
fn promotion_keeps_exposure() {
    let mut host = Host::new();
    let root = spawn(&mut host, "idle", &[]);
    assert!(host.set_limits(
        root,
        Quota {
            memory: 32 * MIB,
            ..Quota::DEFAULT
        },
        8
    ));
    assert!(host.set_egress(root, Egress::Full));
    let narrow = |mib: u64, cells| Spec {
        limits: Limits {
            memory: mib * MIB,
            cpu_ns: u64::MAX,
            sockets: 16,
            cells,
        },
        egress: Egress::None,
        ceiling: Some(Egress::None),
        ..Spec::default()
    };
    let child = spawn(&mut host, "idle", &[]);
    host.adopt(child, root, narrow(4, 0), Actor::Host)
        .expect("placed");
    let g = host
        .grant(Actor::Host, root, child, Rights::OBSERVE, b"child")
        .expect("an ancestor observes");
    let before = host.tree().clone();
    assert_eq!(
        host.reparent(child, HOST, Actor::Host),
        Err(CapError::Denied),
        "promoted, its output would reach a wider egress"
    );
    assert_eq!(*host.tree(), before, "a refused promotion changes nothing");
    host.revoke(Actor::Host, g).expect("revoked");
    host.reparent(child, HOST, Actor::Host).expect("promoted");
    // At its parent's end.
    let parent = spawn(&mut host, "idle", &[]);
    host.adopt(parent, root, narrow(16, 2), Actor::Host)
        .expect("placed");
    let kept = spawn(&mut host, "idle", &[]);
    let promote = Spec {
        on_parent_end: OnParentEnd::Promote,
        ..narrow(4, 0)
    };
    host.adopt(kept, parent, promote, Actor::Host)
        .expect("placed");
    host.grant(Actor::Host, root, kept, Rights::OBSERVE, b"kept")
        .expect("an ancestor observes");
    host.run_until(crate::cell::now_ns() + 20_000_000, |_| false);
    assert!(host.kill(parent));
    assert_eq!(
        host.finished(kept).map(|f| f.ending),
        Some(Ending::Killed),
        "it would have left its ceiling: it ends"
    );
    for cell in [root, child] {
        assert!(host.kill(cell));
    }
    assert!(host.tree().is_empty());
}

/// Designs D8 and D10 of `park-idle-cells` with D3 of `bound-promotion`:
/// at its parent's end, a cell kept under an ancestor with a CPU cap keeps
/// that ancestor as its trusted base, so the ancestor's handle on it,
/// which a promotion out of the domain would refuse, is admitted.
fn promotion_under_a_cap_keeps_handles() {
    let mut host = Host::new();
    let root = spawn(&mut host, "idle", &[]);
    let mut limits = host.tree().get(root).expect("live").limits();
    limits.cells = 4;
    limits.memory = 32 * MIB;
    let capped = Spec {
        limits,
        cpu_max: 500,
        egress: Egress::Full,
        ..Spec::default()
    };
    host.place(root, HOST, capped, 0).expect("a cap");
    let narrow = |mib: u64, cells| Spec {
        limits: Limits {
            memory: mib * MIB,
            cpu_ns: u64::MAX,
            sockets: 16,
            cells,
        },
        egress: Egress::None,
        ceiling: Some(Egress::None),
        cpu_max: 500,
        ..Spec::default()
    };
    let parent = spawn(&mut host, "idle", &[]);
    host.adopt(parent, root, narrow(16, 2), Actor::Host)
        .expect("placed");
    let kept = spawn(&mut host, "idle", &[]);
    let promote = Spec {
        on_parent_end: OnParentEnd::Promote,
        ..narrow(4, 0)
    };
    host.adopt(kept, parent, promote, Actor::Host)
        .expect("placed");
    host.grant(Actor::Host, root, kept, Rights::OBSERVE, b"kept")
        .expect("an ancestor observes");
    host.run_until(crate::cell::now_ns() + 20_000_000, |_| false);
    assert!(host.kill(parent));
    let n = host.tree().get(kept).expect("kept, with its handle");
    assert_eq!(n.parent(), root, "under the capped ancestor");
    assert!(host.finished(kept).is_none(), "still live");
    for cell in [kept, root] {
        assert!(host.kill(cell));
    }
    assert!(host.tree().is_empty());
}

/// Design D10 of `park-idle-cells`: a cell whose two `cascade` children
/// have 513 `promote` children each ends, which promotes 1,026 cells, more
/// than a cell can have children, while handles exist. The one its root
/// observes would leave its ceiling and ends; the other 1,025, with no
/// handle, are kept, whatever the bound of work.
fn more_promoted_than_a_parents_children() {
    const EACH: usize = 513;
    // What each idle copy may take: 1,026 of them fit a 192 MiB VM.
    const LEAF: u64 = 64 << 10;
    let mut host = Host::new();
    let root = spawn(&mut host, "idle", &[]);
    let quota = Quota {
        memory: 80 * MIB,
        ..Quota::DEFAULT
    };
    assert!(host.set_limits(root, quota, 2 * EACH as u32 + 8));
    let wide = Spec {
        limits: host.tree().get(root).expect("live").limits(),
        egress: Egress::Full,
        weight: rhizo_cap::limits::WEIGHT_MAX,
        ..Spec::default()
    };
    host.place(root, HOST, wide, 0).expect("placed");
    let narrow = |cells: u32, on_parent_end| Spec {
        limits: Limits {
            memory: u64::from(cells + 1) * LEAF,
            cpu_ns: u64::MAX,
            sockets: 0,
            cells,
        },
        egress: Egress::None,
        ceiling: Some(Egress::None),
        on_parent_end,
        // Each promoted root takes a part of its root's weight.
        weight: rhizo_cap::limits::WEIGHT_MAX,
        ..Spec::default()
    };
    let place = |host: &mut Host, under, spec| {
        let cell = spawn(host, "idle", &[]);
        host.adopt(cell, under, spec, Actor::Host).expect("placed");
        cell
    };
    let top = place(
        &mut host,
        root,
        narrow(2 * EACH as u32 + 4, OnParentEnd::Cascade),
    );
    let mut kept = Vec::new();
    for _ in 0..2 {
        let mid = place(
            &mut host,
            top,
            narrow(EACH as u32 + 1, OnParentEnd::Cascade),
        );
        let first = place(&mut host, mid, narrow(0, OnParentEnd::Promote));
        host.run_until(crate::cell::now_ns() + 5_000_000, |_| false);
        kept.push(first);
        kept.extend(host.fork(first, EACH - 1).expect("copies"));
    }
    let watched = kept[0];
    host.grant(Actor::Host, root, watched, Rights::OBSERVE, b"watched")
        .expect("an ancestor observes");
    assert!(host.kill(top));
    assert_eq!(
        host.finished(watched).map(|f| f.ending),
        Some(Ending::Killed),
        "it would have left its ceiling: it ends"
    );
    for &cell in &kept[1..] {
        let n = host.tree().get(cell).expect("kept");
        assert!(n.is_root(), "cell {cell} promoted");
        assert!(host.kill(cell));
    }
    assert!(host.kill(root));
    assert!(host.tree().is_empty());
}

/// A `handles` cell in `mode` whose standard input the host writes.
pub(super) fn handles_in(host: &mut Host, args: &[&[u8]]) -> u32 {
    let mut files = no_files();
    files.host_input().expect("standard input");
    handles(host, files, args)
}

/// Runs `host` until live cell `id` printed `text`, then waits until it
/// blocks again (a host operation then finds it where the text says).
pub(super) fn until_printed(host: &mut Host, id: u32, text: &str) {
    host.run(|h| h.finished(id).is_some() || h.output(id).is_some_and(|o| o == text.as_bytes()));
    if let Some(f) = host.finished(id) {
        panic!(
            "cell {id} ended ({:?}) before printing {text:?}: {:?}",
            f.ending,
            String::from_utf8_lossy(&f.output)
        );
    }
    assert_eq!(host.output(id), Some(text.as_bytes()), "cell {id}");
}

/// Goes ahead: one line on cell `id`'s standard input.
pub(super) fn go(host: &mut Host, id: u32) {
    assert!(matches!(host.input(id, Some(b"go\n")), Some(Ok(()))));
}

/// The endpoint grants cell `id` holds.
fn endpoints(host: &mut Host, id: u32) -> Vec<u32> {
    host.held(id)
        .into_iter()
        .filter(|(_, o)| matches!(o, Object::Endpoint(_)))
        .map(|(g, _)| g)
        .collect()
}

/// The tests of task 2.6, one cell group after the other.
fn handles_across_suspend_and_fork() {
    revoked_while_suspended();
    cell_handles_across_suspend_and_load();
    channel_to_a_tool_cell();
    a_copy_without_room_for_a_channel();
    a_copy_without_memory_for_a_message();
    a_bundle_keeps_its_channels();
    a_bundle_without_room_for_its_messages();
    an_edited_file_names_no_endpoint();
}

/// Spec `snapshots`, "Revoked while suspended": a cell holding two
/// channel endpoints is suspended, one grant is revoked, and once resumed
/// the other endpoint carries what was sent meanwhile while the revoked
/// one reads end of file.
fn revoked_while_suspended() {
    let mut host = Host::new();
    let peer = handles_in(&mut host, &[b"accept2"]);
    let holder = handles_in(&mut host, &[b"pair", b"peer"]);
    host.grant(Actor::Host, holder, peer, Rights::MESSAGE, b"peer")
        .expect("message right");
    until_printed(&mut host, holder, "a\n");
    let a = endpoints(&mut host, holder);
    assert_eq!(a.len(), 1, "one channel");
    go(&mut host, holder);
    until_printed(&mut host, holder, "a\nb\n");
    until_printed(&mut host, peer, "accepted\n");
    let b: Vec<u32> = endpoints(&mut host, holder)
        .into_iter()
        .filter(|g| !a.contains(g))
        .collect();
    assert_eq!(b.len(), 1, "a second channel");
    let snapshot = host.suspend(holder).expect("suspended");
    assert_eq!(
        snapshot.handles().handles.len(),
        3,
        "two endpoints, one cell handle"
    );
    go(&mut host, peer);
    host.run(|h| h.finished(peer).is_some());
    assert_eq!(output(&host, peer), "accepted\nsent\n");
    host.revoke(Actor::Host, b[0])
        .expect("revoked while suspended");
    let back = host
        .resume(snapshot, crate::cell::Resume::Eager, true, false)
        .expect("resumed");
    go(&mut host, back);
    host.run(|h| h.finished(back).is_some());
    assert_eq!(output(&host, back), "a meanwhile\nb eof\n");
    assert!(host.tree().is_empty());
}

/// Spec `snapshots`: a cell handle comes back with a cell resumed by the
/// boot that took it, and the handles on the cell follow it; loaded from
/// bytes the cell holds none, unless the host binds its label.
fn cell_handles_across_suspend_and_load() {
    let mut host = Host::new();
    let server = handles(&mut host, no_files(), &[b"serve"]);
    let client = handles_in(&mut host, &[b"later", b"server"]);
    host.grant(Actor::Host, client, server, Rights::MESSAGE, b"server")
        .expect("message right");
    host.grant(Actor::Host, server, client, Rights::OBSERVE, b"client")
        .expect("the server's handle on its client");
    host.run_until(crate::cell::now_ns() + 20_000_000, |_| false);
    let snapshot = host.suspend(client).expect("suspended");
    let bytes = snapshot.export(&crate::memory::DirectMap, crate::arch::mem::crc32c);
    let back = host
        .resume(snapshot, crate::cell::Resume::Lazy, true, false)
        .expect("resumed");
    go(&mut host, back);
    host.run(|h| h.finished(back).is_some() && h.finished(server).is_some());
    assert_eq!(output(&host, back), "reply pong\n", "its handle came back");
    assert_eq!(
        output(&host, server),
        "peer client\ngot ping\nclosed\n",
        "the server's handle followed it"
    );
    // Loaded from bytes: no handle, unless bound.
    let load = |host: &mut Host| {
        let snapshot = Snapshot::from_bytes(
            bytes.clone(),
            crate::arch::user::MACHINE,
            crate::arch::mem::crc32c,
        )
        .expect("decoded");
        let recorded = snapshot.handles();
        let id = host
            .resume(snapshot, crate::cell::Resume::Eager, true, false)
            .expect("loaded");
        (id, recorded)
    };
    let (loaded, _) = load(&mut host);
    assert!(host.held(loaded).is_empty(), "no handle");
    go(&mut host, loaded);
    host.run(|h| h.finished(loaded).is_some());
    assert_eq!(output(&host, loaded), "connect -2\n");
    let server = handles(&mut host, no_files(), &[b"serve"]);
    let (bound, recorded) = load(&mut host);
    assert_eq!(
        host.bind(bound, &recorded, b"elsewhere", server, Rights::MESSAGE),
        Err(CapError::NotFound),
        "only a recorded label"
    );
    host.bind(bound, &recorded, b"server", server, Rights::MESSAGE)
        .expect("bound by the host");
    // A file that records every right gives none the host does not state
    // (change `bind-states-the-rights`).
    let all = [
        Rights::OBSERVE,
        Rights::INPUT,
        Rights::MESSAGE,
        Rights::CONTROL,
    ];
    for stated in [Rights::MESSAGE, Rights::OBSERVE] {
        let (claims, mut every) = load(&mut host);
        for h in &mut every.handles {
            h.rights = all.into_iter().fold(Rights::SIGNAL, Rights::union);
        }
        let g = host
            .bind(claims, &every, b"server", server, stated)
            .expect("bound by the host");
        let mut held = None;
        host.grants_from(g, |id, x| held = held.or((id == g).then(|| x.rights())));
        assert_eq!(held, Some(stated));
        host.kill(claims);
    }
    go(&mut host, bound);
    host.run(|h| h.finished(bound).is_some() && h.finished(server).is_some());
    assert_eq!(output(&host, bound), "reply pong\n", "bound");
    assert!(host.tree().is_empty());
}

/// Spec `fork`, "Channel to a tool cell": the copy of an agent holding a
/// channel to a tool cell and a handle on it with the message right reads
/// end of file on the old channel and opens a new one through its handle,
/// while the agent's channel still works; a channel both of whose ends
/// the agent holds is copied with its messages.
fn channel_to_a_tool_cell() {
    let mut host = Host::new();
    let tool = handles(&mut host, no_files(), &[b"tool"]);
    let agent = handles_in(&mut host, &[b"agent"]);
    host.grant(Actor::Host, agent, tool, Rights::MESSAGE, b"tool")
        .expect("message right");
    host.grant(Actor::Host, agent, agent, Rights::MESSAGE, b"self")
        .expect("a handle on itself");
    until_printed(&mut host, agent, "first re:ping\nready\n");
    let copies = host.fork(agent, 1).expect("forked");
    let copy = copies[0];
    assert_eq!(
        host.held(copy).len(),
        4,
        "two cell handles, the two ends of its own channel"
    );
    go(&mut host, copy);
    // The tool answers the copy's new channel before the agent's old one.
    host.run(|h| h.finished(copy).is_some());
    go(&mut host, agent);
    host.run(|h| [agent, copy, tool].iter().all(|&c| h.finished(c).is_some()));
    assert_eq!(
        output(&host, agent),
        "first re:ping\nready\nold re:again\ninner queued\n"
    );
    assert_eq!(output(&host, copy), "old eof\nnew re:new\ninner queued\n");
    assert_eq!(output(&host, tool), "served\n");
    assert!(host.tree().is_empty());
}

/// Spec `fork`, "What a copy holds": with one socket left in the kernel, a
/// copy gets neither end of the channel its source holds whole, and no
/// grant on it: it reads as reset, as one whose peer is elsewhere.
fn a_copy_without_room_for_a_channel() {
    let mut host = Host::new();
    let tool = handles(&mut host, no_files(), &[b"tool"]);
    let agent = handles_in(&mut host, &[b"agent"]);
    host.grant(Actor::Host, agent, tool, Rights::MESSAGE, b"tool")
        .expect("message right");
    host.grant(Actor::Host, agent, agent, Rights::MESSAGE, b"self")
        .expect("a handle on itself");
    until_printed(&mut host, agent, "first re:ping\nready\n");
    // What a copy takes, before the new ends replace the old ones.
    let before = crate::cell::open_sockets();
    let copy = host.fork(agent, 1).expect("forked")[0];
    let copied = crate::cell::open_sockets() - before;
    assert!(host.kill(copy));
    host.run_until(crate::cell::now_ns() + 20_000_000, |_| false);
    assert_eq!(crate::cell::open_sockets(), before);
    let mut fillers = Vec::new();
    let mut left = rhizo_net::SOCKETS_MAX - before - copied - 1;
    while left > 0 {
        let n = left.min(1000);
        let count = alloc::format!("{n}");
        let filler = handles_in(&mut host, &[b"sockets", count.as_bytes()]);
        assert!(host.set_quota(filler, Quota::NONE));
        until_printed(&mut host, filler, "open\n");
        fillers.push(filler);
        left -= n;
    }
    let copy = host.fork(agent, 1).expect("forked")[0];
    assert_eq!(host.held(copy).len(), 2, "its two cell handles");
    for filler in fillers {
        assert!(host.kill(filler));
    }
    go(&mut host, copy);
    host.run(|h| h.finished(copy).is_some());
    go(&mut host, agent);
    host.run(|h| [agent, copy, tool].iter().all(|&c| h.finished(c).is_some()));
    assert_eq!(output(&host, copy), "old eof\nnew re:new\ninner eof\n");
    assert_eq!(
        output(&host, agent),
        "first re:ping\nready\nold re:again\ninner queued\n"
    );
    assert!(host.tree().is_empty());
}

/// The kernel refuses the memory of the second of three messages queued on
/// a cell's own channel as the cell is forked, then as it is loaded from a
/// bundle: the new cell has no such channel, and reads no conversation with
/// a message missing. A copy with the memory reads all three.
fn a_copy_without_memory_for_a_message() {
    use crate::cell::REFUSED_IN;
    use core::sync::atomic::Ordering::Relaxed;
    const ALL: &str = "inner one\ninner two\ninner three\ninner eof\n";
    let refused = |f: &mut dyn FnMut()| {
        REFUSED_IN.store(2, Relaxed);
        f();
        assert!(REFUSED_IN.swap(0, Relaxed) <= 0, "a refusal");
    };
    let mut host = Host::new();
    let cell = handles_in(&mut host, &[b"queued"]);
    host.grant(Actor::Host, cell, cell, Rights::MESSAGE, b"self")
        .expect("a handle on itself");
    until_printed(&mut host, cell, "ready\n");
    let ends = |host: &mut Host, id, expected: &str| {
        go(host, id);
        host.run(|h| h.finished(id).is_some());
        assert_eq!(output(host, id), expected);
    };
    let open = crate::cell::open_sockets();
    let aside = memory::RESERVE.frames();
    let mut without = 0;
    refused(&mut || without = host.fork(cell, 1).expect("forked")[0]);
    let with = host.fork(cell, 1).expect("forked")[0];
    assert_eq!(memory::RESERVE.frames(), aside, "all of it given back");
    ends(&mut host, without, "inner eof\n");
    ends(&mut host, with, ALL);
    assert_eq!(crate::cell::open_sockets(), open, "nothing left of them");

    let mut members = host.suspend_tree(cell, Actor::Host).expect("suspended");
    let bytes = host.bundle(&mut members).expect("a bundle");
    for (_, snapshot) in &members {
        crate::cell::close_parked(snapshot);
        host.drop_snapshot(snapshot);
    }
    let load = |host: &mut Host| {
        host.load_bundle(&bytes, &mut Binds::default())
            .expect("loaded")[0]
    };
    refused(&mut || without = load(&mut host));
    let with = load(&mut host);
    ends(&mut host, without, "inner eof\n");
    ends(&mut host, with, ALL);
    assert!(host.tree().is_empty());
}

/// A parent running `mode` and its child, with a channel between them and
/// what the parent sent queued on it, suspended.
fn linked(host: &mut Host, mode: &[u8]) -> Vec<(u32, Snapshot)> {
    let parent = handles_in(host, &[mode, b"child"]);
    assert!(host.set_limits(
        parent,
        Quota {
            memory: 64 * MIB,
            ..Quota::DEFAULT
        },
        4
    ));
    let child = handles_in(host, &[b"answer"]);
    let spec = Spec {
        limits: Limits {
            memory: 16 * MIB,
            cpu_ns: u64::MAX,
            sockets: 16,
            cells: 0,
        },
        ..Spec::default()
    };
    host.adopt(child, parent, spec, Actor::Host)
        .expect("placed");
    host.grant(Actor::Host, parent, child, Rights::MESSAGE, b"child")
        .expect("message right");
    until_printed(host, parent, "sent\n");
    until_printed(host, child, "accepted\n");
    let members = host.suspend_tree(parent, Actor::Host).expect("suspended");
    assert_eq!(members.len(), 2);
    members
}

/// The messages waiting between members are asked for too: with room above
/// the kernel's reserve for the members' exports and their bundle, not for a
/// channel full of messages (256 KiB, held four times), the bundle is
/// refused, however far it gets, and nothing changes.
fn a_bundle_without_room_for_its_messages() {
    let mut host = Host::new();
    let mut members = linked(&mut host, b"fill");
    let held: u64 = members.iter().map(|m| m.1.held_bytes()).sum();
    let kept = memory::with_frames(|f| memory::kept_frames(f)).unwrap();
    let room = kept as usize + 2 * held.div_ceil(FRAME_SIZE) as usize;
    let before: Vec<_> = members.iter().map(|m| m.1.handles()).collect();
    for more in [1, 100, 160] {
        let refused = short_of_frames(room + more, || host.bundle(&mut members));
        assert!(refused.is_none(), "no room for the messages: {more}");
        let after: Vec<_> = members.iter().map(|m| m.1.handles()).collect();
        assert!(after == before, "the snapshots as they were: {more}");
    }
    let bytes = host.bundle(&mut members).expect("with room");
    assert!(bytes.len() as u64 > held + (256 << 10), "messages in it");
    for (_, snapshot) in &members {
        crate::cell::close_parked(snapshot);
        host.drop_snapshot(snapshot);
    }
}

/// Design D13, subtree snapshots: a parent and its child, with a channel
/// between them and a message queued on it, suspended and saved as one
/// bundle, load whole: the child under the parent, the channel with its
/// message.
fn a_bundle_keeps_its_channels() {
    let mut host = Host::new();
    let mut members = linked(&mut host, b"send");
    // With room above the kernel's reserve for one copy of its members, not
    // for their exports and the bundle at once, it is refused.
    let held: u64 = members.iter().map(|m| m.1.held_bytes()).sum();
    let kept = memory::with_frames(|f| memory::kept_frames(f)).unwrap();
    let room = kept as usize + held as usize * 3 / 2 / FRAME_SIZE as usize;
    let refused = short_of_frames(room, || host.bundle(&mut members));
    assert!(refused.is_none(), "no room for both");
    let bytes = host.bundle(&mut members).expect("a bundle, with room");
    // The same subtree with a child claiming more than its parent holds.
    members[1].1.set_tree(&Spec {
        limits: Limits {
            memory: 1 << 30,
            cpu_ns: u64::MAX,
            sockets: 16,
            cells: 0,
        },
        ..Spec::default()
    });
    let too_big = host.bundle(&mut members).expect("a second bundle");
    for (_, snapshot) in &members {
        crate::cell::close_parked(snapshot);
        host.drop_snapshot(snapshot);
    }
    drop(members);
    assert!(host.tree().is_empty(), "nothing left of them");
    let ids = host
        .load_bundle(&bytes, &mut Binds::default())
        .expect("loaded whole");
    let [p, c] = ids[..] else {
        panic!("two members: {ids:?}")
    };
    assert_eq!(
        host.tree().get(c).map(|n| n.parent()),
        Some(p),
        "under its parent"
    );
    assert_eq!(
        host.tree().get(p).map(|n| n.limits().memory),
        Some(64 * MIB),
        "the root's limits hold its child's again"
    );
    assert_eq!(
        endpoints(&mut host, c).len(),
        1,
        "its end, granted by the host"
    );
    go(&mut host, c);
    go(&mut host, p);
    host.run(|h| h.finished(p).is_some() && h.finished(c).is_some());
    assert_eq!(output(&host, c), "got hi\n", "the message kept");
    assert_eq!(output(&host, p), "got back\n", "the channel works");
    let mut forged = bytes.clone();
    let at = forged.len() - 5;
    forged[at] ^= 1;
    assert!(
        host.load_bundle(&forged, &mut Binds::default()).is_err(),
        "a damaged bundle"
    );
    assert!(host.tree().is_empty());
    assert!(
        host.load_bundle(&too_big, &mut Binds::default()).is_err(),
        "a child that does not fit"
    );
    assert!(host.tree().is_empty(), "loaded whole or not at all");
}

/// Spec `networking`, "Edited socket type": the file of a suspended cell
/// holding a channel endpoint, changed to call the endpoint's socket a
/// stream and to record no handle, gives the cell loaded from it nothing
/// of the channel; the original then reads the message sent to it.
fn an_edited_file_names_no_endpoint() {
    let mut host = Host::new();
    let holder = handles_in(&mut host, &[b"after", b"link"]);
    let peer = handles_in(&mut host, &[b"after", b"link"]);
    host.grant_channel(
        holder,
        peer,
        Rights::SEND | Rights::RECEIVE | Rights::CARRY,
        b"link",
    )
    .expect("a channel");
    // Both open their end and wait for a line.
    host.run_until(crate::cell::now_ns() + 20_000_000, |_| false);
    let mut original = host.suspend(holder).expect("suspended");
    let crc = crate::arch::mem::crc32c;
    let kept = original.handles();
    assert!(original.set_handles(&Default::default()));
    let mut bytes = original.export(&crate::memory::DirectMap, crc);
    assert!(original.set_handles(&kept));
    let mut records = original.sockets();
    let encode = |records: &[rhizo_net::Record]| {
        let mut b = Vec::new();
        rhizo_net::encode_records(records, &mut b);
        b
    };
    let real = encode(&records);
    let mut edited = 0;
    for r in records.iter_mut().filter(|r| r.parked.is_some()) {
        r.ty = rhizo_net::Type::Stream;
        edited += 1;
    }
    assert!(edited > 0, "its endpoint is parked");
    let at = bytes
        .windows(real.len())
        .position(|w| w == real)
        .expect("its socket records");
    bytes[at..at + real.len()].copy_from_slice(&encode(&records));
    let body = bytes.len() - 4;
    let sum = crc(&bytes[..body]).to_le_bytes();
    bytes[body..].copy_from_slice(&sum);
    let forged = Snapshot::from_bytes(bytes, crate::arch::user::MACHINE, crc).expect("decoded");
    let mut ends = Vec::new();
    for snapshot in [forged, original] {
        let id = host
            .resume(snapshot, crate::cell::Resume::Eager, true, false)
            .expect("resumed");
        go(&mut host, id);
        host.run(|h| h.finished(id).is_some());
        ends.push(output(&host, id));
    }
    // The copy's is a stream that was reset: its write raises SIGPIPE. The
    // original's is whole: empty, open, and its peer there to write to.
    assert_eq!(
        ends,
        ["after read -104", "after read -11 write 1\n"],
        "the edited file's cell, then the original"
    );
    go(&mut host, peer);
    host.run(|h| h.finished(peer).is_some());
    assert_eq!(output(&host, peer), "after read 0 write -32\n");
    assert!(host.tree().is_empty());
}

/// A `relay` cell with `args`.
fn relay(host: &mut Host, args: &[&[u8]]) -> u32 {
    let mut argv = alloc::vec![&b"relay"[..]];
    argv.extend_from_slice(args);
    host.spawn_with_files(
        crate::cell::test_image("relay"),
        &argv,
        no_files(),
        true,
        false,
    )
    .expect("spawn relay")
}

/// Spec `networking`, "Tool server behind a channel" and "No message
/// right": an unmodified TCP server and its client, each in a cell of its
/// own and each on port 7700 of its own loopback network, talk through
/// relays and one channel per connection, a 100,000-byte request
/// included; a client whose relay holds no message right on the server
/// has its connection closed with nothing received, and the server sees
/// none. That client writes only once its relay closed the connection:
/// its write then fails with `EPIPE`, which ends nothing in a relay
/// cell (it ignores `SIGPIPE`), and it reads the end.
fn tcp_tool_server_behind_a_channel() {
    let mut host = Host::new();
    let tool = relay(&mut host, &[b"connect", b"7700", b"tool", b"7700"]);
    let client = relay(
        &mut host,
        &[b"listen", b"7700", b"tool", b"client", b"7700"],
    );
    let stranger = relay(
        &mut host,
        &[b"listen", b"7700", b"tool", b"late-client", b"7700"],
    );
    host.grant(Actor::Host, client, tool, Rights::MESSAGE, b"tool")
        .expect("message right");
    host.grant(Actor::Host, stranger, tool, Rights::OBSERVE, b"tool")
        .expect("a handle without the message right");
    host.run(|h| h.finished(client).is_some() && h.finished(stranger).is_some());
    assert_eq!(
        output(&host, client),
        "reply re:ping\nbig ok\nreply re:again\n",
        "the client"
    );
    assert_eq!(
        output(&host, stranger),
        "relay refused -13\nreply eof\n",
        "no channel, no connection"
    );
    for id in [client, stranger] {
        assert_eq!(ended(&host, id).0, Ending::Exit(0), "cell {id}");
    }
    // Each connection ends at the server once the client closed it.
    until_printed(&mut host, tool, "conn 1 lines 2\nconn 2 lines 1\n");
    assert!(host.kill(tool));
    assert!(host.tree().is_empty());
}

/// Spec `cell-hierarchy`, "Failures leave a consistent tree": a copy a cell
/// asks for that is refused once it was made, for whatever reason, leaves as
/// much set aside as before.
fn a_refused_child_gives_its_limit_back() {
    let mut host = Host::new();
    let asker = spawn(&mut host, "asker", &[b"refused-child"]);
    host.grant_kernel(asker, rhizo_control::cell::kernel::ALL)
        .expect("a kernel endpoint");
    let limits = Limits {
        memory: 32 * MIB,
        cpu_ns: u64::MAX,
        sockets: 64,
        cells: 1,
    };
    let spec = Spec {
        limits,
        ..Spec::default()
    };
    host.place(asker, HOST, spec, 0).expect("placed");
    let until_asleep = |host: &mut Host| {
        while !host.asleep(asker) {
            host.step();
        }
    };
    until_asleep(&mut host);
    // What is set aside, and what the asker has used of its own limit.
    let promised =
        |host: &mut Host| memory::RESERVE.frames() + host.charged_frames(asker).expect("live");
    let mut left = Vec::new();
    for n in 0..4 {
        if n == 3 {
            // Until its files take no more.
            let mut full =
                |i: &u32| !host.write_file(asker, alloc::format!("/{i}").as_bytes(), b"");
            assert!((0..1 << 16).any(|i| full(&i)));
        }
        let had = promised(&mut host);
        assert!(host.wake(asker));
        host.step();
        until_asleep(&mut host);
        left.push(promised(&mut host) as i64 - had as i64);
    }
    let out = String::from_utf8_lossy(host.output(asker).expect("live")).into_owned();
    let refused: Vec<&str> = out.lines().filter(|l| l.starts_with("refused")).collect();
    // EACCES, EEXIST twice, ENOMEM.
    let want = ["refused 13", "refused 17", "refused 17", "refused 12"];
    assert_eq!((left, refused), (alloc::vec![0; 4], want.to_vec()));
    assert_eq!(host.tree().len(), 1, "no child");
    assert!(host.kill(asker));
}
