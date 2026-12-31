//! Modules (spec `cell-modules`, change `add-cell-modules`).

use super::*;
use crate::cell::{COPIED, now_ns};
use core::sync::atomic::Ordering;
use rhizo_cap::modules::{Approver, Budget, Caps, Entry, Policy};
use rhizo_cap::{Actor, Egress, Error as TreeError, Label, Limits, Spec};
use rhizo_cell::quota::Quota;

/// This area's tests, in execution order.
pub(super) const ALL: &[TestCase] = &[
    ktest_case!(modules_are_child_cells),
    ktest_case!(only_a_published_template_lends_its_pages),
    ktest_case!(a_module_takes_an_identifier),
    ktest_case!(module_budgets_are_set_aside),
    ktest_case!(a_module_runs_beside_a_greedy_neighbour),
    ktest_case!(limits_change_in_a_full_machine),
    ktest_case!(modules_spend_their_cpu_time, 25),
    ktest_case!(a_resumed_agent_goes_on_adding),
    ktest_case!(a_suspension_gives_back_nothing_revoked),
    ktest_case!(no_request_is_lost_to_a_suspension),
    ktest_case!(module_approvals),
    ktest_case!(root_adds_need_the_operator),
    ktest_case!(an_add_waits_for_no_former_parent),
    ktest_case!(approvals_are_of_the_module_shown),
    ktest_case!(an_approval_names_what_was_shown_and_holds_once),
    ktest_case!(a_waiting_delegation_shows_what_is_charged),
    ktest_case!(channels_of_ended_modules_count_in_the_budget),
    ktest_case!(module_child_asks_its_agent),
    ktest_case!(delegated_grandchildren),
    ktest_case!(a_delegated_modules_adds_wait_for_the_operator),
    ktest_case!(exec_module),
    ktest_case!(file_only_module),
    ktest_case!(files_of_an_unloaded_module_stay_the_hosts),
    ktest_case!(delta_module_shares_its_base),
    ktest_case!(a_delta_keeps_its_pages_when_its_base_moves),
    ktest_case!(requests_grants_no_internet),
    ktest_case!(module_refusals),
    ktest_case!(child_policy_is_a_subset),
    ktest_case!(module_requests_fuzzed),
    ktest_case!(lockfile_requests_wait_for_the_host),
    ktest_case!(no_lockfile_is_lost_to_a_full_reply),
];

const MIB: u64 = 1 << 20;

/// Spec `cell-modules`, "Modules are connected child cells" and "Module
/// requests" (task 1.2, design D1 and D2): a cell with a module policy adds
/// `python` through its kernel endpoint and talks to it over
/// `chan/<label>`; the module is its module child, carved from its module
/// budget. A label in use, a module its policy does not name, one not
/// loaded, a version its entry does not allow, one over its entry's cap,
/// one asking for egress the cell lacks and one past the budget's children
/// are refused, each making no cell. Killing a module gives its budget
/// back, and the module of a dropped template is no longer there
/// (`ENOENT`). Everything comes back when they end.
fn modules_are_child_cells() {
    adds();
    let before = memory_balance();
    adds();
    assert_eq!(memory_balance(), before, "every frame came back");
}

/// Spec `cell-hierarchy`, "Unpublished template in another domain": a module
/// of 2 MiB shares its template's pages for as long as that is published,
/// also with the kernel's kept pages dropped, with page tables of its own
/// after a move, published again, and made of a copy that ran and wrote. A
/// page it wipes is its own, and withdrawn it shares none. Each copy is also
/// checked page by page, as in every test build.
fn only_a_published_template_lends_its_pages() {
    const PAGES: u64 = 2 * MIB / FRAME_SIZE;
    let (before, _) = memory_balance();
    let mut owned = Host::new();
    let host = &mut owned;
    // The frames copied for a cell that adds `python` and `lua`, made of
    // `template`; and the cells.
    let adds = |host: &mut Host, template: u32| {
        let (agent, echo) = agent_with_a_budget(host);
        let least = Limits {
            memory: 6 * MIB,
            ..MIN
        };
        host.load_module(template, b"lua", b"", &[0; 64], false, Egress::None, least)
            .expect("a module");
        (agent, echo)
    };
    let copied = |host: &mut Host, (agent, echo): (u32, u32)| {
        let was = COPIED.load(Ordering::Relaxed);
        assert!(host.write_file(agent, b"/go", b""));
        host.run(|h| h.output(agent).is_some_and(|o| o.ends_with(b"done\n")));
        let copied = COPIED.load(Ordering::Relaxed) - was;
        let out = host.output(agent).expect("live");
        assert!(
            out.windows(11).any(|w| w == b"\nmissing 0\n"),
            "`lua` added"
        );
        host.kill_tree(agent, Actor::Host).expect("ended");
        host.run(|h| h.tree().get(agent).is_none());
        host.unload_module(b"python", b"3.13").expect("loaded");
        host.unload_module(b"lua", b"").expect("loaded");
        assert!(host.drop_template(echo));
        copied
    };
    let shares = |copied: u64, way: &str| assert!(copied < PAGES / 8, "{way}: {copied} copied");

    let writer = |host: &mut Host| {
        let id = spawn(host, "scoped", &[b"write", b"2"]);
        host.run_to_pause(id, b"ready", Pause::Waits)
            .unwrap_or_else(|why| panic!("{why}"));
        id
    };
    let template = writer(host);
    assert!(host.freeze(template));
    let cells = adds(host, template);
    shares(copied(host, cells), "published");

    crate::cell::drop_images();
    let cells = adds(host, template);
    shares(copied(host, cells), "with nothing kept");

    // A copy shares its page tables, so the move gives it others.
    let holder = host
        .spawn_from_template(template, true, false)
        .expect("a copy");
    let parent = spawn(host, "idle", &[]);
    assert!(host.set_limits(parent, limit(16), 4));
    let limits = Limits {
        memory: 8 * MIB,
        ..MIN
    };
    let spec = Spec {
        limits,
        ..Spec::default()
    };
    host.adopt(template, parent, spec, Actor::Host)
        .expect("moved");
    let cells = adds(host, template);
    shares(copied(host, cells), "with tables of its own");

    let cells = adds(host, template);
    assert!(host.withdraw(template));
    let all = copied(host, cells);
    assert!(all >= PAGES, "withdrawn: {all} copied");
    let cells = adds(host, template); // publishes it
    shares(copied(host, cells), "published again");

    // The copy writes every page once it runs, and says so.
    host.run(|h| h.output(holder).is_some_and(|o| o.ends_with(b"written\n")));
    assert!(host.freeze(holder));
    let cells = adds(host, holder);
    shares(copied(host, cells), "a copy that wrote");

    let wiped = spawn(host, "parts", &[b"refill"]);
    // It yields after the line, then ends: held there, on this CPU alone.
    host.run_to_pause(wiped, b"marked", Pause::Slice)
        .unwrap_or_else(|why| panic!("{why}"));
    assert!(host.freeze(wiped));
    let cells = adds(host, wiped);
    let all = copied(host, cells);
    assert!(all >= PAGES - PAGES / 8, "wiped: {all} copied");

    assert!(host.kill(parent));
    host.run(|h| h.finished(parent).is_some());
    for t in [template, holder, wiped] {
        host.drop_template(t);
    }
    drop(owned);
    assert_eq!(memory_balance().0, before, "every frame came back");
}

/// A cell of 48 MiB, 16 of them for its modules, `python` among them, and
/// the template of that one. It adds them once it has the file `/go`.
fn agent_with_a_budget(host: &mut Host) -> (u32, u32) {
    use rhizo_control::cell::kernel;
    let agent = spawn(host, "asker", &[b"modules", b"wait"]);
    assert!(host.set_limits(agent, limit(48), 4), "limits");
    host.set_modules(agent, budget(16)).expect("a policy");
    host.grant_kernel(agent, kernel::MODULES)
        .expect("kernel endpoint");
    let echo = spawn(host, "handles", &[b"echoes", b"parent"]);
    assert!(host.freeze(echo));
    host.load_module(echo, b"python", b"3.13", &[0; 64], false, Egress::None, MIN)
        .expect("a module");
    (agent, echo)
}

/// A copy of `template` that an agent, the second of the two, adds as the
/// module `lua`.
pub(super) fn adds_a_copy(host: &mut Host, template: u32) -> (u32, u32) {
    let (agent, _) = agent_with_a_budget(host);
    let least = Limits {
        memory: 6 * MIB,
        ..MIN
    };
    host.load_module(template, b"lua", b"", &[0; 64], false, Egress::None, least)
        .expect("a module");
    assert!(host.write_file(agent, b"/go", b""));
    let label = Label::new(b"lua").expect("a label");
    let lua = |h: &Host| {
        let mut children = h.tree().children(agent);
        children.find(|&c| h.tree().get(c).is_some_and(|n| *n.label() == label))
    };
    host.run(|h| lua(h).is_some());
    (lua(host).expect("added"), agent)
}

fn limit(mib: u64) -> Quota {
    Quota {
        memory: mib * MIB,
        sockets: 64,
        ..Quota::DEFAULT
    }
}

/// A policy for `python` and `lua` with a budget of two modules in `mib` MiB.
pub(super) fn budget(mib: u64) -> Policy {
    let budget = Budget {
        children: 2,
        memory: mib * MIB,
        cpu_ns: u64::MAX,
        sockets: 8,
    };
    let entries = [entry(b"python", b"3", None), entry(b"lua", b"", None)];
    Policy::new(budget, Approver::Host, &entries).expect("a policy")
}

/// A cell that takes memory until refused, and keeps it.
fn greedy(host: &mut Host) -> u32 {
    let hog = spawn(host, "hog", &[b"hold"]);
    host.run(|h| h.output(hog) == Some(b"exhausted\n"));
    hog
}

/// Spec `cell-hierarchy`, "Reserved roots": the limits of the reserved
/// roots, less what their cells use, are set aside whole after each way a
/// module budget comes, changes and goes, and what copies of them count
/// twice besides (change `count-inherited-memory`).
fn module_budgets_are_set_aside() {
    let mut host = Host::new();
    let host = &mut host;
    // `cells` live under roots of `mib` MiB together, `more` frames in use
    // by a suspended one. What their queues count stays set aside besides
    // (change `keep-room-for-queues`), so it is left out here.
    let whole = |host: &mut Host, mib: u64, cells: &[u32], more: u64, when: &str| {
        // What a snapshot still holds of a resumed one is in use too.
        let used = |&c: &u32| host.charged_frames(c).expect("live") + host.frames_to_come(c);
        let used: u64 = cells.iter().map(used).sum::<u64>() + more;
        let twice = hierarchy::counted_twice(host, cells.iter().copied());
        let set = memory::RESERVE.promised() - twice;
        assert_eq!(set + used, mib * MIB / FRAME_SIZE, "{when}");
    };
    let (agent, echo) = agent_with_a_budget(host);
    whole(host, 48, &[agent], 0, "given");
    // `lua` cannot take the 2 MiB it wipes within its limit.
    let big = spawn(host, "asker", &[b"secret"]);
    host.run_to_pause(big, b"ready", Pause::Waits)
        .unwrap_or_else(|why| panic!("{why}"));
    assert!(host.freeze(big));
    let least = Limits { memory: MIB, ..MIN };
    host.load_module(big, b"lua", b"", &[0; 64], false, Egress::None, least)
        .expect("a module");
    assert!(host.write_file(agent, b"/go", b""));
    host.run(|h| h.output(agent).is_some_and(|o| o.ends_with(b"done\n")));
    let added: Vec<u32> = host.tree().children(agent).collect();
    let [one, two] = added[..] else {
        panic!("{added:?}, not two modules")
    };
    whole(host, 48, &[agent, one, two], 0, "two added");
    let out = host.output(agent).expect("live");
    assert!(
        out.windows(11).any(|w| w == b"\nmissing 12"),
        "one refused once it was in the tree"
    );
    assert!(host.kill(one));
    host.run(|h| h.finished(one).is_some());
    whole(host, 48, &[agent, two], 0, "one ended");
    let copy = host.fork(agent, 1).expect("a copy")[0];
    whole(
        host,
        96,
        &[agent, two, copy],
        0,
        "copied without its modules",
    );
    assert!(host.kill(copy));
    for mib in [24, 8] {
        host.set_modules(agent, budget(mib))
            .expect("another budget");
        whole(host, 48, &[agent, two], 0, "the budget changed");
    }
    for mib in [64, 40] {
        assert!(host.set_limits(agent, limit(mib), 4));
        whole(host, mib, &[agent, two], 0, "the limit changed");
    }
    // Saved whole and loaded, the root has no budget; its limit is whole.
    let mut members = host.suspend_tree(agent, Actor::Host).expect("suspended");
    let bytes = host.bundle(&mut members).expect("a bundle");
    for (_, snapshot) in &members {
        crate::cell::close_parked(snapshot);
        host.drop_snapshot(snapshot);
    }
    drop(members);
    assert_eq!(memory::RESERVE.frames(), 0, "saved");
    let loaded = (host.load_bundle(&bytes, &mut Default::default())).expect("loaded");
    whole(host, 40, &loaded, 0, "loaded with a module");
    let agent = loaded[0];
    host.set_modules(agent, budget(8)).expect("a policy");
    whole(host, 40, &loaded, 0, "given a budget again");
    assert!(host.kill(agent));
    host.run(|h| h.tree().get(agent).is_none());
    assert_eq!(memory::RESERVE.frames(), 0, "ended");
    assert!(host.drop_template(echo) && host.drop_template(big));

    let agent = spawn(host, "idle", &[]);
    assert!(host.set_limits(agent, limit(24), 4));
    host.set_modules(agent, budget(8)).expect("a policy");
    assert!(
        !host.set_limits(agent, Quota::NONE, 4),
        "no budget without a limit"
    );
    let copy = host.fork(agent, 1).expect("a copy")[0];
    whole(host, 48, &[agent, copy], 0, "copied");
    let was = host.charged_frames(copy).expect("live");
    let snapshot = host.suspend(copy).expect("suspended");
    // A copy counts what it shares until its page tables are gone.
    let used = host.charged_frames(copy).expect("suspended");
    assert!((was - 8..was).contains(&used), "{used} of {was}");
    whole(host, 48, &[agent], used, "suspended");
    host.set_modules(copy, budget(12)).expect("another budget");
    whole(host, 48, &[agent], used, "changed while suspended");
    let copy = (host.resume(snapshot, Resume::Lazy, true, false)).expect("resumed");
    whole(host, 48, &[agent, copy], 0, "resumed");

    // A template takes nothing more; what is made of it does.
    assert!(host.freeze(copy));
    whole(host, 24, &[agent], 0, "frozen");
    let forked = (host.spawn_from_template(copy, true, false)).expect("a copy");
    whole(host, 48, &[agent, forked], 0, "of a template");
    let snapshot = host.template_snapshot(copy).expect("a snapshot");
    let restored = (host.resume(snapshot, Resume::Eager, true, false)).expect("restored");
    whole(host, 72, &[agent, forked, restored], 0, "of its snapshot");
    assert!(host.kill(forked) && host.kill(restored));
    host.run_until(now_ns() + 1_000_000, |_| false);

    // From a file it has no budget; the host places it with one.
    let snapshot = host.template_snapshot(copy).expect("a snapshot");
    let bytes = snapshot.export(&DirectMap, arch::mem::crc32c);
    drop(snapshot);
    assert!(host.drop_template(copy));
    let crc = arch::mem::crc32c;
    let snapshot = Snapshot::from_bytes(bytes, arch::user::MACHINE, crc).expect("valid");
    let loaded = (host.resume(snapshot, Resume::Eager, true, false)).expect("loaded");
    let spec = Spec {
        limits: Limits {
            memory: 24 * MIB,
            cpu_ns: u64::MAX,
            sockets: 16,
            cells: 4,
        },
        modules: budget(8),
        ..Spec::default()
    };
    host.place(loaded, rhizo_cap::HOST, spec.clone(), 0)
        .expect("placed");
    whole(host, 48, &[agent, loaded], 0, "loaded");

    // Under a parent, whose limit holds it whole, and out again.
    let parent = spawn(host, "idle", &[]);
    assert!(host.set_limits(parent, limit(40), 8));
    host.set_modules(parent, budget(8)).expect("a policy");
    host.place(loaded, parent, spec, 0).expect("placed");
    whole(host, 64, &[agent, parent, loaded], 0, "placed under");
    host.reparent(loaded, rhizo_cap::HOST, Actor::Host)
        .expect("moved");
    whole(host, 88, &[agent, parent, loaded], 0, "made a root");
    host.reparent(loaded, parent, Actor::Host).expect("moved");
    whole(host, 64, &[agent, parent, loaded], 0, "moved back under");
    for id in [agent, parent] {
        assert!(host.kill(id));
    }
    host.run(|h| h.tree().is_empty());
    assert_eq!(memory::RESERVE.frames(), 0, "all ended");
}

/// Spec `cell-hierarchy`, "Budget not used yet": a neighbour without a
/// limit takes memory until refused, and a module of the reserved cell's
/// budget is made and runs all the same.
fn a_module_runs_beside_a_greedy_neighbour() {
    let mut host = Host::new();
    let (agent, echo) = agent_with_a_budget(&mut host);
    let hog = greedy(&mut host);
    assert!(host.write_file(agent, b"/go", b""));
    host.run_until(now_ns() + 10_000_000_000, |h| {
        h.finished(agent).is_some() || h.output(agent).is_some_and(|o| o.ends_with(b"done\n"))
    });
    let said = host.output(agent).unwrap_or_default();
    let said = alloc::string::String::from_utf8_lossy(said).into_owned();
    assert!(
        said.contains("add 0 2\npy ping\n"),
        "{said:?}, {:?}",
        host.take_finished()
            .iter()
            .map(|f| alloc::string::String::from_utf8_lossy(&f.output).into_owned())
            .collect::<Vec<_>>()
    );
    assert!(host.kill(agent) && host.kill(hog));
    assert!(host.drop_template(echo));
}

/// Spec `cell-hierarchy`, "Reserved roots": roots with module budgets are
/// admitted while their whole limits fit, and no more; with nothing else
/// free, a limit is lowered, and raised again to what the machine still
/// holds, no further.
fn limits_change_in_a_full_machine() {
    let mut host = Host::new();
    crate::cell::drop_images();
    let room = memory::free_for_cells() * FRAME_SIZE;
    let mut roots = Vec::new();
    loop {
        let root = spawn(&mut host, "idle", &[]);
        let admitted = host.set_limits(root, limit(24), 4);
        roots.push(root);
        if !admitted {
            break;
        }
        host.set_modules(root, budget(16)).expect("a policy");
    }
    let admitted = roots.len() as u64 - 1;
    assert!(admitted * 24 * MIB <= room, "{admitted} in {room} bytes");
    for root in roots {
        assert!(host.kill(root));
    }
    let (agent, echo) = agent_with_a_budget(&mut host);
    let late = spawn(&mut host, "idle", &[]);
    let hog = greedy(&mut host);
    assert!(!host.set_limits(late, limit(8), 0), "the modules' memory");
    assert!(!host.set_limits(agent, limit(49), 4), "nothing more");
    assert!(host.set_limits(agent, limit(40), 4), "lowered");
    assert!(host.set_limits(agent, limit(46), 4), "raised within it");
    assert!(host.set_limits(agent, limit(32), 4), "lowered again");
    assert!(host.set_limits(late, limit(8), 0), "what that left");
    for id in [agent, late, hog] {
        assert!(host.kill(id));
    }
    assert!(host.drop_template(echo));
}

/// An entry for `module` at version prefix `version`, capped at `mib` MiB
/// (`None`: no cap).
pub(super) fn entry(module: &[u8], version: &[u8], mib: Option<u64>) -> Entry {
    Entry {
        module: Label::new(module).expect("a label"),
        version: Label::new(version).expect("a label"),
        caps: Caps {
            memory: mib.map_or(u64::MAX, |m| m * MIB),
            ..Caps::NONE
        },
        ask: false,
        egress_granted: false,
        unsigned: false,
    }
}

/// Hostile, spec `cells`, "A cell leaves the host identifiers": past the
/// half, an `add` is refused with `EDQUOT` (122).
fn a_module_takes_an_identifier() {
    let mut host = Host::new();
    let agent = spawn(&mut host, "asker", &[b"once"]);
    let limits = Quota {
        memory: 64 * MIB,
        ..Quota::DEFAULT
    };
    assert!(host.set_limits(agent, limits, 4));
    let entries = [entry(b"python", b"3", None)];
    let policy = Policy::new(ONE, Approver::Host, &entries).expect("a policy");
    host.set_modules(agent, policy).expect("a module policy");
    host.grant_kernel(agent, rhizo_control::cell::kernel::MODULES)
        .expect("kernel endpoint");
    let echo = spawn(&mut host, "handles", &[b"echoes", b"parent"]);
    assert!(host.freeze(echo));
    host.load_module(echo, b"python", b"3.13", &[0; 64], false, Egress::None, MIN)
        .expect("a module");
    let next = crate::cell::set_next_id(1 << 31);
    host.run(|h| h.output(agent).is_some_and(|o| o.ends_with(b"done\n")));
    crate::cell::set_next_id(next);
    assert_eq!(
        host.output(agent),
        Some(&b"kernel 0\nfirst 122\ndone\n"[..])
    );
    assert!(host.kill(agent));
}

/// One round of [`modules_are_child_cells`].
fn adds() {
    use rhizo_control::cell::kernel;
    let mut host = Host::new();
    let agent = spawn(&mut host, "asker", &[b"modules"]);
    let limits = Quota {
        memory: 64 * MIB,
        sockets: 64,
        ..Quota::DEFAULT
    };
    assert!(host.set_limits(agent, limits, 4), "limits for its modules");
    let budget = Budget {
        children: 2,
        memory: 16 * MIB,
        cpu_ns: u64::MAX,
        sockets: 8,
    };
    let entries = [
        entry(b"python", b"3", None),
        entry(b"lua", b"", None),
        entry(b"big", b"", Some(4)),
        entry(b"net", b"", None),
    ];
    let policy = Policy::new(budget, Approver::Host, &entries).expect("a policy");
    let own = |h: &Host| h.tree().own(agent).expect("agent").memory;
    let whole = own(&host);
    host.set_modules(agent, policy).expect("a module policy");
    assert_eq!(own(&host), whole - 16 * MIB, "the budget is reserved");
    host.grant_kernel(agent, kernel::MODULES)
        .expect("kernel endpoint");
    // One template, in a domain of its own, loaded as three modules.
    let echo = spawn(&mut host, "handles", &[b"echoes", b"parent"]);
    assert!(host.freeze(echo));
    let min = Limits {
        memory: 4 * MIB,
        cpu_ns: 0,
        sockets: 2,
        cells: 0,
    };
    let big = Limits {
        memory: 8 * MIB,
        ..min
    };
    for (name, egress, least) in [
        (&b"python"[..], Egress::None, min),
        (b"big", Egress::None, big),
        (b"net", Egress::Full, min),
    ] {
        host.load_module(echo, name, b"3.13", &[0; 64], false, egress, least)
            .expect("a module");
    }
    assert_eq!(
        host.load_module(echo, b"python", b"3.13", &[0; 64], false, Egress::None, min),
        Err(TreeError::Exists),
        "one module per name and version"
    );
    host.run(|h| h.output(agent).is_some_and(|o| o.ends_with(b"done\n")));
    let tree = host.tree();
    let children: Vec<u32> = tree.children(agent).collect();
    assert_eq!(children.len(), 2, "a cell for each module added");
    for &c in &children {
        let n = tree.get(c).expect("a module child");
        assert!(n.is_module());
        assert_eq!(n.limits().memory, 4 * MIB, "the module's least limits");
    }
    let left = |h: &Host| h.tree().modules_left(agent).expect("agent");
    assert_eq!(left(&host).children, 0);
    assert!(host.kill(children[0]));
    host.run(|h| h.finished(children[0]).is_some());
    assert_eq!(left(&host).children, 1, "a killed module gives back");
    assert_eq!(left(&host).memory, 12 * MIB);
    assert!(host.drop_template(echo));
    assert!(host.wake(agent));
    host.run(|h| {
        h.output(agent)
            .is_some_and(|o| o.ends_with(b"\n") && o.windows(7).any(|w| w == b"dropped"))
    });
    assert!(host.kill(agent));
    host.run(|_| false);
    assert_eq!(
        ended(&host, agent),
        (
            Ending::Killed,
            "kernel 0\nadd 0 2\npy ping\nagain 17\nunlisted 13\nmissing 2\n\
             old 13\ncapped 122\nwide 13\nsecond 0 3\nthird 122\ndone\n\
             dropped 2\n"
                .into()
        )
    );
    assert_eq!(
        host.load_module(echo, b"python", b"3.14", &[0; 64], false, Egress::None, min),
        Err(TreeError::NotFound),
        "no template to load"
    );
    assert!(host.tree().is_empty());
}

/// Spec `cell-modules`, "Module CPU time is spent" and "No module time goes
/// unpaid": an agent adds a spinning module over and over, whichever way
/// each ends. What each used is gone from the module budget and from the
/// agent's limit, what the agent may use itself stays, and the add that no
/// longer fits is refused (`EDQUOT`). An agent saved or resumed on the way
/// has what is left.
fn modules_spend_their_cpu_time() {
    let rounds = add_until_refused(2_000_000_000, 400_000_000, false);
    assert!(rounds >= 5, "{rounds} modules for two seconds of CPU time");
    add_until_refused(2_000_000_000, 400_000_000, true);
    assert_eq!(crate::cell::open_sockets(), 0);
}

/// The same when each module has the least CPU time there is and ends past
/// its limit. Under `-icount` only (step `ktest-icount`): the agent has 50 ms
/// for itself, and what a host stops the VM for counts as its time.
pub(super) fn the_shortest_modules_spend_their_cpu_time() {
    let rounds = add_until_refused(50_000_000, 1, false);
    assert!(rounds >= 1, "none fits");
    assert_eq!(crate::cell::open_sockets(), 0);
}

/// One agent with `budget` ns of CPU time for modules of `each` ns, as in
/// [`modules_spend_their_cpu_time`]: how many it added. To `save`: saved,
/// resumed and ended after two.
fn add_until_refused(budget: u64, each: u64, save: bool) -> usize {
    use rhizo_control::cell::kernel;
    const SPIN: u64 = 20_000_000;
    let mut host = Host::new();
    let mut ns = [0u8; 20];
    let mut at = ns.len();
    let mut n = each;
    while at == ns.len() || n != 0 {
        at -= 1;
        ns[at] = b'0' + (n % 10) as u8;
        n /= 10;
    }
    let agent = spawn(&mut host, "asker", &[b"again", &ns[at..]]);
    let quota = Quota {
        cpu_ns: 2 * budget,
        ..limit(48)
    };
    assert!(host.set_limits(agent, quota, 4), "limits");
    let policy = Budget {
        children: 2,
        memory: 16 * MIB,
        cpu_ns: budget,
        sockets: 8,
    };
    let entries = [entry(b"python", b"3", None)];
    let policy = Policy::new(policy, Approver::Host, &entries).expect("a policy");
    host.set_modules(agent, policy).expect("a policy");
    host.grant_kernel(agent, kernel::MODULES)
        .expect("kernel endpoint");
    let spin = spawn(&mut host, "spin", &[]);
    assert!(host.freeze(spin));
    host.load_module(spin, b"python", b"3.13", &[0; 64], false, Egress::None, MIN)
        .expect("a module");
    let left = |host: &Host, agent| {
        let tree = host.tree();
        (
            tree.modules_left(agent).expect("agent").cpu_ns,
            tree.own(agent).expect("agent").cpu_ns,
            tree.get(agent).expect("agent").limits().cpu_ns,
        )
    };
    let lines = |h: &mut Host, agent| {
        h.output(agent)
            .map_or(0, |o| o.iter().filter(|&&b| b == b'\n').count())
    };
    let (_, own, _) = left(&host, agent);
    let (mut rounds, mut told) = (0, 0);
    loop {
        let before = left(&host, agent);
        // One with little CPU time may be over before the agent tells of it.
        let mut module = None;
        host.run(|h| {
            module = module.or(h.tree().children(agent).next());
            lines(h, agent) > told || h.finished(agent).is_some()
        });
        if !host.output(agent).is_some_and(|o| o.ends_with(b"add 0\n")) {
            break;
        }
        let module = module.expect("seen before it ended");
        // One slice at a time, so nothing runs past what is read here.
        let mut used = 0;
        let until = |host: &mut Host, id, ns| {
            while let Some(used) = host.cpu_ns(id) {
                if used >= ns {
                    return used;
                }
                host.step();
            }
            host.finished(id).expect("ended").cpu_ns
        };
        match rounds % 4 {
            _ if each < SPIN => used += until(&mut host, module, u64::MAX),
            0 => {
                used += until(&mut host, module, SPIN);
                assert!(host.kill(module));
            }
            1 => {
                used += until(&mut host, module, SPIN);
                let snapshot = host.suspend(module).expect("suspended");
                crate::cell::close_parked(&snapshot);
                host.drop_snapshot(&snapshot);
            }
            2 => used += until(&mut host, module, u64::MAX),
            _ => {
                let below = spawn(&mut host, "spin", &[]);
                let spec = Spec {
                    limits: Limits {
                        memory: MIB,
                        cpu_ns: each / 8,
                        sockets: 0,
                        cells: 0,
                    },
                    ..Spec::default()
                };
                host.adopt(below, module, spec, Actor::Host)
                    .expect("placed");
                used += until(&mut host, below, SPIN);
                used += host.cpu_ns(module).unwrap_or(0);
                assert!(host.kill(module));
            }
        }
        let paid = used.min(before.0);
        assert_eq!(
            left(&host, agent),
            (before.0 - paid, own, before.2 - paid),
            "round {rounds}: {used} ns used"
        );
        let shown = host.modules_shown(agent).expect("a policy");
        assert_eq!(shown.cpu_ns, before.0 - paid, "what `ps` says");
        rounds += 1;
        if save && rounds == 2 {
            // The file, and the agent resumed, have what is left.
            let snapshot = host.suspend(agent).expect("suspended");
            let bytes = snapshot.export(&DirectMap, arch::mem::crc32c);
            let file = Snapshot::from_bytes(bytes, arch::user::MACHINE, arch::mem::crc32c)
                .expect("a snapshot");
            assert_eq!(file.tree().spec.modules.budget().cpu_ns, before.0 - paid);
            let agent = host
                .resume(snapshot, Resume::Eager, false, false)
                .unwrap_or_else(|_| panic!("not resumed"));
            assert_eq!(left(&host, agent), (before.0 - paid, own, before.2 - paid));
            assert!(host.kill(agent) && host.drop_template(spin));
            return rounds;
        }
        told = lines(&mut host, agent);
        assert!(host.wake(agent), "it waits for the next");
    }
    host.run(|h| h.finished(agent).is_some());
    let refused = host.finished(agent).expect("it ended").output.clone();
    assert!(refused.ends_with(b"add 122\n"), "{refused:?}");
    assert!(host.drop_template(spin));
    rounds
}

/// Spec `snapshots`, "Handles in snapshots" (change
/// `keep-kernel-endpoint`): an agent suspended while an add waits for the
/// operator reads that it was refused once resumed, and goes on adding
/// modules and children on the endpoint it had open. Copies of it, a fork
/// and one of a template, do so each on an endpoint of its own, and loaded
/// from its file it does on the one the host gives it.
fn a_resumed_agent_goes_on_adding() {
    resumes();
    let before = memory_balance();
    resumes();
    assert_eq!(memory_balance(), before, "every frame came back");
}

/// One round of [`a_resumed_agent_goes_on_adding`].
fn resumes() {
    use rhizo_control::cell::kernel;
    let mut host = Host::new();
    let agent = spawn(&mut host, "asker", &[b"resumed"]);
    let hello = crate::cell::test_image("hello");
    assert!(host.write_file(agent, b"/hello", hello));
    assert!(host.set_limits(agent, limit(48), 4), "limits");
    let mut lua = entry(b"lua", b"", None);
    lua.ask = true;
    let four = budget(16).budget();
    let entries = [entry(b"python", b"3", None), lua];
    let policy = Policy::new(four, Approver::Host, &entries).expect("a policy");
    host.set_modules(agent, policy.clone()).expect("a policy");
    host.grant_kernel(agent, kernel::ALL).expect("an endpoint");
    let echo = spawn(&mut host, "handles", &[b"echoes", b"parent"]);
    assert!(host.freeze(echo));
    for name in [b"python", &b"lua"[..]] {
        host.load_module(echo, name, b"3.13", &[0; 64], false, Egress::None, MIN)
            .expect("a module");
    }
    // The modules among the children of `id`.
    let modules = |host: &Host, id| {
        let tree = host.tree();
        let module = |&c: &u32| tree.get(c).is_some_and(|n| n.is_module());
        tree.children(id).filter(module).count()
    };
    // Runs `id` until it asked for a module and a child.
    let adds = |host: &mut Host, id, said: &[u8]| {
        host.run(|h| {
            h.finished(id).is_some() || h.output(id).is_some_and(|o| o.ends_with(b"ready\n"))
        });
        assert_eq!(host.output(id), Some(said), "of cell {id}");
        assert_eq!(modules(host, id), 1, "a module of its own");
        // While its child runs, which it does not wait for, the child's
        // 16 MiB stay set aside: a third agent of 48 MiB would not fit.
        host.run(|h| h.tree().children(id).count() == 1);
        assert_eq!(host.tree().children(id).count(), 1, "its child ended");
    };
    // Wakes `id` once it sleeps: before, its next sleep would end too.
    let wake = |host: &mut Host, id| {
        host.run(|h| h.asleep(id));
        assert!(host.wake(id));
    };
    let resume = |host: &mut Host, snapshot| {
        host.resume(snapshot, Resume::Eager, true, true)
            .unwrap_or_else(|_| panic!("not resumed"))
    };

    host.run(|h| !h.host_approvals().is_empty());
    let snapshot = host.suspend(agent).expect("suspended");
    let agent = resume(&mut host, snapshot);
    adds(&mut host, agent, b"lua 125\nadd 0\nspawn 0\nready\n");
    let twice = host.grant_kernel(agent, kernel::ALL);
    assert_eq!(twice, Err(TreeError::Exists), "one endpoint per cell");

    let own = b"closed\nadd 0\nspawn 0\nready\n";
    let copy = host.fork(agent, 1).expect("a fork")[0];
    wake(&mut host, copy);
    adds(&mut host, copy, own);
    // Not woken: a template's copy starts with its sleep over, if it slept.
    host.run(|h| h.asleep(copy));
    assert!(host.freeze(copy));
    let second = host.spawn_from_template(copy, true, true).expect("a copy");
    adds(&mut host, second, own);
    assert!(host.kill(second) && host.drop_template(copy));
    assert_eq!(modules(&host, agent), 1, "none went to their source");

    let snapshot = host.suspend(agent).expect("suspended");
    let crc = arch::mem::crc32c;
    let bytes = snapshot.export(&DirectMap, crc);
    crate::cell::close_parked(&snapshot);
    host.drop_snapshot(&snapshot);
    drop(snapshot);
    let file = Snapshot::from_bytes(bytes, arch::user::MACHINE, crc).expect("valid");
    let loaded = resume(&mut host, file);
    let spec = Spec {
        limits: Limits {
            memory: 48 * MIB,
            cpu_ns: u64::MAX,
            sockets: 64,
            cells: 4,
        },
        modules: policy,
        ..Spec::default()
    };
    host.place(loaded, rhizo_cap::HOST, spec, 0)
        .expect("placed");
    host.grant_kernel(loaded, kernel::ALL)
        .expect("in place of the closed one");
    wake(&mut host, loaded);
    adds(&mut host, loaded, own);
    assert!(host.kill(loaded) && host.drop_template(echo));
    host.run(|_| false);
    assert!(host.tree().is_empty());
}

/// Change `keep-kernel-endpoint`: what the host takes from an agent while
/// it is suspended stays taken. Its endpoint revoked, it finds it closed
/// and has the rights of the one given in its place, which a suspension
/// keeps as they are; its policy changed, its next add meets the new one.
fn a_suspension_gives_back_nothing_revoked() {
    use rhizo_control::cell::kernel;
    let mut host = Host::new();
    let mut agent = spawn(&mut host, "asker", &[b"resumed"]);
    let hello = crate::cell::test_image("hello");
    assert!(host.write_file(agent, b"/hello", hello));
    assert!(host.set_limits(agent, limit(48), 4), "limits");
    let python = [entry(b"python", b"3", None)];
    let policy = |entries| Policy::new(budget(16).budget(), Approver::Host, entries);
    host.set_modules(agent, policy(&python).expect("a policy"))
        .expect("set");
    let end = host.grant_kernel(agent, kernel::ALL).expect("an endpoint");
    let echo = spawn(&mut host, "handles", &[b"echoes", b"parent"]);
    assert!(host.freeze(echo));
    host.load_module(echo, b"python", b"3.13", &[0; 64], false, Egress::None, MIN)
        .expect("a module");
    let adds = |host: &mut Host, id, said: &str| {
        host.run(|h| {
            h.finished(id).is_some() || h.output(id).is_some_and(|o| o.ends_with(b"ready\n"))
        });
        let output = host.output(id).map(alloc::string::String::from_utf8_lossy);
        assert_eq!(output.as_deref(), Some(said));
        host.run(|h| h.asleep(id));
    };
    let resume = |host: &mut Host, snapshot| {
        host.resume(snapshot, Resume::Eager, true, true)
            .unwrap_or_else(|_| panic!("not resumed"))
    };
    adds(&mut host, agent, "lua 13\nadd 0\nspawn 0\nready\n");

    let snapshot = host.suspend(agent).expect("suspended");
    host.revoke(Actor::Host, end).expect("revoked");
    agent = resume(&mut host, snapshot);
    host.grant_kernel(agent, kernel::MODULES)
        .expect("it has none");
    assert!(host.wake(agent));
    adds(&mut host, agent, "closed\nadd 0\nspawn 13\nready\n");

    let snapshot = host.suspend(agent).expect("suspended");
    host.set_modules(agent, policy(&[]).expect("a policy"))
        .expect("set");
    agent = resume(&mut host, snapshot);
    assert!(host.wake(agent));
    adds(&mut host, agent, "add 13\nspawn 13\nready\n");
}

/// Change `keep-kernel-endpoint`: an agent suspended and resumed at any
/// moment of 2000 requests, on its way to send one, waiting for the answer
/// or with it unread, reads one answer to each.
fn no_request_is_lost_to_a_suspension() {
    use rhizo_control::cell::kernel;
    let mut host = Host::new();
    let mut agent = spawn(&mut host, "asker", &[b"resumed", b"busy"]);
    assert!(host.set_limits(agent, limit(48), 4), "limits");
    host.set_modules(agent, budget(16)).expect("a policy");
    host.grant_kernel(agent, kernel::MODULES)
        .expect("an endpoint");
    let mut suspended = 0;
    loop {
        let mut turns = 1 + suspended % 7;
        host.run(|h| {
            turns -= 1;
            turns == 0 || h.finished(agent).is_some()
        });
        if host.finished(agent).is_some() {
            break;
        }
        let snapshot = host.suspend(agent).expect("suspended");
        agent = host
            .resume(snapshot, Resume::Eager, true, true)
            .unwrap_or_else(|_| panic!("not resumed"));
        suspended += 1;
    }
    assert_eq!(ended(&host, agent), (Ending::Exit(0), "".into()));
    assert!(suspended > 5, "{suspended} suspensions");
}

/// The least limits of the test modules: 4 MiB and two sockets.
pub(super) const MIN: Limits = Limits {
    memory: 4 * MIB,
    cpu_ns: 0,
    sockets: 2,
    cells: 0,
};

/// The operator approves waiting add `id`, as it is shown; `false` if
/// none waits.
fn approve(host: &mut Host, id: u32) -> bool {
    let shown = host.host_approvals().into_iter().find(|r| r.0 == id);
    shown.is_some_and(|(_, a)| host.answer_approval(id, Some(&a)) == Some(true))
}

/// A module budget for two children of 4 MiB.
pub(super) const TWO: Budget = Budget {
    children: 2,
    memory: 8 * MIB,
    cpu_ns: u64::MAX,
    sockets: 4,
};

/// A module budget for one child of 4 MiB.
pub(super) const ONE: Budget = Budget {
    children: 1,
    memory: 4 * MIB,
    cpu_ns: u64::MAX,
    sockets: 2,
};

/// Spec `cell-modules`, "Approval of sensitive modules" (task 1.3, design
/// D2): a cell whose policy names its parent as approver adds `python`,
/// marked `ask`, three times; the parent, which asks for its children's
/// approval requests only once the first add waits, is shown it then,
/// approves it, denies the second and leaves the third, which is refused
/// at its deadline. A second add while one waits is refused at once, and
/// so is a second `approvals` channel or an answer to no request. Under a
/// parent that never asks for approval requests, an add waits until its
/// deadline. Everything comes back when they end.
fn module_approvals() {
    approvals();
    let before = memory_balance();
    approvals();
    assert_eq!(memory_balance(), before, "every frame came back");
}

/// A cell that sleeps until it is ended.
fn idle(host: &mut Host) -> u32 {
    spawn(host, "idle", &[])
}

/// One round of [`module_approvals`].
fn approvals() {
    use rhizo_control::cell::kernel;
    let mut host = Host::new();
    let parent = spawn(&mut host, "asker", &[b"approver"]);
    let limits = Quota {
        memory: 64 * MIB,
        sockets: 64,
        ..Quota::DEFAULT
    };
    assert!(host.set_limits(parent, limits, 8));
    let ask = Entry {
        ask: true,
        ..entry(b"python", b"3", None)
    };
    let policy = |budget| {
        Policy::new(budget, Approver::Parent, core::slice::from_ref(&ask)).expect("a policy")
    };
    host.set_modules(parent, policy(TWO)).expect("its policy");
    host.grant_kernel(parent, kernel::SPAWN)
        .expect("kernel endpoint");
    // The parent starts, then sleeps before asking for its channel.
    host.run(|h| h.asleep(parent));
    let agent = spawn(&mut host, "asker", &[b"asks"]);
    let silent = idle(&mut host);
    // Room for its child only: a root reserves its whole limit, and this
    // one makes no module.
    let small = Quota {
        memory: 20 * MIB,
        ..limits
    };
    assert!(host.set_limits(silent, small, 8));
    host.set_modules(silent, policy(ONE)).expect("its policy");
    let unheard = spawn(&mut host, "asker", &[b"once"]);
    let spec = Spec {
        limits: Limits {
            memory: 32 * MIB,
            cpu_ns: u64::MAX,
            sockets: 16,
            cells: 4,
        },
        modules: policy(TWO),
        ..Spec::default()
    };
    let narrow = Spec {
        limits: Limits {
            memory: 12 * MIB,
            ..spec.limits
        },
        modules: policy(ONE),
        ..spec.clone()
    };
    host.adopt(unheard, silent, narrow, Actor::Host)
        .expect("under a parent that never asked");
    host.adopt(agent, parent, spec, Actor::Host)
        .expect("under its approver");
    for cell in [agent, unheard] {
        host.grant_kernel(cell, kernel::MODULES)
            .expect("kernel endpoint");
    }
    let echo = spawn(&mut host, "handles", &[b"echoes", b"parent"]);
    assert!(host.freeze(echo));
    host.load_module(echo, b"python", b"3.13", &[0; 64], false, Egress::None, MIN)
        .expect("a module");
    let done = |h: &mut Host, id| h.output(id).is_some_and(|o| o.ends_with(b"done\n"));
    // The first add waits for a parent that has not asked for its
    // channel; woken, the parent asks and is shown it.
    let asked = |h: &mut Host, id| h.waits(id) && h.output(id) == Some(b"kernel 0\n".as_slice());
    host.run(|h| h.asleep(parent) && asked(h, agent) && asked(h, unheard));
    assert!(host.wake(parent));
    // The third add waits until the approver is done with the others and
    // the fourth was refused; then its deadline passes, and so does the
    // one under the parent that never asks.
    let busy = |h: &mut Host| h.output(agent).is_some_and(|o| o.ends_with(b"busy 16\n"));
    host.run(|h| done(h, parent) && busy(h));
    host.set_approval_wait(0);
    host.run(|h| done(h, agent) && done(h, unheard));
    assert!(host.host_approvals().is_empty(), "none for the operator");
    assert_eq!(
        host.tree().children(agent).count(),
        1,
        "the approved module only"
    );
    assert!(host.kill(parent));
    assert!(host.kill(silent));
    host.run(|_| false);
    assert_eq!(
        ended(&host, unheard),
        (Ending::Killed, "kernel 0\nfirst 110\ndone\n".into()),
        "no approver listening"
    );
    assert_eq!(
        ended(&host, parent),
        (
            Ending::Killed,
            "kernel 0\napprovals 0\nagain 17\nasked python 3.13 a 2\nyes 0\n\
             asked python 3.13 b 2\nno 0\nunknown 2\nasked python 3.13 c 2\ndone\n"
                .into()
        )
    );
    assert_eq!(
        ended(&host, agent),
        (
            Ending::Killed,
            "kernel 0\nfirst 0 3\nsecond 13\nbusy 16\nthird 110\ndone\n".into()
        )
    );
    assert!(host.drop_template(echo));
    assert!(host.tree().is_empty());
}

/// Spec `cell-modules`, "The module changed meanwhile": an add approved
/// after a newer version was loaded, or the same version again, makes no
/// child: the answer was to the module shown.
fn approvals_are_of_the_module_shown() {
    use rhizo_control::cell::kernel;
    let mut host = Host::new();
    let agent = spawn(&mut host, "asker", &[b"root"]);
    let limits = Quota {
        memory: 64 * MIB,
        sockets: 64,
        ..Quota::DEFAULT
    };
    assert!(host.set_limits(agent, limits, 4));
    let ask = Entry {
        ask: true,
        ..entry(b"net", b"", None)
    };
    let policy = Policy::new(TWO, Approver::Host, &[ask]).expect("a policy");
    host.set_modules(agent, policy).expect("its policy");
    host.grant_kernel(agent, kernel::MODULES)
        .expect("kernel endpoint");
    let echo = spawn(&mut host, "handles", &[b"echoes", b"parent"]);
    assert!(host.freeze(echo));
    let files = |host: &mut Host, content: &[u8]| {
        let mut fs = rhizo_fs::Fs::new();
        fs.put_file(b"/net.txt", content).expect("put");
        host.load_file_module(&fs, b"net", b"2", false, None)
            .expect("a file-only module");
    };
    let asked = |host: &mut Host, version: &[u8]| {
        host.run(|h| !h.host_approvals().is_empty());
        let (id, approval) = host.host_approvals().remove(0);
        assert_eq!(approval.version, version);
        id
    };
    host.load_module(echo, b"net", b"1", &[1; 64], false, Egress::None, MIN)
        .expect("a module");
    // Cells filled their half of the audit ring: the add's own record is
    // dropped, the operator still finds the add, and its answer is
    // recorded (change `audit-every-refusal`, design D3).
    use crate::audit::Kind;
    crate::audit::forget();
    for _ in 0..1000 {
        crate::audit::caused(Kind::Moved, 1, 0, &[b'm'; 100]);
    }
    let id = asked(&mut host, b"1");
    files(&mut host, b"shown");
    assert!(approve(&mut host, id));
    let kept: Vec<_> = core::iter::from_fn(crate::audit::take)
        .map(|r| r.kind)
        .filter(|&k| k != Kind::Moved)
        .collect();
    assert_eq!(kept, [Kind::Approved]);
    let id = asked(&mut host, b"2");
    assert_eq!(
        host.output(agent),
        Some(&b"kernel 0\nnet 116\n"[..]),
        "a newer version"
    );
    // The same version again, from other files.
    host.unload_module(b"net", b"2").expect("it was loaded");
    files(&mut host, b"not shown");
    assert!(approve(&mut host, id));
    host.run(|h| h.output(agent).is_some_and(|o| o.ends_with(b"again 116\n")));
    assert_eq!(host.tree().children(agent).count(), 0);
    assert!(host.kill(agent));
    assert!(host.drop_template(echo));
    assert!(host.tree().is_empty());
}

/// Spec `cell-modules`, "Channels of modules that ended": a module makes
/// channels for another cell and ends. The same `add` is refused while they
/// live (`EDQUOT`), the agent's own memory untouched, and succeeds once they
/// ended.
fn channels_of_ended_modules_count_in_the_budget() {
    use crate::tests::handles::handles_in;
    use rhizo_cap::Rights;
    use rhizo_control::cell::kernel;
    for (closed, answer) in [(false, &b"again 122\n"[..]), (true, b"again 0 ")] {
        let mut host = Host::new();
        let host = &mut host;
        let agent = spawn(host, "asker", &[b"twice", b"m"]);
        assert!(host.set_limits(agent, limit(48), 4));
        let budget = Budget {
            memory: 12 * MIB,
            ..TWO
        };
        let policy = Policy::new(budget, Approver::Host, &[entry(b"net", b"", None)]);
        host.set_modules(agent, policy.expect("a policy"))
            .expect("its policy");
        host.grant_kernel(agent, kernel::MODULES)
            .expect("kernel endpoint");
        let args: &[&[u8]] = &[b"await", b"chan/carry", b"leaves", b"to", b"carry", b"10"];
        let maker = handles_in(host, args);
        assert!(host.freeze(maker));
        let least = Limits {
            memory: 8 * MIB,
            ..MIN
        };
        host.load_module(maker, b"net", b"1", &[1; 64], false, Egress::None, least)
            .expect("a module");
        let holder = handles_in(host, &[b"await", b"chan/carry", b"fills", b"carry", b"10"]);
        host.run(|h| h.tree().children(agent).next().is_some());
        let module = host.tree().children(agent).next().expect("a module");
        host.run_until(now_ns() + 60_000_000_000, |h| h.asleep(agent));
        let own = |host: &mut Host| (host.tree().own(agent), host.charged_frames(agent));
        let before = own(host);
        let kept = || memory::RESERVE.frames() - memory::RESERVE.promised();
        let (aside, queues) = (memory::RESERVE.frames(), kept());
        let used = host.charged_frames(module).expect("live");
        host.grant(Actor::Host, module, holder, Rights::MESSAGE, b"to")
            .expect("a handle");
        let carry = Rights::SEND | Rights::RECEIVE | Rights::CARRY;
        host.grant_channel(module, holder, carry, b"carry")
            .expect("a channel");
        host.run(|h| h.output(holder) == Some(b"made 10\n") && h.finished(module).is_some());
        assert_eq!(own(host), before, "the agent's own");
        let rooms = (10 * rhizo_cap::ROOM).div_ceil(FRAME_SIZE);
        assert_eq!(memory::RESERVE.frames(), aside + used, "its limit is back");
        assert_eq!(kept(), queues + rooms, "for queues");
        if closed {
            assert!(host.kill(holder));
        }
        assert!(host.wake(agent));
        host.run(|h| h.output(agent).is_some_and(|o| o.ends_with(b"done\n")));
        let out = host.output(agent).expect("live");
        assert!(out.windows(answer.len()).any(|w| w == answer));
        assert!(host.kill(agent));
        assert_eq!(memory::RESERVE.frames(), 0, "all of it back");
        host.kill(holder);
        assert!(host.drop_template(maker));
    }
}

/// Spec `cell-modules`, "The operator's answer names what was shown" and
/// "An approval holds once": an answer with other contents than the add's
/// makes no child and leaves it waiting. The right one, once the module was
/// loaded again under its name and version with other contents, is spent
/// and makes none; the same add waits for a new approval, which shows the
/// new digest and makes one child, with the limits shown, and no second
/// when sent again.
fn an_approval_names_what_was_shown_and_holds_once() {
    use rhizo_control::cell::kernel;
    let mut host = Host::new();
    let agent = spawn(&mut host, "asker", &[b"twice"]);
    let limits = Quota {
        memory: 64 * MIB,
        sockets: 64,
        ..Quota::DEFAULT
    };
    assert!(host.set_limits(agent, limits, 4));
    let ask = Entry {
        ask: true,
        ..entry(b"net", b"", None)
    };
    let policy = Policy::new(TWO, Approver::Host, &[ask]).expect("a policy");
    host.set_modules(agent, policy).expect("its policy");
    host.grant_kernel(agent, kernel::MODULES)
        .expect("kernel endpoint");
    let echo = spawn(&mut host, "handles", &[b"echoes", b"parent"]);
    assert!(host.freeze(echo));
    let load = |host: &mut Host, digest| {
        host.load_module(echo, b"net", b"1", &[digest; 64], false, Egress::None, MIN)
            .expect("a module");
    };
    load(&mut host, 1);
    crate::audit::forget();
    host.run(|h| !h.host_approvals().is_empty());
    let (id, shown) = host.host_approvals().remove(0);
    let grants = shown.grants.clone();
    assert_eq!((grants.digest, grants.unsigned), ([1; 64], false));
    assert_eq!((grants.files, grants.delegate), (None, None));
    // Another digest, more memory, another requester.
    let mut others = [shown.clone(), shown.clone(), shown.clone()];
    others[0].grants.digest[63] = 2;
    others[1].grants.limits.memory += 1;
    others[2].cell += 1;
    for other in &others {
        assert_eq!(host.answer_approval(id, Some(other)), Some(false));
        assert_eq!(host.host_approvals(), [(id, shown.clone())]);
        assert_eq!(host.tree().children(agent).count(), 0);
    }
    host.unload_module(b"net", b"1").expect("it was loaded");
    load(&mut host, 2);
    assert_eq!(host.answer_approval(id, Some(&shown)), Some(true));
    assert_eq!(host.tree().children(agent).count(), 0, "not what was shown");
    // Audited with the digest it was shown (design D6).
    let named = alloc::format!("digest {}", "01".repeat(16));
    let answered = core::iter::from_fn(crate::audit::take)
        .find(|r| r.kind == crate::audit::Kind::Approved)
        .expect("a record");
    let detail = alloc::string::String::from_utf8_lossy(&answered.detail).into_owned();
    assert!(detail.contains(&named), "{detail}");
    // The agent asks for the same.
    host.run(|h| h.asleep(agent));
    assert!(host.wake(agent));
    host.run(|h| !h.host_approvals().is_empty());
    assert_eq!(host.tree().children(agent).count(), 0, "it waits");
    let (again, new) = host.host_approvals().remove(0);
    assert_ne!(again, id);
    assert_eq!(host.answer_approval(id, Some(&new)), None, "spent");
    assert_eq!(host.answer_approval(again, Some(&shown)), Some(false));
    assert_eq!(new.grants.digest, [2; 64]);
    assert_eq!(host.answer_approval(again, Some(&new)), Some(true));
    assert_eq!(host.answer_approval(again, Some(&new)), None, "sent again");
    let children: Vec<u32> = host.tree().children(agent).collect();
    assert_eq!(children.len(), 1);
    let made = host.tree().get(children[0]).expect("made").limits();
    let said = grants.limits;
    assert_eq!(
        (made.memory, made.cpu_ns, made.sockets, made.cells),
        (said.memory, said.cpu_ns, said.sockets, said.cells)
    );
    host.run(|h| h.output(agent).is_some_and(|o| o.ends_with(b"done\n")));
    // `ESTALE`, then made.
    assert_eq!(
        host.output(agent),
        Some(&b"kernel 0\nfirst 116\nagain 0 2\ndone\n"[..])
    );
    assert!(host.kill(agent));
    host.run(|_| false);
    assert!(host.drop_template(echo));
    assert!(host.tree().is_empty());
}

/// Spec `cell-modules`, "An approval shows all it grants": an add that
/// delegates a policy shows the child's limits with the slice in them and
/// the policy it will hold, whose approver is the operator whatever the
/// cell wrote. The host then gives the agent a larger budget: the child is
/// made with what was shown.
fn a_waiting_delegation_shows_what_is_charged() {
    use rhizo_control::cell::kernel;
    let mut host = Host::new();
    let agent = spawn(&mut host, "asker", &[b"delegator"]);
    let limits = Quota {
        memory: 64 * MIB,
        sockets: 64,
        ..Quota::DEFAULT
    };
    assert!(host.set_limits(agent, limits, 8));
    let coder = Entry {
        ask: true,
        ..entry(b"coder", b"", None)
    };
    let entries = [
        coder,
        entry(b"python", b"3", None),
        entry(b"numpy", b"", None),
        entry(b"net", b"", None),
    ];
    let policy = |mib| {
        let budget = Budget {
            children: 4,
            memory: mib * MIB,
            cpu_ns: u64::MAX,
            sockets: 16,
        };
        Policy::new(budget, Approver::Parent, &entries).expect("a policy")
    };
    host.set_modules(agent, policy(32)).expect("its policy");
    host.grant_kernel(agent, kernel::MODULES)
        .expect("kernel endpoint");
    let coder = idle(&mut host);
    assert!(host.freeze(coder));
    let room = Limits {
        memory: 8 * MIB,
        sockets: 8,
        ..MIN
    };
    host.load_module(coder, b"coder", b"1", &[0; 64], false, Egress::None, room)
        .expect("a module");
    host.run(|h| !h.host_approvals().is_empty());
    let (id, shown) = host.host_approvals().remove(0);
    let grants = &shown.grants;
    // The module's 8 MiB and 8 sockets, and the slice's 8 MiB, 4 and 2.
    let limits = grants.limits;
    assert_eq!(
        (limits.memory, limits.sockets, limits.cells),
        (16 * MIB, 12, 2)
    );
    let m = grants.delegate.as_deref().expect("a policy");
    assert_eq!((m.children, m.memory, m.sockets), (2, 8 * MIB, 4));
    assert!(m.host, "the operator approves");
    let names: Vec<&[u8]> = m.entries.iter().map(|e| &e.module[..]).collect();
    assert_eq!(names, [&b"python"[..], b"numpy", b"net"]);
    host.set_modules(agent, policy(48)).expect("a larger one");
    assert_eq!(host.answer_approval(id, Some(&shown)), Some(true));
    let child = host.tree().children(agent).next().expect("made");
    let n = host.tree().get(child).expect("made");
    let (made, slice) = (n.limits(), n.modules().budget());
    assert_eq!(
        (made.memory, made.cpu_ns, made.sockets, made.cells),
        (limits.memory, limits.cpu_ns, limits.sockets, limits.cells)
    );
    assert_eq!(
        (slice.children, slice.memory, slice.sockets),
        (m.children, m.memory, m.sockets)
    );
    assert!(host.kill(agent));
    host.run(|_| false);
    assert!(host.drop_template(coder));
    assert!(host.tree().is_empty());
}

/// Spec `cell-modules`, "The operator approves for roots" (task 1.3,
/// design D2): a root whose policy names itself as approver and grants
/// `net` its egress adds `net`, which waits for the operator all the
/// same; approved, it is made. A second add, waiting, is refused when the
/// root is suspended, and the operator can no longer answer it.
fn root_adds_need_the_operator() {
    use rhizo_control::cell::kernel;
    let mut host = Host::new();
    let agent = spawn(&mut host, "asker", &[b"root"]);
    let limits = Quota {
        memory: 64 * MIB,
        sockets: 64,
        ..Quota::DEFAULT
    };
    assert!(host.set_limits(agent, limits, 4));
    host.set_policy(agent, Egress::Full, Egress::Full, Actor::Host)
        .expect("egress for the module");
    let granted = Entry {
        egress_granted: true,
        ..entry(b"net", b"", None)
    };
    let policy = Policy::new(TWO, Approver::Parent, &[granted]).expect("a policy");
    host.set_modules(agent, policy).expect("its policy");
    host.grant_kernel(agent, kernel::MODULES)
        .expect("kernel endpoint");
    let echo = spawn(&mut host, "handles", &[b"echoes", b"parent"]);
    assert!(host.freeze(echo));
    host.load_module(echo, b"net", b"1", &[0; 64], false, Egress::Full, MIN)
        .expect("a module");
    // Records of earlier tests out of the way: nothing empties the ring
    // in a test build.
    crate::audit::forget();
    host.run(|h| !h.host_approvals().is_empty());
    let asked = host.host_approvals();
    assert_eq!(asked.len(), 1);
    let (id, approval) = &asked[0];
    assert_eq!(
        (approval.cell, &approval.module[..], &approval.label[..]),
        (agent, &b"net"[..], &b"n"[..])
    );
    assert_eq!(approval.egress, rhizo_control::Egress::Full);
    assert!(approve(&mut host, *id), "the operator approves");
    host.run(|h| h.host_approvals().len() == 1);
    assert_eq!(host.output(agent), Some(&b"kernel 0\nnet 0 2\n"[..]));
    assert_eq!(host.tree().children(agent).count(), 1);
    let (second, its) = host.host_approvals().remove(0);
    let snapshot = host.suspend(agent).expect("suspended");
    assert!(host.host_approvals().is_empty(), "refused on the suspend");
    assert_eq!(host.answer_approval(second, Some(&its)), None);
    // Audited (design D2): each ask, and what became of it.
    use crate::audit::Kind;
    let records: Vec<_> = core::iter::from_fn(crate::audit::take)
        .filter(|r| matches!(r.kind, Kind::Asked | Kind::Approved | Kind::Refused))
        .collect();
    let seen: Vec<_> = records.iter().map(|r| (r.kind, r.cell)).collect();
    assert_eq!(
        seen,
        [
            (Kind::Asked, agent),
            (Kind::Approved, agent),
            (Kind::Asked, agent),
            (Kind::Refused, agent)
        ]
    );
    let said = |at: usize| alloc::string::String::from_utf8_lossy(&records[at].detail).into_owned();
    assert!(
        said(1).contains("by the operator of net 1 as `n`"),
        "{}",
        said(1)
    );
    assert!(said(1).ends_with("approved, made"), "{}", said(1));
    assert!(said(3).contains("cancelled"), "{}", said(3));
    let resumed = host
        .resume(snapshot, Resume::Eager, true, true)
        .expect("resumed");
    assert!(host.kill(resumed));
    host.run(|_| false);
    assert!(host.drop_template(echo));
    assert!(host.tree().is_empty());
}

/// Spec `cell-modules`, "The requester left its parent": an add that waits
/// for the requester's parent is refused with `ECANCELED` once the parent
/// has the requester promoted, and the module is not made.
fn an_add_waits_for_no_former_parent() {
    use rhizo_control::cell::kernel;
    let mut host = Host::new();
    let parent = idle(&mut host);
    let limits = Quota {
        memory: 20 * MIB,
        sockets: 64,
        ..Quota::DEFAULT
    };
    assert!(host.set_limits(parent, limits, 8));
    let ask = Entry {
        ask: true,
        ..entry(b"python", b"3", None)
    };
    let policy = Policy::new(ONE, Approver::Parent, &[ask]).expect("a policy");
    host.set_modules(parent, policy.clone())
        .expect("its policy");
    let cell = spawn(&mut host, "asker", &[b"once"]);
    let spec = Spec {
        limits: Limits {
            memory: 12 * MIB,
            cpu_ns: u64::MAX,
            sockets: 16,
            cells: 4,
        },
        modules: policy,
        ..Spec::default()
    };
    host.adopt(cell, parent, spec, Actor::Host).expect("placed");
    host.grant_kernel(cell, kernel::MODULES)
        .expect("kernel endpoint");
    let echo = spawn(&mut host, "handles", &[b"echoes", b"parent"]);
    assert!(host.freeze(echo));
    host.load_module(echo, b"python", b"3.13", &[0; 64], false, Egress::None, MIN)
        .expect("a module");
    host.run(|h| h.waits(cell) && h.output(cell) == Some(b"kernel 0\n".as_slice()));
    host.reparent(cell, rhizo_cap::HOST, Actor::Cell(parent))
        .expect("promoted");
    host.run(|h| h.output(cell).is_some_and(|o| o.ends_with(b"done\n")));
    assert_eq!(host.output(cell), Some(&b"kernel 0\nfirst 125\ndone\n"[..]));
    assert_eq!(host.tree().children(cell).count(), 0);
    assert!(host.kill(cell) && host.kill(parent));
    assert!(host.drop_template(echo));
    assert!(host.tree().is_empty());
}

/// Spec `cell-modules`, "Module children start with nothing" and "The
/// agent adds siblings for its modules" (task 1.3a, design D3a): a module
/// child's kernel endpoint has the `modules` right only and its policy is
/// empty, so its add of `python` is refused with `EACCES`, makes no cell,
/// takes nothing of the agent's budget and leaves an audit record. It asks
/// its agent instead, which adds `docs` as its own child and passes the
/// requester its endpoint of the channel to `docs` with `SCM_RIGHTS`: the
/// requester talks to its sibling through it, and holds no handle on it.
/// Everything comes back when they end.
fn module_child_asks_its_agent() {
    siblings();
    let before = memory_balance();
    siblings();
    assert_eq!(memory_balance(), before, "every frame came back");
}

/// One round of [`module_child_asks_its_agent`].
fn siblings() {
    use crate::audit::Kind;
    use rhizo_control::cell::kernel;
    let mut host = Host::new();
    let agent = spawn(&mut host, "asker", &[b"siblings"]);
    let limits = Quota {
        memory: 64 * MIB,
        sockets: 64,
        ..Quota::DEFAULT
    };
    assert!(host.set_limits(agent, limits, 4));
    let entries = [entry(b"req", b"", None), entry(b"docs", b"", None)];
    let budget = Budget {
        children: 2,
        memory: 16 * MIB,
        sockets: 8,
        ..TWO
    };
    let policy = Policy::new(budget, Approver::Parent, &entries).expect("a policy");
    host.set_modules(agent, policy).expect("its policy");
    host.grant_kernel(agent, kernel::MODULES)
        .expect("kernel endpoint");
    let req = spawn(&mut host, "asker", &[b"requester"]);
    assert!(host.freeze(req));
    // Its kernel endpoint, its channel to the agent, their descriptors
    // and the one it is given.
    let room = Limits {
        memory: 8 * MIB,
        sockets: 6,
        ..MIN
    };
    host.load_module(req, b"req", b"1", &[0; 64], false, Egress::None, room)
        .expect("a module");
    let docs = spawn(&mut host, "handles", &[b"echoes", b"parent"]);
    assert!(host.freeze(docs));
    host.load_module(docs, b"docs", b"1", &[0; 64], false, Egress::None, MIN)
        .expect("a module");
    crate::audit::forget();
    let done = |h: &mut Host, id| h.output(id).is_some_and(|o| o.ends_with(b"done\n"));
    host.run(|h| done(h, agent));
    let tree = host.tree();
    let children: Vec<u32> = tree.children(agent).collect();
    assert_eq!(children.len(), 2, "the requester and its sibling");
    let named = |c: &&u32| {
        tree.get(**c)
            .is_some_and(|n| n.label().as_bytes() == b"req")
    };
    let requester = *children.iter().find(named).expect("the requester");
    host.run(|h| done(h, requester));
    assert_eq!(
        host.tree().children(requester).count(),
        0,
        "its own add made nothing"
    );
    let left = host.tree().modules_left(agent).expect("agent");
    assert_eq!(left.children, 0, "the two siblings only");
    assert_eq!(left.memory, budget.memory - room.memory - MIN.memory);
    let refusals: Vec<_> = core::iter::from_fn(crate::audit::take)
        .filter(|r| r.kind == Kind::Tree && r.cell == requester)
        .collect();
    assert_eq!(refusals.len(), 1, "the refusal is audited");
    let detail = core::str::from_utf8(&refusals[0].detail).expect("text");
    assert!(
        detail.starts_with("add of python (version ``) as `py` refused"),
        "{detail}"
    );
    let output = host.output(requester).map(<[u8]>::to_vec);
    assert_eq!(
        output.as_deref(),
        Some(&b"kernel 0\nown 13\ngot 1\ndocs ping\nhandle 2\ndone\n"[..])
    );
    assert!(host.kill(agent));
    host.run(|_| false);
    assert_eq!(
        ended(&host, agent),
        (
            Ending::Killed,
            "kernel 0\nreq 0 2\nasked need docs\ndocs 0 3\npassed 0\ndone\n".into()
        )
    );
    assert!(host.drop_template(req));
    assert!(host.drop_template(docs));
    assert!(host.tree().is_empty());
}

/// Spec `cell-modules`, "Delegated module policies" and "Delegation never
/// exceeds the delegator" (task 1.3a, design D3a): an agent delegating an
/// entry its policy lacks, a slice past what is left of its budget, or
/// egress its entry does not grant is refused each time, making nothing.
/// It then adds `coder` delegating `python`, `numpy` and `net` with two
/// children: `coder` adds `python` and `numpy` as the agent's
/// grandchildren, carved from the slice; a third is refused for the slice,
/// and `net` for its egress, which `coder` lacks. The agent's budget shows
/// the whole slice taken, and the delegation is audited with its entries
/// and budget. Everything comes back when they end.
fn delegated_grandchildren() {
    delegations();
    let before = memory_balance();
    delegations();
    assert_eq!(memory_balance(), before, "every frame came back");
}

/// One round of [`delegated_grandchildren`].
fn delegations() {
    use crate::audit::Kind;
    use rhizo_control::cell::kernel;
    let mut host = Host::new();
    let agent = spawn(&mut host, "asker", &[b"delegator"]);
    let limits = Quota {
        memory: 64 * MIB,
        sockets: 64,
        ..Quota::DEFAULT
    };
    assert!(host.set_limits(agent, limits, 8));
    let entries = [
        entry(b"coder", b"", None),
        entry(b"python", b"3", None),
        entry(b"numpy", b"", None),
        entry(b"net", b"", None),
    ];
    let budget = Budget {
        children: 4,
        memory: 32 * MIB,
        cpu_ns: u64::MAX,
        sockets: 16,
    };
    let policy = Policy::new(budget, Approver::Parent, &entries).expect("a policy");
    host.set_modules(agent, policy).expect("its policy");
    host.grant_kernel(agent, kernel::MODULES)
        .expect("kernel endpoint");
    let coder = spawn(&mut host, "asker", &[b"coder"]);
    assert!(host.freeze(coder));
    // Its kernel endpoint, its channel to the agent and those to its two
    // modules, with their descriptors.
    let room = Limits {
        memory: 8 * MIB,
        sockets: 8,
        ..MIN
    };
    host.load_module(coder, b"coder", b"1", &[0; 64], false, Egress::None, room)
        .expect("a module");
    let echo = spawn(&mut host, "handles", &[b"echoes", b"parent"]);
    assert!(host.freeze(echo));
    for (name, egress) in [
        (&b"python"[..], Egress::None),
        (b"numpy", Egress::None),
        (b"net", Egress::Full),
    ] {
        host.load_module(echo, name, b"3.13", &[0; 64], false, egress, MIN)
            .expect("a module");
    }
    crate::audit::forget();
    let done = |h: &mut Host, id| h.output(id).is_some_and(|o| o.ends_with(b"done\n"));
    host.run(|h| done(h, agent));
    let tree = host.tree();
    let children: Vec<u32> = tree.children(agent).collect();
    assert_eq!(children.len(), 1, "only the delegation made a cell");
    let coder_cell = children[0];
    host.run(|h| done(h, coder_cell));
    let tree = host.tree();
    let n = tree.get(coder_cell).expect("coder");
    assert!(n.is_module());
    let slice = Budget {
        children: 2,
        memory: 8 * MIB,
        cpu_ns: u64::MAX,
        sockets: 4,
    };
    assert_eq!(n.modules().budget(), slice, "its delegated budget");
    assert_eq!(n.modules().entries().len(), 3);
    assert_eq!(n.limits().memory, 16 * MIB, "its own and the slice");
    let grandchildren: Vec<u32> = tree.children(coder_cell).collect();
    assert_eq!(grandchildren.len(), 2, "python and numpy");
    for &g in &grandchildren {
        assert!(tree.get(g).is_some_and(|g| g.is_module()));
    }
    let left = tree.modules_left(agent).expect("agent");
    assert_eq!(
        (left.children, left.memory, left.sockets),
        (1, 16 * MIB, 4),
        "the whole slice taken"
    );
    let left = tree.modules_left(coder_cell).expect("coder");
    assert_eq!((left.children, left.memory), (0, 0), "the slice used up");
    let records: Vec<_> = core::iter::from_fn(crate::audit::take).collect();
    let delegated: Vec<_> = records
        .iter()
        .filter(|r| r.kind == Kind::Delegated)
        .collect();
    assert_eq!(delegated.len(), 1, "one delegation made");
    assert_eq!(delegated[0].cell, agent);
    let detail = core::str::from_utf8(&delegated[0].detail).expect("text");
    assert_eq!(
        detail,
        "add of coder (version ``) as `coder` delegated: 2 children, 8 MiB, 4 sockets, \
         approver host; entries: python 3, numpy, net"
    );
    for cell in [agent, coder_cell] {
        assert!(
            records
                .iter()
                .any(|r| r.kind == Kind::Tree && r.cell == cell),
            "refusals of {cell} audited"
        );
    }
    let output = host.output(coder_cell).map(<[u8]>::to_vec);
    assert_eq!(
        output.as_deref(),
        Some(&b"kernel 0\npython 0 3\nnumpy 0 4\nthird 122\nnet 13\ndone\n"[..])
    );
    assert!(host.kill(agent));
    host.run(|_| false);
    assert_eq!(
        ended(&host, agent),
        (
            Ending::Killed,
            "kernel 0\nlacks 13\nslice 122\ngranted 13\ncoder 0 2\ndone\n".into()
        )
    );
    for g in grandchildren {
        assert_eq!(ended(&host, g).0, Ending::Killed, "they end with the agent");
    }
    assert!(host.drop_template(coder));
    assert!(host.drop_template(echo));
    assert!(host.tree().is_empty());
}

/// Spec `cell-modules`, "The delegator approves nothing" (change
/// `operator-approves-delegated-adds`): a root whose own `ask` adds wait
/// for the operator delegates that entry to its module, naming itself as
/// approver. The module's add waits for the operator all the same, under
/// a root and under a cell whose parent approves for it; the delegator's
/// answer is refused, and the operator's makes the module.
fn a_delegated_modules_adds_wait_for_the_operator() {
    use rhizo_control::cell::kernel;
    for under_a_parent in [false, true] {
        let mut host = Host::new();
        let agent = spawn(&mut host, "asker", &[b"overseer"]);
        let ask = Entry {
            ask: true,
            ..entry(b"python", b"3", None)
        };
        let entries = [entry(b"coder", b"", None), ask];
        let budget = Budget {
            children: 4,
            memory: 32 * MIB,
            cpu_ns: u64::MAX,
            sockets: 16,
        };
        let policy = Policy::new(budget, Approver::Parent, &entries).expect("a policy");
        let limits = Quota {
            memory: 64 * MIB,
            sockets: 64,
            ..Quota::DEFAULT
        };
        let mut top = agent;
        if under_a_parent {
            let parent = idle(&mut host);
            top = parent;
            // Room for the agent's cells beside its own modules'.
            assert!(host.set_limits(parent, limits, 16));
            host.set_modules(parent, policy.clone()).expect("a policy");
            let spec = Spec {
                limits: Limits {
                    memory: 28 * MIB,
                    cpu_ns: u64::MAX,
                    sockets: 32,
                    cells: 4,
                },
                modules: Policy::new(
                    Budget {
                        children: 2,
                        memory: 16 * MIB,
                        ..budget
                    },
                    Approver::Parent,
                    &entries,
                )
                .expect("a policy"),
                ..Spec::default()
            };
            host.adopt(agent, parent, spec, Actor::Host)
                .expect("under its approver");
        } else {
            assert!(host.set_limits(agent, limits, 8));
            host.set_modules(agent, policy).expect("its policy");
        }
        host.grant_kernel(agent, kernel::MODULES | kernel::SPAWN)
            .expect("kernel endpoint");
        let coder = spawn(&mut host, "asker", &[b"once"]);
        let echo = spawn(&mut host, "handles", &[b"echoes", b"parent"]);
        // Its kernel endpoint, its channel to the agent and the one to its
        // module, with their descriptors.
        let room = Limits {
            memory: 8 * MIB,
            sockets: 8,
            ..MIN
        };
        for (template, name, least) in [(coder, &b"coder"[..], room), (echo, b"python", MIN)] {
            assert!(host.freeze(template));
            host.load_module(template, name, b"3", &[0; 64], false, Egress::None, least)
                .expect("a module");
        }
        let child = |h: &Host| h.tree().children(agent).next();
        host.run(|h| h.asleep(agent) && child(h).is_some_and(|m| h.waits(m)));
        let module = child(&host).expect("coder");
        let waiting = host.host_approvals();
        assert_eq!(waiting.len(), 1, "its add waits for the operator");
        assert_eq!((waiting[0].0, waiting[0].1.cell), (1, module));
        assert!(host.wake(agent));
        host.run(|h| h.output(agent).is_some_and(|o| o.ends_with(b"done\n")));
        // `ENOENT`: no request of its to answer. Its module's number is
        // the next in the domain.
        let pid = if under_a_parent { 3 } else { 2 };
        let said = alloc::format!("kernel 0\napprovals 0\ncoder 0 {pid}\nyes 2\ndone\n");
        assert_eq!(host.output(agent), Some(said.as_bytes()));
        assert_eq!(host.tree().children(module).count(), 0, "still waiting");
        assert!(approve(&mut host, 1));
        host.run(|h| h.output(module).is_some_and(|o| o.ends_with(b"done\n")));
        assert_eq!(host.tree().children(module).count(), 1, "approved, made");
        assert!(host.kill(top));
        host.run(|_| false);
    }
}

/// Spec `cell-modules`, "Modules are connected child cells", with the
/// `exec` interface (task 1.4, design D1): `exec_wc`, a command linked
/// with `rhizo_mod.h`'s server, frozen after its warm-up, is loaded as
/// module `wc`. An agent running `rhizo-mod` adds it and sends three
/// requests: standard input; a file the request writes and one missing
/// (status 1, its error on standard error, the run count kept from the
/// first run); and a message that is no request. Everything comes back
/// when they end. The host may take any time to freeze the server once it
/// printed `warm`: it waits for its parent.
fn exec_module() {
    runs_wc();
    let before = memory_balance();
    runs_wc();
    assert_eq!(memory_balance(), before, "every frame came back");
}

/// One round of [`exec_module`].
fn runs_wc() {
    use rhizo_control::cell::kernel;
    let mut host = Host::new();
    let wc = spawn(&mut host, "exec_wc", &[b"--rhizo-serve"]);
    host.run_to_pause(wc, b"warm", Pause::Waits)
        .unwrap_or_else(|why| panic!("{why}"));
    host.run_until(now_ns() + 300_000_000, |_| false);
    assert!(host.freeze(wc), "the server still waits to be frozen");
    let room = Limits {
        memory: 8 * MIB,
        cpu_ns: 10_000_000_000,
        ..MIN
    };
    host.load_module(wc, b"wc", b"1.0", &[0; 64], false, Egress::None, room)
        .expect("a module");
    let agent = spawn(
        &mut host,
        "rhizo-mod",
        &[
            b"add",
            b"wc@1",
            b"w",
            br#"{"id": 1, "argv": ["wc"], "stdin": "a b\nc\n"}"#,
            br#"{"id": 2, "argv": ["wc", "f.txt", "nope"], "files": {"f.txt": "x y z"}}"#,
            b"[",
        ],
    );
    let limits = Quota {
        memory: 64 * MIB,
        sockets: 64,
        ..Quota::DEFAULT
    };
    assert!(host.set_limits(agent, limits, 2));
    let budget = Budget {
        children: 1,
        memory: 16 * MIB,
        sockets: 4,
        ..TWO
    };
    let entries = [entry(b"wc", b"1", None)];
    let policy = Policy::new(budget, Approver::Host, &entries).expect("a policy");
    host.set_modules(agent, policy).expect("its policy");
    host.grant_kernel(agent, kernel::MODULES)
        .expect("kernel endpoint");
    host.run(|h| h.finished(agent).is_some());
    let (ending, out) = ended(&host, agent);
    assert_eq!(ending, Ending::Exit(0), "{out}");
    let replies = out.strip_prefix("added ").and_then(|o| o.split_once('\n'));
    assert_eq!(
        replies.map(|(_, r)| r),
        Some(concat!(
            r#"{"id": 1, "stdout": "run 1\n2 3 6\n", "stderr": "", "status": 0}"#,
            "\n",
            r#"{"id": 2, "stdout": "run 2\n0 3 5 f.txt\n", "stderr": "wc: nope: cannot open\n", "status": 1}"#,
            "\n",
            r#"{"id": null, "error": "not a request"}"#,
            "\n",
        )),
        "{out}"
    );
    host.run(|_| false);
}

/// Spec `cell-modules`, "File-only modules are views" (task 1.5, design
/// D1): file-only module `words` is mounted read-only in the agent that
/// adds it, at `/opt/modules/words`: its file reads, and opening it to
/// write or creating a file there fails with `EROFS`. A second add of it
/// is refused (`EEXIST`). `pylib`, whose files are for module `python`,
/// is refused (`ENOENT`) until the agent has a `python` child, and then
/// goes into that child, not into the agent. Neither costs the module
/// budget: the agent's one child is the `python` module. Everything
/// comes back when they end.
fn file_only_module() {
    files_module();
    let before = memory_balance();
    files_module();
    assert_eq!(memory_balance(), before, "every frame came back");
    many_names();
}

/// Spec `cell-hierarchy`, "No room for a module's names": the names of a
/// file-only module count for the agent that adds it, which is refused past
/// its limit, with nothing mounted.
fn many_names() {
    for (mib, answer) in [
        (2, "kernel 0\nadd 12\n"),
        (8, "kernel 0\nadd 0 0\nread x\n"),
    ] {
        let mut host = Host::new();
        let mut words = rhizo_fs::Fs::new();
        words.put_file(b"/hello.txt", b"x").expect("put");
        for i in 0..3000 {
            let path = alloc::format!("/{:0>200}", i);
            words.put_file(path.as_bytes(), b"").expect("put");
        }
        host.load_file_module(&words, b"words", b"1", false, None)
            .expect("a file-only module");
        let agent = spawn(&mut host, "asker", &[b"files"]);
        let limits = Quota {
            memory: mib * MIB,
            ..Quota::DEFAULT
        };
        assert!(host.set_limits(agent, limits, 1));
        let budget = Budget { memory: MIB, ..ONE };
        let policy = Policy::new(budget, Approver::Host, &[entry(b"words", b"", None)]);
        host.set_modules(agent, policy.expect("a policy"))
            .expect("its policy");
        host.grant_kernel(agent, rhizo_control::cell::kernel::MODULES)
            .expect("kernel endpoint");
        let said = |h: &mut Host| h.output(agent).map_or(0, <[u8]>::len);
        host.run(|h| h.finished(agent).is_some() || said(h) >= answer.len());
        let counted = host.charged_heap(agent).unwrap_or(0);
        let out = host.output(agent).map(<[u8]>::to_vec);
        let out = out.unwrap_or_else(|| super::ended(&host, agent).1.into_bytes());
        assert!(out.starts_with(answer.as_bytes()), "{mib} MiB: {out:?}");
        if mib == 8 {
            assert!(counted > 3000 * 456, "{counted} bytes for its names");
            assert!(host.kill(agent));
        }
    }
}

/// Spec `isolation`, "Files of a module that was unloaded": a cell
/// that added a file-only module reads its files and counts what it counted
/// before the module was unloaded; their memory comes back when it ends.
fn files_of_an_unloaded_module_stay_the_hosts() {
    // The kernel's lists of handles, channels and the cells a change wakes
    // keep their room. Whether the last gets it in a round of this test
    // depends on when the cell's turn ends, so it gets it before.
    a_wait_that_a_change_ends();
    module_files_outlive_their_module();
    let before = memory_balance();
    module_files_outlive_their_module();
    assert_eq!(memory_balance(), before, "all came back with the cell");
}

/// A cell waits on a channel until its other end closes.
fn a_wait_that_a_change_ends() {
    let mut host = Host::new();
    let peer = spawn(&mut host, "idle", &[]);
    let waits = spawn(&mut host, "handles", &[b"echoes", b"peer"]);
    let both = rhizo_cap::Rights::SEND | rhizo_cap::Rights::RECEIVE;
    host.grant_channel(peer, waits, both, b"peer")
        .expect("a channel");
    host.run(|h| h.waits(waits));
    assert!(host.kill(peer));
    host.run(|h| h.finished(waits).is_some());
}

/// One round of [`files_of_an_unloaded_module_stay_the_hosts`].
fn module_files_outlive_their_module() {
    const HOLDS: u64 = 16 * MIB / FRAME_SIZE;
    let mut host = Host::new();
    let mut files = rhizo_fs::Fs::new();
    let big = alloc::vec![7; 16 << 20];
    files.put_file(b"/big", &big).expect("put");
    drop(big);
    host.load_file_module(&files, b"requests", b"1", false, None)
        .expect("a file-only module");
    drop(files);
    let agent = spawn(&mut host, "asker", &[b"requests"]);
    let limits = Quota {
        memory: 8 * MIB,
        ..Quota::DEFAULT
    };
    assert!(host.set_limits(agent, limits, 1));
    let budget = Budget { memory: MIB, ..ONE };
    let policy = Policy::new(budget, Approver::Host, &[entry(b"requests", b"", None)]);
    host.set_modules(agent, policy.expect("a policy"))
        .expect("its policy");
    host.grant_kernel(agent, rhizo_control::cell::kernel::MODULES)
        .expect("kernel endpoint");
    host.run(|h| h.output(agent).is_none_or(|o| o.ends_with(b"done\n")));
    let last = |h: &mut Host| {
        let big = h.read_file(agent, b"/opt/modules/requests/big");
        big.and_then(Result::ok)
            .map(|b| (b.len(), b.last().copied()))
    };
    let whole = Some((16 << 20, Some(7)));
    assert_eq!(last(&mut host), whole, "mounted");
    let free = || crate::memory::free_bytes() / FRAME_SIZE;
    let before = (host.charged_frames(agent).expect("live"), free());
    assert!(before.0 < 8 * MIB / FRAME_SIZE, "mounted within its limit");
    assert!(host.unload_module(b"requests", b"1").is_some());
    let after = (host.charged_frames(agent).expect("live"), free());
    assert_eq!(after.0, before.0, "nothing new counts for the cell");
    assert!(after.1 >= before.1, "{before:?}, then {after:?}");
    assert_eq!(last(&mut host), whole, "still there for the cell");
    assert!(host.kill(agent));
    assert!(free() - after.1 >= HOLDS, "back with the cell");
}

/// One round of [`file_only_module`].
fn files_module() {
    use rhizo_control::cell::kernel;
    let mut host = Host::new();
    let echo = spawn(&mut host, "handles", &[b"echoes", b"parent"]);
    assert!(host.freeze(echo));
    host.load_module(echo, b"python", b"3.13", &[0; 64], false, Egress::None, MIN)
        .expect("a module");
    let mut words = rhizo_fs::Fs::new();
    words.put_file(b"/hello.txt", b"hello words").expect("put");
    host.load_file_module(&words, b"words", b"1", false, None)
        .expect("a file-only module");
    let mut lib = rhizo_fs::Fs::new();
    lib.put_file(b"/lib.txt", b"for python").expect("put");
    host.load_file_module(&lib, b"pylib", b"1", false, Some(b"python"))
        .expect("a file-only module");
    assert_eq!(
        host.load_file_module(&lib, b"pylib", b"1", false, None),
        Err(TreeError::Exists),
        "one module per name and version"
    );
    let agent = spawn(&mut host, "asker", &[b"files"]);
    let limits = Quota {
        memory: 64 * MIB,
        sockets: 64,
        ..Quota::DEFAULT
    };
    assert!(host.set_limits(agent, limits, 2));
    let entries = [
        entry(b"words", b"", None),
        entry(b"pylib", b"", None),
        entry(b"python", b"", None),
    ];
    let policy = Policy::new(ONE, Approver::Host, &entries).expect("a policy");
    host.set_modules(agent, policy).expect("its policy");
    host.grant_kernel(agent, kernel::MODULES)
        .expect("kernel endpoint");
    host.run(|h| h.output(agent).is_some_and(|o| o.ends_with(b"done\n")));
    let out =
        alloc::string::String::from_utf8_lossy(host.output(agent).expect("live")).into_owned();
    let children: Vec<u32> = host.tree().children(agent).collect();
    assert_eq!(children.len(), 1, "only python is a child: {out}");
    let py = host.tree().pid(children[0]).expect("python");
    let expected = alloc::format!(
        "kernel 0\nadd 0 0\nread hello words\nwrite 30\ncreate 30\nagain 17\n\
         nochild 2\npy 0 {py}\npylib 0 0\nmine 2\ndone\n"
    );
    assert_eq!(out, expected);
    assert_eq!(
        host.read_file(children[0], b"/opt/modules/pylib/lib.txt"),
        Some(Ok(b"for python".to_vec())),
        "pylib went into the python child"
    );
    assert!(host.kill(agent));
    host.run(|_| false);
}

/// Spec `cell-modules`, "Delta without its base", and `snapshots`, "Pages
/// shared with a base module" (task 2.3, design D4): a base template that
/// wrote 8 MiB, and a sub-template made of it (a copy that wrote its first
/// page again), are saved; the sub-template's delta file against the base
/// holds only the page it wrote (the 2 MiB page around it when the mapping
/// took large pages: at most a quarter of the full file). It is refused
/// while no module of its base digest is loaded, the base loaded as a
/// template included; once the base is loaded as a module, it loads,
/// takes at most a third of the memory its full file takes, holds the same
/// pages, and its copies run. Everything comes back when they end.
fn delta_module_shares_its_base() {
    deltas();
    let before = memory_balance();
    deltas();
    assert_eq!(memory_balance(), before, "every frame came back");
}

/// One round of [`delta_module_shares_its_base`].
fn deltas() {
    let (crc, machine) = (crate::arch::mem::crc32c, arch::user::MACHINE);
    let export = |h: &mut Host, t| {
        h.template_snapshot(t)
            .expect("a template")
            .export(&DirectMap, crc)
    };
    let mut host = Host::new();
    let base = spawn(&mut host, "ballast", &[b"first", b"8"]);
    while host.output(base) != Some(b"filled\n") {
        host.step();
    }
    assert!(host.freeze(base));
    let sub = host.spawn_from_template(base, true, false).expect("a copy");
    while host.output(sub) != Some(b"checked\n") {
        host.step();
    }
    assert!(host.freeze(sub));
    let (base_file, full_file) = (export(&mut host, base), export(&mut host, sub));
    assert!(host.drop_template(sub) && host.drop_template(base));
    let digest = [0xb2; 64];
    let delta =
        rhizo_snapshot::delta(&full_file, &base_file, &digest, machine, crc).expect("delta");
    assert!(
        delta.len() < full_file.len() / 3,
        "{} bytes against {}",
        delta.len(),
        full_file.len()
    );
    assert_eq!(host.read_snapshot(&delta).err(), Some(FormatError::NoBase));
    let base = host.read_snapshot(&base_file).expect("valid");
    let base = host.load_template(base).expect("fits");
    assert_eq!(
        host.read_snapshot(&delta).err(),
        Some(FormatError::NoBase),
        "a template, not a module"
    );
    host.load_module(base, b"python", b"3.13", &digest, false, Egress::None, MIN)
        .expect("a module");
    let load = |h: &mut Host, bytes: Vec<u8>| {
        let free = free_or_in_heap();
        let snapshot = h.read_snapshot(&bytes).expect("valid");
        let t = h.load_template(snapshot).expect("fits");
        (t, free - free_or_in_heap())
    };
    let (delta_template, delta_bytes) = load(&mut host, delta);
    let (full_template, full_bytes) = load(&mut host, full_file);
    assert!(
        delta_bytes * 3 < full_bytes,
        "{delta_bytes} bytes against {full_bytes}"
    );
    let decoded =
        |h: &mut Host, t| Snapshot::from_bytes(export(h, t), machine, crc).expect("valid");
    let (a, b) = (
        decoded(&mut host, delta_template),
        decoded(&mut host, full_template),
    );
    assert_eq!(a.pages(), b.pages());
    assert!(
        (0..a.pages()).all(|i| a.page(i) == b.page(i)),
        "the same pages"
    );
    drop((a, b));
    let copy = host
        .spawn_from_template(delta_template, true, false)
        .expect("a copy");
    host.run(|h| h.finished(copy).is_some());
    assert_eq!(ended(&host, copy), (Ending::Exit(0), "".into()));
    for t in [full_template, delta_template, base] {
        assert!(host.drop_template(t));
    }
    host.run(|_| false);
    assert!(host.tree().is_empty());
}

/// Spec `snapshots`, "Pages shared with a base module": a page two page tables
/// share is marked copy-on-write in both, so a delta file's template keeps its
/// pages once its base is withdrawn and moves while a copy of it stays.
fn a_delta_keeps_its_pages_when_its_base_moves() {
    delta_with_a_moved_base();
    let before = memory_balance();
    delta_with_a_moved_base();
    assert_eq!(memory_balance(), before, "every frame came back");
}

/// One round of [`a_delta_keeps_its_pages_when_its_base_moves`].
fn delta_with_a_moved_base() {
    let mut host = Host::new();
    let (crc, machine) = (crate::arch::mem::crc32c, arch::user::MACHINE);
    let (base, top) = (
        spawn(&mut host, "scoped", &[b"write", b"2"]),
        spawn(&mut host, "idle", &[]),
    );
    host.run_to_pause(base, b"ready", Pause::Waits)
        .unwrap_or_else(|why| panic!("{why}"));
    assert!(host.freeze(base));
    let file = host.template_snapshot(base).expect("a template");
    let file = file.export(&DirectMap, crc);
    let digest = [0xb3; 64];
    let delta = rhizo_snapshot::delta(&file, &file, &digest, machine, crc).expect("delta");

    assert!(host.set_limits(top, limit(32), 4));
    let limits = Limits {
        memory: 6 * MIB,
        cpu_ns: 1 << 36,
        ..MIN
    };
    let spec = Spec {
        limits,
        ..Spec::default()
    };
    host.adopt(base, top, spec, Actor::Host).expect("placed");
    host.load_module(base, b"python", b"3.13", &digest, false, Egress::None, MIN)
        .expect("a module");
    let taken = memory::free_for_cells();
    let delta = host.read_snapshot(&delta).expect("valid");
    let delta = host.load_template(delta).expect("fits");
    let taken = taken - memory::free_for_cells();
    assert!(taken < MIB / FRAME_SIZE, "{taken} frames, not shared");
    let copy = |host: &mut Host, of| host.spawn_from_template(of, true, false).expect("a copy");
    let stays = copy(&mut host, base);
    host.reparent(stays, top, Actor::Host).expect("beside it");
    assert!(host.withdraw(base));
    host.reparent(base, rhizo_cap::HOST, Actor::Host)
        .expect("moved");
    let written = |host: &mut Host, id| {
        host.run_to_pause(id, b"written", Pause::Waits)
            .unwrap_or_else(|why| panic!("{why}"));
    };
    written(&mut host, stays);
    let later = copy(&mut host, delta);
    written(&mut host, later);

    host.unload_module(b"python", b"3.13").expect("loaded");
    for id in [later, top] {
        host.kill_tree(id, Actor::Host).expect("ended");
    }
    for t in [delta, base] {
        assert!(host.drop_template(t));
    }
}

/// Hostile (spec `cell-modules`, "A module never widens egress", task 1.7,
/// design D8): a root agent with egress `model` adds `requests`, whose
/// manifest asks for `model`, and the operator approves it. The module
/// child connects to an index (the echo server), to the model endpoint and
/// to another port of the host: only the model connects; the others fail
/// with `EACCES`, audited under the module child, which then waits until
/// it ends with its agent. Everything comes back
/// when they end. Not run without a card, an echo server and a model
/// server.
fn requests_grants_no_internet() {
    let opts = crate::wire::options();
    let (Some(echo), Some(model)) = (opts.echo, opts.llm) else {
        arch::console::BootConsole
            .write_bytes(b"(no network card, echo and model servers: not run) ");
        return;
    };
    let targets = [
        super::net::endpoint(echo),
        super::net::endpoint(model),
        super::net::endpoint((echo.0, 1)),
    ];
    no_internet(&targets);
    let before = memory_balance();
    no_internet(&targets);
    assert_eq!(memory_balance(), before, "every frame came back");
}

/// One round of [`requests_grants_no_internet`], `requests` connecting to
/// `targets`.
fn no_internet(targets: &[alloc::string::String]) {
    use rhizo_control::cell::kernel;
    let mut host = Host::new();
    assert!(
        host.wire_address(10_000_000_000).is_some(),
        "the card gets an address"
    );
    let model = crate::wire::model_egress();
    let agent = spawn(&mut host, "asker", &[b"requests"]);
    let limits = Quota {
        memory: 64 * MIB,
        sockets: 64,
        ..Quota::DEFAULT
    };
    assert!(host.set_limits(agent, limits, 2));
    host.set_policy(agent, model.clone(), model.clone(), Actor::Host)
        .expect("egress `model`");
    let policy =
        Policy::new(ONE, Approver::Host, &[entry(b"requests", b"", None)]).expect("a policy");
    host.set_modules(agent, policy).expect("its policy");
    host.grant_kernel(agent, kernel::MODULES)
        .expect("kernel endpoint");
    // It stays alive once it has answered, until the host has looked.
    let mut argv: Vec<&[u8]> = alloc::vec![b"hold"];
    argv.extend(targets.iter().map(|t| t.as_bytes()));
    let requests = spawn(&mut host, "reach", &argv);
    assert!(host.freeze(requests));
    host.load_module(
        requests,
        b"requests",
        b"2.32",
        &[0; 64],
        false,
        model.clone(),
        MIN,
    )
    .expect("a module");
    crate::audit::forget();
    // Egress the entry does not grant: it waits for the operator.
    host.run(|h| !h.host_approvals().is_empty());
    let asked = host.host_approvals();
    assert_eq!(asked.len(), 1);
    assert_eq!(&asked[0].1.module[..], b"requests");
    assert!(approve(&mut host, asked[0].0), "the operator approves");
    host.run(|h| h.output(agent).is_some_and(|o| o.ends_with(b"done\n")));
    let children: Vec<u32> = host.tree().children(agent).collect();
    assert_eq!(children.len(), 1, "the module child");
    let child = children[0];
    assert_eq!(
        host.tree().get(child).map(|n| n.egress().clone()),
        Some(model),
        "no wider than its agent's"
    );
    host.run(|h| h.output(child).is_some_and(|o| o.ends_with(b"\n")));
    assert_eq!(host.output(child), Some(&b"DCD\n"[..]));
    let denied: Vec<_> = core::iter::from_fn(crate::audit::take)
        .filter(|r| r.kind == crate::audit::Kind::Egress && r.cell == child)
        .collect();
    let first = alloc::format!("tcp {}", targets[0]);
    assert_eq!(
        denied.first().map(|r| r.detail.as_slice()),
        Some(first.as_bytes()),
        "the refusal is audited"
    );
    assert!(host.kill(agent));
    host.run(|_| false);
    assert_eq!(
        ended(&host, agent),
        (Ending::Killed, "kernel 0\nrequests 0 2\ndone\n".into())
    );
    assert_eq!(ended(&host, child), (Ending::Killed, "DCD\n".into()));
    assert!(host.drop_template(requests));
    assert!(host.tree().is_empty());
}

/// Hostile (spec `cell-modules`, "Module requests", "Refusals"; task 1.7,
/// design D2 and D8): an agent with egress `model` is refused a module
/// its policy does not name (`EACCES`), one loaded unsigned its entry
/// does not allow (`ENOENT`), `net`, whose manifest asks for `full`
/// (`EACCES`), and `big`, past its budget's memory (`EDQUOT`); it adds
/// `python`, then is refused a second past its budget's children
/// (`EDQUOT`). No refusal makes a cell or takes anything of the budget,
/// and those for its policy and its egress are audited. Everything comes
/// back when they end.
fn module_refusals() {
    refusals();
    let before = memory_balance();
    refusals();
    assert_eq!(memory_balance(), before, "every frame came back");
}

/// One round of [`module_refusals`].
fn refusals() {
    use crate::audit::Kind;
    use rhizo_control::cell::kernel;
    let mut host = Host::new();
    let agent = spawn(&mut host, "asker", &[b"refusals"]);
    let limits = Quota {
        memory: 64 * MIB,
        sockets: 64,
        ..Quota::DEFAULT
    };
    assert!(host.set_limits(agent, limits, 2));
    let model = crate::wire::model_egress();
    host.set_policy(agent, model.clone(), model, Actor::Host)
        .expect("egress `model`");
    let budget = Budget {
        children: 1,
        memory: 12 * MIB,
        cpu_ns: u64::MAX,
        sockets: 8,
    };
    let entries = [
        entry(b"python", b"3", None),
        entry(b"dev", b"", None),
        Entry {
            egress_granted: true,
            ..entry(b"net", b"", None)
        },
        entry(b"big", b"", None),
        entry(b"bare", b"", None),
    ];
    let policy = Policy::new(budget, Approver::Host, &entries).expect("a policy");
    host.set_modules(agent, policy).expect("its policy");
    host.grant_kernel(agent, kernel::MODULES)
        .expect("kernel endpoint");
    let echo = spawn(&mut host, "handles", &[b"echoes", b"parent"]);
    assert!(host.freeze(echo));
    let big = Limits {
        memory: 16 * MIB,
        ..MIN
    };
    for (name, unsigned, egress, least) in [
        (&b"python"[..], false, Egress::None, MIN),
        (b"dev", true, Egress::None, MIN),
        (b"net", false, Egress::Full, MIN),
        (b"big", false, Egress::None, big),
        (b"bare", false, Egress::None, Limits::ZERO),
    ] {
        host.load_module(echo, name, b"3.13", &[0; 64], unsigned, egress, least)
            .expect("a module");
    }
    crate::audit::forget();
    host.run(|h| h.output(agent).is_some_and(|o| o.ends_with(b"done\n")));
    assert!(host.host_approvals().is_empty(), "nothing waits");
    let children: Vec<u32> = host.tree().children(agent).collect();
    assert_eq!(children.len(), 1, "python only");
    let left = host.tree().modules_left(agent).expect("agent");
    assert_eq!(
        (left.children, left.memory, left.sockets),
        (0, 8 * MIB, 6),
        "python's share only"
    );
    // Those of one second fold into one more record, which leaves once
    // the second is over.
    let pause = spawn(&mut host, "sleeper", &[b"1100"]);
    host.run(|h| h.finished(pause).is_some());
    let audited: Vec<_> = core::iter::from_fn(crate::audit::take)
        .filter(|r| r.kind == Kind::Tree && r.cell == agent)
        .collect();
    let first = audited.first().map(|r| r.detail.as_slice());
    assert!(
        first.is_some_and(|d| d.starts_with(b"add of ruby ")),
        "{audited:?}"
    );
    let counted: u32 = audited.iter().map(|r| r.count).sum();
    assert_eq!(counted, 2, "the whitelist's and the egress's: {audited:?}");
    assert!(host.kill(agent));
    host.run(|_| false);
    assert_eq!(
        ended(&host, agent),
        (
            Ending::Killed,
            "kernel 0\nunlisted 13\nunsigned 2\nwide 13\nmemory 122\n\
             no memory 12\nno cpu 62\nno sockets 105\nadd 0 2\n\
             children 122\ndone\n"
                .into()
        )
    );
    assert!(host.drop_template(echo));
    assert!(host.tree().is_empty());
}

/// Hostile (spec `cell-modules`, "Module policy", "Subset for a child";
/// task 1.7, design D3 and D3a): no way of giving a cell a module policy
/// gives it more than its parent's. The host's placement of a child under
/// an agent is refused for a policy naming a module the agent's lacks, a
/// shorter version prefix, a higher cap, `ask` dropped, egress granted,
/// `unsigned` allowed, the parent as approver under the host and a budget
/// past the agent's, each leaving the child a root; a policy within the
/// agent's is taken. The host then cannot widen the child's policy,
/// narrow the agent's below its child's, or move the child under a cell
/// without a policy. From inside, an agent delegating with its parent
/// approving under its own host approver is refused, and a module
/// holding a delegated policy is refused each delegation past its own
/// (`EACCES`, making nothing) and makes one within it. The tree's
/// invariants hold throughout. Everything comes back when they end.
fn child_policy_is_a_subset() {
    placed();
    delegated();
    let before = memory_balance();
    placed();
    delegated();
    assert_eq!(memory_balance(), before, "every frame came back");
}

/// The agent's policy of [`child_policy_is_a_subset`]: four children and
/// 32 MiB, the host approving, `python` 3 capped at 8 MiB, `doc` marked
/// `ask`, `net` and `mid` and `sub`.
fn agent_policy() -> Policy {
    let budget = Budget {
        children: 4,
        memory: 32 * MIB,
        cpu_ns: u64::MAX,
        sockets: 16,
    };
    let entries = [
        entry(b"python", b"3", Some(8)),
        Entry {
            ask: true,
            ..entry(b"doc", b"", None)
        },
        entry(b"net", b"", None),
        entry(b"mid", b"", None),
        entry(b"sub", b"", None),
    ];
    Policy::new(budget, Approver::Host, &entries).expect("a policy")
}

/// The host's half of [`child_policy_is_a_subset`].
fn placed() {
    let mut host = Host::new();
    let agent = idle(&mut host);
    let limits = Quota {
        memory: 64 * MIB,
        sockets: 64,
        ..Quota::DEFAULT
    };
    assert!(host.set_limits(agent, limits, 8));
    host.set_modules(agent, agent_policy()).expect("its policy");
    let small = Budget {
        children: 1,
        memory: 4 * MIB,
        cpu_ns: u64::MAX,
        sockets: 2,
    };
    let policy =
        |budget, approver, e: Entry| Policy::new(budget, approver, &[e]).expect("a policy");
    let python = entry(b"python", b"3.13", Some(4));
    let wider = [
        policy(small, Approver::Host, entry(b"ruby", b"", None)),
        policy(small, Approver::Host, entry(b"python", b"", Some(4))),
        policy(small, Approver::Host, entry(b"python", b"3.13", Some(16))),
        policy(small, Approver::Host, entry(b"doc", b"", None)),
        policy(
            small,
            Approver::Host,
            Entry {
                egress_granted: true,
                ..python.clone()
            },
        ),
        policy(
            small,
            Approver::Host,
            Entry {
                unsigned: true,
                ..python.clone()
            },
        ),
        policy(small, Approver::Parent, python.clone()),
        policy(
            Budget {
                children: 5,
                ..small
            },
            Approver::Host,
            python.clone(),
        ),
    ];
    let spec = |modules| Spec {
        limits: Limits {
            memory: 16 * MIB,
            cpu_ns: u64::MAX,
            sockets: 8,
            cells: 1,
        },
        modules,
        ..Spec::default()
    };
    let child = idle(&mut host);
    for (at, p) in wider.iter().enumerate() {
        assert_eq!(
            host.adopt(child, agent, spec(p.clone()), Actor::Host),
            Err(TreeError::Denied),
            "policy {at} is wider than the agent's"
        );
        assert!(host.tree().get(child).is_some_and(|n| n.is_root()));
    }
    let within = policy(small, Approver::Host, python);
    host.adopt(child, agent, spec(within), Actor::Host)
        .expect("a policy within the agent's");
    for p in &wider[..2] {
        assert_eq!(
            host.set_modules(child, p.clone()),
            Err(TreeError::Denied),
            "no wider policy for the child"
        );
    }
    let narrow = Policy::new(TWO, Approver::Host, &[entry(b"doc", b"", None)]).expect("a policy");
    assert_eq!(
        host.set_modules(agent, narrow),
        Err(TreeError::Denied),
        "the agent's policy holds its child's"
    );
    let other = idle(&mut host);
    // Room for the child beside the agent's whole limit.
    let beside = Quota {
        memory: 32 * MIB,
        ..limits
    };
    assert!(host.set_limits(other, beside, 4));
    assert_eq!(
        host.reparent(child, other, Actor::Host),
        Err(TreeError::Denied),
        "no move under a cell without a policy"
    );
    assert_eq!(host.tree().check(), Ok(()));
    let tree = host.tree();
    assert_eq!(tree.get(child).map(|n| n.parent()), Some(agent));
    for id in [agent, other] {
        assert!(host.kill(id));
    }
    host.run(|_| false);
    assert!(host.tree().is_empty());
}

/// The cells' half of [`child_policy_is_a_subset`].
fn delegated() {
    use rhizo_control::cell::kernel;
    let mut host = Host::new();
    let agent = spawn(&mut host, "asker", &[b"subset"]);
    let limits = Quota {
        memory: 64 * MIB,
        sockets: 64,
        ..Quota::DEFAULT
    };
    assert!(host.set_limits(agent, limits, 8));
    host.set_modules(agent, agent_policy()).expect("its policy");
    host.grant_kernel(agent, kernel::MODULES)
        .expect("kernel endpoint");
    let mid = spawn(&mut host, "asker", &[b"mid"]);
    assert!(host.freeze(mid));
    // Its kernel endpoint, its channel to the agent and the one to `sub`,
    // with their descriptors.
    let room = Limits {
        memory: 8 * MIB,
        sockets: 6,
        ..MIN
    };
    host.load_module(mid, b"mid", b"1", &[0; 64], false, Egress::None, room)
        .expect("a module");
    let echo = spawn(&mut host, "handles", &[b"echoes", b"parent"]);
    assert!(host.freeze(echo));
    host.load_module(echo, b"sub", b"1", &[0; 64], false, Egress::None, MIN)
        .expect("a module");
    let done = |h: &mut Host, id| h.output(id).is_some_and(|o| o.ends_with(b"done\n"));
    host.run(|h| done(h, agent));
    let children: Vec<u32> = host.tree().children(agent).collect();
    assert_eq!(children.len(), 1, "mid");
    let mid_cell = children[0];
    host.run(|h| done(h, mid_cell));
    let tree = host.tree();
    assert_eq!(tree.check(), Ok(()));
    let subs: Vec<u32> = tree.children(mid_cell).collect();
    assert_eq!(subs.len(), 1, "only the delegation within made a cell");
    let sub = tree.get(subs[0]).expect("sub");
    assert_eq!(
        sub.modules().entries(),
        &[Entry {
            ask: true,
            ..entry(b"python", b"3.13.1", Some(2))
        }][..]
    );
    let output = host.output(mid_cell).map(<[u8]>::to_vec);
    assert_eq!(
        output.as_deref(),
        Some(
            &b"kernel 0\nlacks 13\nlooser 13\ncap 13\ngranted 13\nunsigned 13\nsub 0 3\n\
               done\n"[..]
        )
    );
    assert!(host.kill(agent));
    host.run(|_| false);
    assert_eq!(
        ended(&host, agent),
        (
            Ending::Killed,
            "kernel 0\napprover 13\nmid 0 2\ndone\n".into()
        )
    );
    assert!(host.drop_template(mid));
    assert!(host.drop_template(echo));
    assert!(host.tree().is_empty());
}

/// Hostile (spec `cell-modules`, "Module requests"; task 1.7, design D2):
/// an agent sends 3000 frames on its kernel endpoint, valid requests
/// changed by a fixed-seed generator, and gets one reply to each, with
/// its identifier, but to those carrying the endpoint itself, which no
/// one takes (`EPERM`). The modules those it made are, within its budget, are
/// module children with the limits and policies the tree allows. Once
/// the host has ended them, the agent's whole budget is back, and an add
/// it then sends is made. Everything comes back when they end.
fn module_requests_fuzzed() {
    fuzzed();
    let before = memory_balance();
    fuzzed();
    assert_eq!(memory_balance(), before, "every frame came back");
}

/// One round of [`module_requests_fuzzed`].
fn fuzzed() {
    use rhizo_control::cell::kernel;
    let mut host = Host::new();
    let agent = spawn(&mut host, "asker", &[b"fuzz"]);
    let limits = Quota {
        memory: 64 * MIB,
        sockets: 64,
        ..Quota::DEFAULT
    };
    assert!(host.set_limits(agent, limits, 4));
    let entries = [entry(b"python", b"", Some(8))];
    let policy = Policy::new(TWO, Approver::Parent, &entries).expect("a policy");
    host.set_modules(agent, policy).expect("its policy");
    host.grant_kernel(agent, kernel::MODULES)
        .expect("kernel endpoint");
    let echo = spawn(&mut host, "handles", &[b"echoes", b"parent"]);
    assert!(host.freeze(echo));
    host.load_module(echo, b"python", b"3.13", &[0; 64], false, Egress::None, MIN)
        .expect("a module");
    host.run(|h| h.output(agent).is_some_and(|o| o.ends_with(b"done\n")));
    let out =
        alloc::string::String::from_utf8_lossy(host.output(agent).expect("live")).into_owned();
    let count = |what: &str| -> usize {
        out.lines()
            .find_map(|l| l.strip_prefix(what)?.strip_prefix(' ')?.parse().ok())
            .unwrap_or_else(|| panic!("{what}: {out}"))
    };
    let (made, unmoved) = (count("made"), count("unmoved"));
    assert_eq!(count("answered") + unmoved, 3000, "{out}");
    assert!(unmoved > 0, "some carried the endpoint: {out}");
    let tree = host.tree();
    assert_eq!(tree.check(), Ok(()));
    let children: Vec<u32> = tree.children(agent).collect();
    assert_eq!(children.len(), made, "a module for each add made: {out}");
    assert!(made <= 2, "within the budget: {out}");
    for &c in &children {
        let n = tree.get(c).expect("a module child");
        assert!(n.is_module());
        assert!(n.limits().memory <= 8 * MIB, "within the entry's cap");
    }
    for &c in &children {
        assert!(host.kill(c));
        host.run(|h| h.finished(c).is_some());
    }
    assert_eq!(host.tree().modules_left(agent), Some(TWO), "all back");
    assert!(host.host_approvals().is_empty(), "nothing waits");
    assert!(host.wake(agent));
    let after = |o: &[u8]| o.ends_with(b"\n") && o.windows(6).any(|w| w == b"after ");
    host.run(|h| h.output(agent).is_some_and(after));
    assert!(host.kill(agent));
    host.run(|_| false);
    let (ending, out) = ended(&host, agent);
    assert_eq!(ending, Ending::Killed, "{out}");
    let last = out.lines().last().unwrap_or_default();
    assert!(last.starts_with("after 0 "), "{out}");
    assert!(host.drop_template(echo));
    assert!(host.tree().is_empty());
}

/// Spec `cell-modules`, "An agent asks for a new module" and "Lockfile
/// request bounds" (task 3.2b, design D5): a cell asks the operator for a
/// module with a lockfile on its kernel endpoint, with the `modules`
/// right. The kernel keeps one per
/// cell until the host takes it (`EBUSY` meanwhile), refuses one past
/// 16 KiB (`EMSGSIZE`) or empty (`EINVAL`), audits each kept, and drops
/// the one kept when the cell is suspended. Everything comes back.
fn lockfile_requests_wait_for_the_host() {
    lockfiles();
    let before = memory_balance();
    lockfiles();
    assert_eq!(memory_balance(), before, "every frame came back");
}

/// One round of [`lockfile_requests_wait_for_the_host`].
fn lockfiles() {
    use crate::audit::Kind;
    use rhizo_control::cell::kernel;
    const LOCK: &[u8] = b"rhizo-demo==1.0 \\\n    --hash=sha256:00\n";
    let mut host = Host::new();
    let agent = spawn(&mut host, "asker", &[b"lockfile"]);
    host.grant_kernel(agent, kernel::MODULES)
        .expect("kernel endpoint");
    crate::audit::forget();
    host.run(|h| h.output(agent).is_some_and(|o| o.ends_with(b"done\n")));
    let out =
        alloc::string::String::from_utf8_lossy(host.output(agent).expect("live")).into_owned();
    let n: u32 = out
        .lines()
        .find_map(|l| l.strip_prefix("request 0 ")?.parse().ok())
        .unwrap_or_else(|| panic!("{out}"));
    assert!(
        out.starts_with("kernel 0\nbig 90\nempty 22\nrequest 0 ")
            && out.ends_with("\nagain 16\ndone\n"),
        "at most 16 KiB, none empty, one kept per cell: {out}"
    );
    let taken = host.take_lockfiles();
    assert_eq!(taken.len(), 1);
    assert_eq!((taken[0].id, taken[0].cell), (n, agent));
    assert_eq!(taken[0].lockfile, LOCK);
    // Taken, it is forgotten, and the cell may ask again.
    let again = |o: &[u8]| o.windows(8).any(|w| w == b"after 0 ") && o.ends_with(b"\n");
    host.run(|h| h.output(agent).is_some_and(again));
    let records: Vec<_> = core::iter::from_fn(crate::audit::take)
        .filter(|r| r.kind == Kind::ModuleRequested)
        .collect();
    assert_eq!(records.len(), 2, "each one kept is audited");
    assert!(records.iter().all(|r| r.cell == agent));
    let said = alloc::string::String::from_utf8_lossy(&records[0].detail).into_owned();
    assert_eq!(
        said,
        alloc::format!("module request {n}: a lockfile of 39 bytes")
    );
    // Suspended, its lockfile is dropped.
    let snapshot = host.suspend(agent).expect("suspended");
    assert!(host.take_lockfiles().is_empty(), "dropped on the suspend");
    let resumed = host
        .resume(snapshot, Resume::Eager, true, true)
        .expect("resumed");
    assert!(host.kill(resumed));
    host.run(|_| false);
    assert!(host.take_lockfiles().is_empty());
    assert!(host.tree().is_empty());
}

/// Spec `cell-modules`, "Lockfile request bounds": 64 lockfiles of 16 KiB
/// from one domain and one of another, together more than a frame holds,
/// all reach the operator over several replies, oldest first, each reply
/// within a frame. Everything comes back.
fn no_lockfile_is_lost_to_a_full_reply() {
    full_lockfiles();
    let before = memory_balance();
    full_lockfiles();
    assert_eq!(memory_balance(), before, "every frame came back");
}

/// One round of [`no_lockfile_is_lost_to_a_full_reply`].
fn full_lockfiles() {
    use rhizo_control::cell::kernel;
    use rhizo_control::{Body, Message};
    let mut host = Host::new();
    let ask = |host: &mut Host, mode: &[u8]| {
        let id = spawn(host, "asker", &[mode]);
        host.grant_kernel(id, kernel::MODULES)
            .expect("kernel endpoint");
        id
    };
    let crowd = ask(&mut host, b"full-lockfile");
    let limits = Quota {
        memory: 96 * MIB,
        sockets: 128,
        ..Quota::DEFAULT
    };
    assert!(host.set_limits(crowd, limits, 63), "room for its children");
    let mut askers = alloc::vec![crowd];
    for _ in 1..64 {
        let id = ask(&mut host, b"full-lockfile");
        let limits = Limits {
            memory: MIB,
            cpu_ns: u64::MAX,
            sockets: 1,
            cells: 0,
        };
        let spec = Spec {
            limits,
            ..Spec::default()
        };
        host.adopt(id, crowd, spec, Actor::Host)
            .expect("in the crowd's domain");
        askers.push(id);
    }
    host.run(|h| {
        askers
            .iter()
            .all(|&id| h.output(id).is_some_and(|o| o.ends_with(b"full 0\n")))
    });
    let other = ask(&mut host, b"lockfile");
    host.run(|h| h.output(other).is_some_and(|o| o.ends_with(b"done\n")));
    assert_ne!(host.domain(other), host.domain(crowd));
    let mut taken = Vec::new();
    loop {
        let some = host.take_lockfiles();
        if some.is_empty() {
            break;
        }
        taken.extend(some.iter().map(|m| (m.id, m.cell)));
        let reply = Message::Done {
            ns: 0,
            body: Body::ModuleRequests(some),
        };
        let mut decoder = rhizo_control::Decoder::default();
        let frame = reply
            .encode(1)
            .into_iter()
            .find_map(|b| match decoder.push(b) {
                Some(rhizo_control::Item::Frame(frame)) => Some(frame),
                _ => None,
            });
        assert!(
            frame.is_some_and(|f| Message::decode(&f) == Ok(reply)),
            "the reply after {} lockfiles is not refused",
            taken.len()
        );
    }
    assert_eq!(taken.len(), 65, "none lost");
    assert!(taken.is_sorted_by_key(|m| m.0), "oldest first");
    assert_eq!(taken[64].1, other);
    askers.push(other);
    for id in askers.into_iter().rev() {
        assert!(host.kill(id));
    }
    host.run(|_| false);
    assert!(host.tree().is_empty());
}
