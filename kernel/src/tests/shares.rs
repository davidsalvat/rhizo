//! How cells share the CPUs: by weight between domains, within caps per
//! subtree (design D23 of `add-cell-hierarchy`), and where they run when
//! domains have exclusive CPU sets (design D17).

use super::*;
use crate::cell::{Posted, now_ns};
use rhizo_cap::{Actor, Error as TreeError, HOST, Limits, OnParentEnd, Spec};
use rhizo_cell::quota::Quota;
use rhizo_control::audit::Kind;
use rhizo_sched::SLICE_NS;

/// This area's tests, in execution order.
pub(super) const ALL: &[TestCase] = &[
    ktest_case!(domains_share_by_weight, 45),
    ktest_case!(root_weights_share_a_cpu, 25),
    ktest_case!(children_a_cell_asks_for_share_its_part, 50),
    ktest_case!(children_a_capped_cell_asks_for_are_within_its_cap, 50),
    ktest_case!(cells_run_below_a_capped_one_are_within_its_cap, 25),
    ktest_case!(children_that_come_and_go_have_the_tree_learnt_once, 50),
    ktest_case!(a_first_child_without_memory_changes_nothing, 50),
    ktest_case!(a_sleeper_wakes_as_soon_by_weight, 25),
    ktest_case!(cells_that_come_and_go_get_no_more, 25),
    ktest_case!(every_cell_of_every_domain_runs, 25),
    ktest_case!(a_cell_run_to_its_pause_is_charged_once),
    ktest_case!(a_cell_already_at_its_pause_waits_for_no_step),
    ktest_case!(cpu_cap_holds, 25),
    ktest_case!(cpu_cap_holds_a_gang, 25),
    ktest_case!(a_cap_holds_over_time, 45),
    ktest_case!(a_suspended_cell_keeps_its_debt),
    ktest_case!(a_stopped_cell_ends_at_once),
    ktest_case!(short_slices_are_charged_whole),
    ktest_case!(what_comes_before_a_slice_weighs_little),
    ktest_case!(timers_no_thread_runs_for_are_charged),
    ktest_case!(an_ended_cell_is_charged),
    ktest_case!(a_count_is_the_time_cells_ran),
    ktest_case!(a_count_adds_the_cpus_of_a_cell),
    ktest_case!(a_count_sees_what_the_kernel_does_for_a_cell),
    ktest_case!(cpu_time_children_used_is_spent, 25),
    ktest_case!(cpu_time_used_elsewhere_is_not_the_parents, 25),
    ktest_case!(a_moved_cell_pays_where_it_ran, 25),
    ktest_case!(time_used_is_paid_once_all_the_way_round, 25),
    ktest_case!(exclusive_sets_hold, 25),
    ktest_case!(a_set_follows_the_cells_of_its_domain, 25),
    ktest_case!(a_set_goes_with_its_root, 25),
    ktest_case!(idle_cpus_outside_a_set_wait, 25),
    ktest_case!(deadlines_in_a_set_are_met, 25),
    ktest_case!(reparented_root_takes_its_set, 25),
    ktest_case!(an_end_in_a_set_leaves_the_shares_of_the_rest, 25),
    ktest_case!(a_set_given_while_suspended_holds, 25),
    ktest_case!(cells_kept_stay_within_the_cap, 25),
    ktest_case!(promoted_copies_weigh_no_more, 25),
    ktest_case!(stopped_cells_keep_their_part_of_a_cap),
    ktest_case!(a_run_waits_for_every_set),
    ktest_case!(shares_without_memory_are_refused, 25),
];

const MIB: u64 = 1 << 20;

/// A root's limits: 20 MiB (a reserved root, admitted against the memory
/// cells can take: design D4 of `add-cell-hierarchy`), CPU time counted (a
/// quota no test reaches), and room for `cells` descendants.
fn parent(host: &mut Host, id: u32, cells: u32) {
    let quota = Quota {
        memory: 20 * MIB,
        cpu_ns: u64::MAX - 1,
        ..Quota::DEFAULT
    };
    assert!(host.set_limits(id, quota, cells), "limits of {id}");
}

/// A child's spec: `mib` MiB, `cpu_ns` of CPU time (finite: counted), one
/// socket per cell, `cells` descendants, and CPU cap `cpu_max`
/// (thousandths of a CPU, `u32::MAX`: none).
fn child(mib: u64, cpu_ns: u64, cells: u32, cpu_max: u32) -> Spec {
    Spec {
        limits: Limits {
            memory: mib * MIB,
            cpu_ns,
            sockets: cells + 1,
            cells,
        },
        cpu_max,
        ..Spec::default()
    }
}

/// A spinning cell placed by the host under `under` with `spec`.
fn spinner_under(host: &mut Host, under: u32, spec: Spec) -> u32 {
    let id = spawn(host, "spin", &[]);
    host.adopt(id, under, spec, Actor::Host).expect("placed");
    id
}

/// The CPU time of `cells`, all live.
fn cpu_of(host: &mut Host, cells: &[u32]) -> u64 {
    cells.iter().map(|&c| host.cpu_ns(c).expect("live")).sum()
}

/// One CPU stepping through every cell for at least `ns`, and until the
/// CPU time the scheduler charged the domains of cells `x` and `y` is 20
/// times the longest slice charged (the most it moves in one step): their
/// charges and that slice. Within one slice of its weight's part each
/// (design D23), a domain's share is then within 5 % of it.
fn charged_until(host: &mut Host, x: u32, y: u32, ns: u64) -> (u64, u64, u64) {
    let charged = |host: &mut Host, id| host.charged_ns(id).expect("shared by weight");
    let (t0, mut longest, mut before) = (now_ns(), 0, 0);
    loop {
        host.step();
        let (a, b) = (charged(host, x), charged(host, y));
        longest = longest.max(a + b - before);
        before = a + b;
        if now_ns() - t0 >= ns && a + b >= 20 * longest {
            return (a, b, longest);
        }
    }
}

/// Spec `scheduling`, "Beside two busy domains a CPU": the median delay of a
/// cell that sleeps 1 ms at a time is by weight at most four times what it
/// is round robin on the same host just before, and does not grow: over the
/// second fifty sleeps it is at most twice that of the first, and a round
/// robin delay more.
fn a_sleeper_wakes_as_soon_by_weight() {
    // The two medians and how long it took, `None` if longer than `most`.
    let delays = |weight, most| {
        let mut host = Host::new();
        for _ in 0..2 * crate::smp::count() {
            spawn(&mut host, "spin", &[]);
        }
        let id = spawn(&mut host, "threads", &[b"doze"]);
        let spec = Spec {
            weight,
            ..Spec::default()
        };
        host.place(id, HOST, spec, 0).expect("placed");
        assert_eq!(host.shares_by_weight(), weight != 100);
        let t0 = now_ns();
        host.run_until(t0.saturating_add(most), |h| h.finished(id).is_some());
        let took = now_ns() - t0;
        host.finished(id)?;
        let (ending, out) = ended(&host, id);
        assert_eq!(ending, Ending::Exit(0));
        let mut halves = out.lines().map(|l| {
            let ns = l.strip_prefix("late_ns=").expect("a delay");
            ns.parse::<u64>().expect("a number")
        });
        let halves = (
            halves.next().expect("first"),
            halves.next().expect("second"),
        );
        Some((halves, took))
    };
    let ((a, b), took) = delays(100, u64::MAX).expect("round robin");
    let robin = a.max(b);
    let Some(((first, second), _)) = delays(101, 4 * took) else {
        panic!("a hundred sleeps took over 4 times the {took} ns of round robin");
    };
    assert!(
        first.max(second) <= 4 * robin && second <= 2 * first + robin,
        "{first} then {second} ns late by weight, {robin} round robin"
    );
}

/// Spec `cell-hierarchy`, "Many cells do not buy CPU": on one CPU, a
/// domain of 16 spinning cells (a root and 15 children) and a domain of
/// one, with equal weights, each get half the CPU time the scheduler
/// charges, within 5 % (round robin per cell would give the one cell a
/// seventeenth), over at least 2 s and 20 of the longest slice charged
/// (change `fix-fair-bound`): each domain is within one slice of its
/// half (design D23), however long a busy host stretched the slices.
pub(super) fn domains_share_by_weight() {
    let mut host = Host::new();
    let root = spawn(&mut host, "spin", &[]);
    parent(&mut host, root, 15);
    let mut many = alloc::vec![root];
    for _ in 0..15 {
        many.push(spinner_under(
            &mut host,
            root,
            child(1, 1 << 56, 0, u32::MAX),
        ));
    }
    let one = spawn(&mut host, "spin", &[]);
    parent(&mut host, one, 0);
    assert_eq!(host.domain(many[15]), host.domain(root), "one domain");
    let (a, b, longest) = charged_until(&mut host, root, one, 2_000_000_000);
    let pct = 100 * b / (a + b);
    assert!(
        (45..=55).contains(&pct),
        "the one cell's domain got {pct} % ({b} ns of {}, longest slice {longest} ns)",
        a + b
    );
    for id in many.into_iter().rev().chain([one]) {
        assert!(host.kill(id));
    }
    assert!(host.tree().is_empty());
}

/// A cell that asks for `n` children that spin, as mode `busy` of the
/// `asker` cell does, once it has them; and what was frozen for it.
fn busy_family(host: &mut Host, kind: &[u8], n: u8, cpu_max: u32) -> (u32, Option<u32>) {
    use super::modules::{TWO, entry};
    use rhizo_cap::modules::{Approver, Budget, Policy};
    use rhizo_control::cell::kernel;
    let mut files = rhizo_fs::Fs::new();
    files
        .put_file(b"/spin", crate::cell::test_image("spin"))
        .expect("a program in its files");
    let count = [b'0' + n];
    let args: &[&[u8]] = &[b"asker", b"busy", kind, &count];
    let image = crate::cell::test_image("asker");
    let id = host
        .spawn_with_files(image, args, files, true, false)
        .expect("spawn asker");
    let budget = Quota {
        memory: 64 * MIB,
        sockets: 64,
        ..Quota::DEFAULT
    };
    assert!(host.set_limits(id, budget, 8), "a budget for children");
    let spec = Spec {
        cpu_max,
        ..host.tree().spec(id).expect("in the tree")
    };
    host.place(id, HOST, spec, 0).expect("capped");
    host.grant_kernel(id, kernel::ALL).expect("kernel endpoint");
    let frozen = matches!(kind, b"template" | b"module").then(|| {
        let spin = spawn(host, "spin", &[]);
        assert!(host.freeze(spin));
        spin
    });
    match (kind, frozen) {
        (b"template", Some(spin)) => {
            let control = rhizo_cap::Rights::CONTROL;
            host.grant(Actor::Host, id, spin, control, b"tpl")
                .expect("a control handle on the template");
        }
        (b"module", Some(spin)) => {
            let budget = Budget {
                children: n.into(),
                memory: 16 * MIB,
                sockets: 16,
                ..TWO
            };
            let entries = [entry(b"busy", b"", None)];
            let policy = Policy::new(budget, Approver::Parent, &entries).expect("a policy");
            host.set_modules(id, policy).expect("its policy");
            let least = Limits {
                memory: MIB,
                sockets: 1,
                ..Limits::ZERO
            };
            let none = rhizo_cap::Egress::None;
            host.load_module(spin, b"busy", b"1", &[0; 64], false, none, least)
                .expect("a module");
        }
        _ => {}
    }
    host.run(|h| said(h, id, "busy\n") && h.asleep(id));
    assert_eq!(host.tree().children(id).count(), usize::from(n), "asked");
    (id, frozen)
}

/// Spec `scheduling`, "Children a cell asks for": however it asks for them,
/// they and the cell share its domain's part. On one CPU a cell with two or
/// eight busy children gets half beside one busy root; on several, an even
/// part beside as many roots as fill them.
fn children_a_cell_asks_for_share_its_part() {
    let families: [(&[u8], u8); 5] = [
        (b"copy", 2),
        (b"program", 2),
        (b"template", 2),
        (b"module", 2),
        (b"copy", 8),
    ];
    for (kind, n) in families {
        let mut host = Host::new();
        let (id, frozen) = busy_family(&mut host, kind, n, u32::MAX);
        assert!(host.shares_by_weight(), "with children");
        let name = core::str::from_utf8(kind).expect("text");
        let cpus = crate::smp::count();
        let roots: Vec<u32> = (0..2 * cpus - 1)
            .map(|_| spawn(&mut host, "spin", &[]))
            .collect();
        let all = |h: &mut Host| {
            let charged = |h: &mut Host, id| h.charged_ns(id).expect("shared by weight");
            let roots: u64 = roots.iter().map(|&r| charged(h, r)).sum();
            (charged(h, id), roots)
        };
        let before = all(&mut host);
        // A hundred slices as they are counted, and twenty of the longest one:
        // what a domain has not paid of such a one is then little.
        host.run(|h| {
            let counted = h.counted_slice_ns().expect("shared").max(SLICE_NS);
            let longest = h.longest_slice_ns().expect("shared");
            let now = all(h);
            now.0 + now.1 - before.0 - before.1 > cpus as u64 * (100 * counted + 20 * longest)
        });
        let now = all(&mut host);
        let (a, rest) = (now.0 - before.0, now.1 - before.1);
        let even = (a + rest) / (2 * cpus as u64);
        assert!(
            a * 100 <= even * 120 && a * 100 >= even * 80,
            "{name} {n}: {a} of {even}"
        );
        host.kill_tree(id, Actor::Host).expect("ended");
        assert!(roots.into_iter().all(|r| host.kill(r)));
        if let Some(spin) = frozen.filter(|_| kind == b"template") {
            assert!(host.drop_template(spin));
        }
    }
}

/// Spec `cell-hierarchy`, "CPU caps per subtree": a capped cell gets the
/// children it asks for, of each kind, and all of them together with it stay
/// within its cap.
fn children_a_capped_cell_asks_for_are_within_its_cap() {
    const CAP: u32 = 250;
    for kind in [&b"copy"[..], b"program", b"template", b"module"] {
        let mut host = Host::new();
        let (id, frozen) = busy_family(&mut host, kind, 2, CAP);
        let name = core::str::from_utf8(kind).expect("text");
        for n in host.tree().children(id) {
            let max = host.tree().spec(n).expect("a child").cpu_max;
            assert_eq!(max, CAP, "{name}");
        }
        keeps_to_its_cap(&mut host, id, CAP, name);
        host.kill_tree(id, Actor::Host).expect("ended");
        if let Some(spin) = frozen.filter(|_| kind == b"template") {
            assert!(host.drop_template(spin));
        }
    }
}

/// The domain of root `id`, capped at `cpu_max` and spinning, gets for two
/// seconds no more than that.
fn keeps_to_its_cap(host: &mut Host, id: u32, cpu_max: u32, name: &str) {
    let before = host.charged_ns(id).expect("shared by weight");
    let t0 = now_ns();
    host.run_until(t0 + 2_000_000_000, |_| false);
    let wall = now_ns() - t0;
    let used = host.charged_ns(id).expect("shared by weight") - before;
    // A period more that the run is in, and a slice past the cap on each CPU.
    let longest = host.longest_slice_ns().expect("shared");
    let most = (wall + 100_000_000) * u64::from(cpu_max) / 1000
        + crate::smp::count() as u64 * longest.max(SLICE_NS);
    assert!(used > 0 && used <= most, "{name}: {used} of {most}");
}

/// The same requirement for cells the operator runs below a capped one
/// without a cap: a child, a grandchild, and one with a cap of its own.
fn cells_run_below_a_capped_one_are_within_its_cap() {
    let mut host = Host::new();
    let root = spawn(&mut host, "idle", &[]);
    parent(&mut host, root, 8);
    let spec = Spec {
        cpu_max: 250,
        ..host.tree().spec(root).expect("in the tree")
    };
    host.place(root, HOST, spec, 0).expect("capped");
    let none = u32::MAX;
    let below = spinner_under(&mut host, root, child(4, 1 << 40, 1, none));
    let last = spinner_under(&mut host, below, child(1, 1 << 38, 0, none));
    let own = spinner_under(&mut host, root, child(1, 1 << 38, 0, 100));
    let cap = |host: &Host, id| host.tree().spec(id).expect("a child").cpu_max;
    let caps = [below, last, own].map(|c| cap(&host, c));
    assert_eq!(caps, [250, 250, 100]);
    // A copy has its source's own cap.
    let twin = host.fork(own, 1).expect("a copy")[0];
    assert_eq!(cap(&host, twin), 100, "a copy");
    // One loaded from a file, saved without a cap, has its new parent's.
    let saved = spawn(&mut host, "spin", &[]);
    let snapshot = host.suspend(saved).expect("suspended");
    let bytes = snapshot.export(&DirectMap, crate::arch::mem::crc32c);
    let file = Snapshot::from_bytes(bytes, arch::user::MACHINE, crate::arch::mem::crc32c)
        .expect("a snapshot");
    assert_eq!(file.tree().spec.cpu_max, none, "saved without");
    let loaded = host
        .resume(file, Resume::Eager, false, false)
        .unwrap_or_else(|_| panic!("not loaded"));
    let spec = child(1, 1 << 38, 0, none);
    host.place(loaded, root, spec, 0).expect("placed");
    assert_eq!(cap(&host, loaded), 250, "from a file");
    let wide = spawn(&mut host, "idle", &[]);
    let refused = host.adopt(wide, root, child(1, 1 << 38, 0, 251), Actor::Host);
    assert_eq!(refused, Err(TreeError::Denied), "a wider cap");
    assert!(host.kill(wide));
    keeps_to_its_cap(&mut host, root, 250, "run");
    host.kill_tree(root, Actor::Host).expect("ended");
}

/// An `asker` that asks for a child each time the host wakes it, asleep.
fn asker_of_one(host: &mut Host) -> u32 {
    let id = spawn(host, "asker", &[b"child", b"goes-on"]);
    let budget = Quota {
        memory: 32 * MIB,
        sockets: 32,
        ..Quota::DEFAULT
    };
    assert!(host.set_limits(id, budget, 1), "room for a child");
    host.grant_kernel(id, rhizo_control::cell::kernel::SPAWN)
        .expect("kernel endpoint");
    host.run(|h| h.asleep(id));
    assert!(!host.shares_by_weight(), "a cell alone");
    id
}

/// Spec `scheduling`, "Round robin comes back after a while": a cell that
/// asks for a child and lets it end, a thousand times, has the scheduler
/// learn the tree once.
fn children_that_come_and_go_have_the_tree_learnt_once() {
    let mut host = Host::new();
    let id = asker_of_one(&mut host);
    for _ in 0..1_000 {
        assert!(host.wake(id));
        host.run(|h| !h.take_finished().is_empty());
        host.run(|h| h.asleep(id));
        assert!(host.shares_by_weight(), "its child only just ended");
    }
    assert_eq!(host.shares_learnt().0, 1);
    host.even_sooner(1_000_000_000);
    assert!(host.shares_by_weight(), "not a while yet");
    host.even_sooner(u64::MAX);
    assert!(!host.shares_by_weight(), "nothing needs weights any more");
    assert!(host.kill(id));
}

/// Spec `scheduling`, "A first child without memory": with no room for the
/// shares of a large tree, a cell's first child is refused, the tree and
/// round robin stay, and once there is memory it is made.
fn a_first_child_without_memory_changes_nothing() {
    let mut host = Host::new();
    let id = asker_of_one(&mut host);
    host.crowd(32_000);
    let before = host.tree().clone();
    crate::cell::drop_images();
    let full = Full::new(true);
    assert!(host.wake(id));
    host.run(|h| said(h, id, "refused 12\n") && h.asleep(id));
    let same = *host.tree() == before;
    full.free();
    assert!(same, "a refused child changes nothing");
    assert!(!host.shares_by_weight(), "round robin still");
    assert!(host.wake(id));
    host.run(|h| !h.take_finished().is_empty());
    assert!(host.shares_by_weight(), "with memory");
    host.crowd(0);
    assert!(host.kill(id));
}

/// Spec `cell-hierarchy`, "CPU weights between domains": on one CPU, two
/// spinning roots placed with weights 300 and 100 (protocol version 4,
/// `run --cpu-weight`) get three quarters and one quarter of the CPU time
/// the scheduler charges, within 5 %, over at least 1 s and 20 of the
/// longest slice charged (change `fix-share-test`). The scheduler keeps
/// each domain within one slice of its weight's part (design D23), so 20
/// slices bound the share to 5 %, however long a busy host stretched them.
pub(super) fn root_weights_share_a_cpu() {
    let mut host = Host::new();
    let mut root = |weight| {
        let id = spawn(&mut host, "spin", &[]);
        parent(&mut host, id, 0);
        let spec = Spec {
            weight,
            ..Spec::default()
        };
        host.place(id, HOST, spec, 0).expect("placed");
        id
    };
    let (heavy, light) = (root(300), root(100));
    let (a, b, longest) = charged_until(&mut host, heavy, light, 1_000_000_000);
    let pct = 100 * a / (a + b);
    assert!(
        (70..=80).contains(&pct),
        "weight 300 got {pct} % ({a} ns of {}, longest slice {longest} ns)",
        a + b
    );
    for id in [heavy, light] {
        assert!(host.kill(id));
    }
    assert!(host.tree().is_empty());
}

/// Spec `scheduling`, "Cells that come and go" and "On several CPUs": one
/// spinning cell for each CPU, beside a sibling of ten times their weight
/// whose children, twice as many, each end once they ran and are followed by
/// another. Those that stay get at least half of their part.
fn cells_that_come_and_go_get_no_more() {
    let mut host = Host::new();
    let n = crate::smp::count() as u32;
    let root = spawn(&mut host, "idle", &[]);
    parent(&mut host, root, 3 * n + 1);
    let spec = |cells, weight| Spec {
        weight,
        ..child(u64::from(cells) + 1, 1u64 << (40 + cells), cells, u32::MAX)
    };
    let stay: Vec<u32> = (0..n)
        .map(|_| spinner_under(&mut host, root, spec(0, 100)))
        .collect();
    let maker = spawn(&mut host, "idle", &[]);
    host.adopt(maker, root, spec(2 * n, 1000), Actor::Host)
        .expect("placed");
    // It has no work itself, but its weight counts beside its children's.
    let new = |host: &mut Host| spinner_under(host, maker, spec(0, 1000 / n as u16));
    let mut come: Vec<u32> = (0..2 * n).map(|_| new(&mut host)).collect();
    let (t0, mut theirs, mut ends) = (now_ns(), 0, 0);
    while now_ns() < t0 + 1_000_000_000 {
        let ran = |h: &mut Host| come.iter().position(|&c| h.cpu_ns(c) > Some(0));
        host.run_until(t0 + 2_000_000_000, |h| ran(h).is_some());
        let Some(at) = ran(&mut host) else { continue };
        theirs += host.cpu_ns(come[at]).expect("live");
        ends += 1;
        assert!(host.kill(come[at]));
        come[at] = new(&mut host);
    }
    let used = cpu_of(&mut host, &stay);
    assert!(ends > 10, "{ends} ends");
    // Of 100 for each and 1000 for the maker, half of which it leaves.
    let part = u64::from(n) * (used + theirs) / u64::from(n + 5);
    assert!(
        2 * used >= part,
        "those that stay got {used} ns of {part}, the {ends} others {theirs} ns"
    );
    for id in come.into_iter().chain([maker]).chain(stay).chain([root]) {
        assert!(host.kill(id));
    }
    assert!(host.tree().is_empty());
}

/// Three roots of one weight with two, five and five spinning children, which
/// come in several orders: every child runs again before all of them used 200
/// of the longest slice charged together, whichever queues they are in
/// (`scheduling`: an account on each CPU). It ends by the CPU time they got,
/// not by the clock: a slow host makes it longer.
fn every_cell_of_every_domain_runs() {
    for order in [
        [2, 2, 0, 1, 2, 0, 0, 2, 0, 0, 2, 1],
        [1, 2, 0, 0, 0, 1, 1, 1, 1, 2, 0, 0],
        [2, 0, 2, 1, 1, 2, 1, 2, 1, 0, 2, 1],
    ] {
        let mut host = Host::new();
        let roots = [0; 3].map(|_| {
            let root = spawn(&mut host, "idle", &[]);
            parent(&mut host, root, 5);
            root
        });
        // Asleep, they take no queue's place.
        for root in roots {
            host.run_to_pause(root, b"idle", Pause::Waits)
                .expect("asleep");
        }
        let cells = order.map(|root: usize| {
            let spec = child(1, 1 << 40, 0, u32::MAX);
            spinner_under(&mut host, roots[root], spec)
        });
        for round in 0..5 {
            let before = cells.map(|c| host.cpu_ns(c).expect("live"));
            let charged = |h: &mut Host| -> u64 {
                let of = roots.map(|r| h.charged_ns(r).expect("shared by weight"));
                of.iter().sum()
            };
            let used = charged(&mut host);
            // One cell a look, which is as short as the control kernel's
            // between two slices: each may wait for the cell's CPU.
            let mut left = cells.iter().zip(before).peekable();
            host.run(|h| {
                let longest = h.longest_slice_ns().expect("shared by weight");
                if charged(h) - used > 200 * longest.max(SLICE_NS) {
                    return true;
                }
                left.next_if(|&(&c, b)| h.cpu_ns(c) > Some(b));
                left.peek().is_none()
            });
            // A sign of life for each round: a busy host takes seconds for one.
            arch::console::BootConsole.write_bytes(b".");
            let after = cells.map(|c| host.cpu_ns(c).expect("live"));
            assert!(
                after.iter().zip(before).all(|(&a, b)| a > b),
                "{order:?}, round {round}: {before:?} to {after:?}"
            );
        }
        for id in cells.into_iter().chain(roots) {
            assert!(host.kill(id));
        }
        assert!(host.tree().is_empty());
    }
}

/// A cell that got to its pause while the host ran others is there when the
/// host asks for it: no other cell runs first, and none is waited for.
fn a_cell_already_at_its_pause_waits_for_no_step() {
    let mut host = Host::new();
    let (cell, other) = (spawn(&mut host, "idle", &[]), spawn(&mut host, "spin", &[]));
    parent(&mut host, other, 0);
    host.run(|h| h.asleep(cell));
    let used = host.cpu_ns(other);
    for pause in [Pause::Waits, Pause::Slice] {
        host.run_to_pause(cell, b"idle", pause).expect("there");
        assert_eq!(host.cpu_ns(other), used, "nothing ran before {pause:?}");
    }
    assert!(host.kill(cell) && host.kill(other));
}

/// While cells share by weight, a cell the host runs slice after slice to
/// its pause, before its turn, is charged each slice from its own start
/// (design D23), and the others still get their turns.
fn a_cell_run_to_its_pause_is_charged_once() {
    let mut host = Host::new();
    let mut root = |args: &[&[u8]]| {
        let id = spawn(&mut host, "spin", args);
        parent(&mut host, id, 0);
        let spec = Spec {
            weight: 300,
            ..Spec::default()
        };
        host.place(id, HOST, spec, 0).expect("placed");
        id
    };
    let (held, other) = (root(&[b"ms", b"60"]), root(&[]));
    let charged = |host: &mut Host, id| host.charged_ns(id).expect("shared by weight");
    // Its first slice may count from `GAP_NS` before it is taken: not from
    // before `t0`.
    let t0 = now_ns();
    while now_ns() < t0 + rhizo_sched::GAP_NS {}
    host.run_to_pause(held, b"spinning", Pause::Waits)
        .expect("asleep after 60 ms");
    let elapsed = now_ns() - t0;
    let (used, before) = (charged(&mut host, held), charged(&mut host, other));
    assert!(used >= 2 * SLICE_NS, "it ran for {used} ns: several slices");
    // Both cells': the other had whole slices before the first printed.
    let all = used + before;
    assert!(all <= elapsed, "charged {all} ns in {elapsed} ns");
    host.step();
    assert!(charged(&mut host, other) > before, "the other cell runs");
    for id in [held, other] {
        assert!(host.kill(id));
    }
}

/// Spec `cell-hierarchy`, "Capped subtree": a subtree of two spinning
/// cells capped at 0.25 CPU (under an idle root), alone on idle CPUs, gets
/// its cap's budgets and at most the slice in progress on each CPU running
/// it (one with `ktest`, two with `ktest-smp`), and no less than its cap
/// lets it.
fn cpu_cap_holds() {
    let mut host = Host::new();
    host.wait_unwatched();
    let root = spawn(&mut host, "idle", &[]);
    parent(&mut host, root, 2);
    let top = spinner_under(&mut host, root, child(8, 1 << 60, 1, 250));
    let capped = [
        top,
        spinner_under(&mut host, top, child(1, 1 << 58, 0, 250)),
    ];
    let t0 = now_ns();
    let (elapsed, late) = run_on_time(&mut host, 1_000_000_000);
    let used = cpu_of(&mut host, &capped);
    let running = (capped.len() as u64).min(crate::smp::count() as u64);
    let slice = host.longest_slice_ns().expect("shared by weight");
    let most = budgets(t0, elapsed, 250) + running * slice;
    assert!(
        used <= most,
        "the capped subtree used {used} ns in {elapsed} ns (at most {most})"
    );
    let least = still_runs(elapsed - late, 250);
    assert!(
        used >= least,
        "it still ran: {used} ns of {least} in {elapsed} ns, {late} taken off"
    );
    for id in [capped[1], capped[0], root] {
        assert!(host.kill(id));
    }
    assert!(host.tree().is_empty());
}

/// Spec `cell-hierarchy`, "Threads on several CPUs": a cell capped at 0.25
/// CPU spins with four threads next to idle CPUs. Together they get at most
/// 25 % of one CPU plus a slice per period for each CPU, whether every
/// thread keeps its CPU for its slice or they take turns at leaving, so that
/// some CPU always runs the cell, and all their time is charged. Meanwhile a
/// fifth thread's deadlines pass: the CPUs held out of the cell do not look
/// for work over and over.
///
/// Limit: the bound grows with the longest slice seen. Once a busy host
/// stretches slices past about 75 ms, four CPUs without a cap stay under it
/// too, and only the other checks say anything.
fn cpu_cap_holds_a_gang() {
    capped_gang(|looks, most| {
        assert!(looks <= most, "{looks} looks for work (at most {most})");
    });
}

/// The checks of [`cpu_cap_holds_a_gang`], with `looks_hold` for how often
/// idle CPUs looked for work and the most they should: with requests on the
/// disk, the boot CPU looks at it over and over by design.
pub(super) fn capped_gang(looks_hold: fn(u64, u64)) {
    use crate::prof::{self, Count};
    const PERIOD: u64 = rhizo_sched::fair::PERIOD_NS;
    let cpus = crate::smp::count() as u64;
    for stint_ms in [b"0", b"3"] {
        let mut host = Host::new();
        host.wait_unwatched();
        let root = spawn(&mut host, "idle", &[]);
        parent(&mut host, root, 1);
        let gang = spawn(&mut host, "threads", &[b"gang", stint_ms]);
        let spec = child(8, 1 << 60, 0, 250);
        host.adopt(gang, root, spec, Actor::Host).expect("placed");
        let (looks, t0) = (prof::get(Count::IdleLooks), now_ns());
        let (elapsed, late) = run_on_time(&mut host, 1_000_000_000);
        let looks = prof::get(Count::IdleLooks) - looks;
        let used = cpu_of(&mut host, &[gang]);
        let charged = host.charged_ns(root).expect("shared by weight");
        assert!(charged >= used, "charged {charged} ns of {used} ns");
        let periods = elapsed.div_ceil(PERIOD) + 1;
        let slice = host.longest_slice_ns().expect("shared by weight");
        let most = budgets(t0, elapsed, 250) + cpus.min(4) * slice;
        assert!(
            used <= most,
            "used {used} ns in {elapsed} ns (at most {most})"
        );
        let least = still_runs(elapsed - late, 250);
        assert!(
            used >= least,
            "it still ran: {used} ns of {least} in {elapsed} ns, {late} taken off"
        );
        looks_hold(looks, periods * cpus * 20);
        for id in [gang, root] {
            assert!(host.kill(id));
        }
    }
}

/// Root `idle` with a child, `name` run with `args`, capped at `cpu_max`
/// thousandths of a CPU, for a test of what runs past the cap.
fn capped_under_idle(host: &mut Host, name: &str, args: &[&[u8]], cpu_max: u32) -> [u32; 2] {
    let root = spawn(host, "idle", &[]);
    parent(host, root, 1);
    let cell = spawn(host, name, args);
    host.adopt(cell, root, child(8, 1 << 60, 0, cpu_max), Actor::Host)
        .expect("placed");
    [cell, root]
}

/// What a cap of `cpu_max` thousandths of a CPU gives in the `time` ns from
/// `t0` on: a whole budget in each period of the clock they touch.
pub(super) fn budgets(t0: u64, time: u64, cpu_max: u32) -> u64 {
    const PERIOD: u64 = rhizo_sched::fair::PERIOD_NS;
    let periods = (t0 + time) / PERIOD - t0 / PERIOD + 1;
    periods * (PERIOD / 1000 * u64::from(cpu_max))
}

/// The least a subtree that always has work uses in `time` ns, alone on idle
/// CPUs, under a cap of `cpu_max` thousandths of a CPU: it runs, or it is
/// stopped, a period at most for each budget it used.
fn still_runs(time: u64, cpu_max: u32) -> u64 {
    time / (1000 + u64::from(cpu_max)) * u64::from(cpu_max)
}

/// Notes the timed waits from now on, for [`late_since`].
pub(super) fn note_waits() {
    crate::prof::WAITS.with(|w| *w = Some(Vec::new()));
}

/// Of the time since `from`, when [`note_waits`] was called, that in which a
/// CPU was still to come back from a wait that was over: a host that lets the
/// VM stand makes a stopped cell go on, or a sleeper wake, that much later.
/// That our own timers are not late, `timed_waits_last_as_long_on_every_cpu`
/// checks.
pub(super) fn late_since(from: u64) -> u64 {
    let mut ended = crate::prof::WAITS.with(|w| w.clone()).unwrap_or_default();
    ended.sort_unstable();
    // Those of several CPUs at once count once.
    let (mut late, mut to) = (0, from);
    for (due, end) in ended {
        late += end.saturating_sub(due.max(to));
        to = to.max(end);
    }
    late
}

/// Runs `host` until `ns` went by besides the time that waits were late.
/// Returns how long it ran and that time.
fn run_on_time(host: &mut Host, ns: u64) -> (u64, u64) {
    let from = now_ns();
    note_waits();
    loop {
        let late = late_since(from);
        let time = now_ns() - from;
        let left = (ns + late).saturating_sub(time);
        if left == 0 {
            crate::prof::WAITS.with(|w| *w = None);
            return (time, late);
        }
        assert!(time < 10 * ns, "waits ended late for {late} ns of {time}");
        host.run_until(now_ns() + left, |_| false);
    }
}

/// Spec `cell-hierarchy`, "A small cap on many CPUs" (design D1 of
/// `owe-cap-overrun`): over 20 periods and more, a subtree under a cap of
/// 0.05 or 0.5 CPU, with a cell per CPU (up to 4) that spins or makes calls
/// longer than a slice, uses its cap's budget in each period they touch,
/// and the slices in progress.
fn a_cap_holds_over_time() {
    const PERIOD: u64 = rhizo_sched::fair::PERIOD_NS;
    let cells = crate::smp::count().min(4) as u32;
    let long: &[&[u8]] = &[b"fill", b"4194304", b"1000000000"];
    for (name, args) in [("spin", &[][..]), ("longcall", long)] {
        for cpu_max in [50, 500] {
            let mut host = Host::new();
            host.wait_unwatched();
            let root = spawn(&mut host, "idle", &[]);
            let quota = Quota {
                memory: 48 * MIB,
                cpu_ns: u64::MAX - 1,
                ..Quota::DEFAULT
            };
            assert!(host.set_limits(root, quota, cells + 1));
            let top = spawn(&mut host, "idle", &[]);
            let spec = child(8 * u64::from(cells) + 2, 1 << 62, cells, cpu_max);
            host.adopt(top, root, spec, Actor::Host).expect("placed");
            let busy: Vec<u32> = (0..cells)
                .map(|_| {
                    let id = spawn(&mut host, name, args);
                    let spec = child(8, 1 << 58, 0, cpu_max);
                    host.adopt(id, top, spec, Actor::Host).expect("placed");
                    id
                })
                .collect();
            let t0 = now_ns();
            let (time, late) = run_on_time(&mut host, 20 * PERIOD);
            let used = cpu_of(&mut host, &busy);
            let slice = host.longest_slice_ns().expect("shared by weight");
            let most = budgets(t0, time, cpu_max) + u64::from(cells) * slice;
            assert!(
                used <= most,
                "{name}, cap {cpu_max}: {used} ns in {time} ns (at most {most}, slices to {slice})"
            );
            let least = still_runs(time - late, cpu_max);
            assert!(
                used >= least,
                "{name}, cap {cpu_max}: only {used} ns of {least} in {time} ns, {late} taken off"
            );
            for id in busy.into_iter().chain([top, root]) {
                assert!(host.kill(id));
            }
        }
    }
}

/// Spec `cell-hierarchy`, "Suspended to forget": a cell capped at 0.05 CPU,
/// suspended and resumed over and over, owes what it ran past its cap all
/// the same.
fn a_suspended_cell_keeps_its_debt() {
    let mut host = Host::new();
    host.wait_unwatched();
    let [mut cell, root] = capped_under_idle(&mut host, "spin", &[], 50);
    let t0 = now_ns();
    for _ in 0..40 {
        host.run_until(now_ns() + 30_000_000, |_| false);
        let snapshot = host.suspend(cell).expect("suspended");
        cell = host
            .resume(snapshot, Resume::Eager, false, false)
            .unwrap_or_else(|_| panic!("not resumed"));
    }
    let (time, used) = (now_ns() - t0, cpu_of(&mut host, &[cell]));
    let slice = host.longest_slice_ns().expect("shared by weight");
    let most = budgets(t0, time, 50) + slice;
    assert!(used > 0, "it ran");
    assert!(used <= most, "{used} ns in {time} ns (at most {most})");
    for id in [cell, root] {
        assert!(host.kill(id));
    }
}

/// Design D4 of `owe-cap-overrun`: a cell its cap holds is ended by a
/// signal, killed and suspended at once, not when it may run again.
fn a_stopped_cell_ends_at_once() {
    for how in 0..3 {
        let mut host = Host::new();
        let [cell, root] = capped_under_idle(&mut host, "spin", &[], 1);
        while cpu_of(&mut host, &[cell]) == 0 {
            host.step();
        }
        // A hundred budgets: its first slice may be shorter than one.
        host.charge_moved(cell, SLICE_NS);
        assert!(host.cap_holds(cell), "its cap holds it");
        match how {
            0 => {
                assert_eq!(host.signal(cell, 15), Posted::Live);
                let ended = host.finished(cell).map(|f| f.ending);
                assert_eq!(ended, Some(Ending::Signal(15)));
            }
            1 => assert!(host.kill(cell)),
            _ => {
                let snapshot = host.suspend(cell).expect("suspended");
                host.drop_snapshot(&snapshot);
            }
        }
        assert!(host.tree().get(cell).is_none(), "gone");
        assert!(host.kill(root));
        assert!(host.tree().is_empty());
    }
}

/// Spec `isolation`, "Slices as short as they come": a cell with one thread
/// in `pause` and an ignored `SIGALRM` every microsecond, whose slices are
/// one look at its timer. Its quota counts what the scheduler charges it.
fn short_slices_are_charged_whole() {
    let mut host = Host::new();
    let root = spawn(&mut host, "idle", &[]);
    let quota = Quota {
        memory: 16 * MIB,
        cpu_ns: u64::MAX - 1,
        ..Quota::DEFAULT
    };
    assert!(host.set_limits(root, quota, 1), "limits of {root}");
    let storm = spawn(&mut host, "signals", &[b"timer-storm", b"0"]);
    let spec = child(8, 1 << 60, 0, u32::MAX);
    host.adopt(storm, root, spec, Actor::Host).expect("placed");
    host.run(|h| h.output(storm) == Some(b"storming\n"));
    let counts = |host: &mut Host| {
        let charged = host.charged_ns(root).expect("shared by weight");
        // The root's too, all in one domain: its last slice before it sleeps
        // may come after "storming".
        (cpu_of(host, &[storm, root]), charged)
    };
    let before = counts(&mut host);
    host.run_until(now_ns() + 500_000_000, |_| false);
    let after = counts(&mut host);
    let (used, charged) = (after.0 - before.0, after.1 - before.1);
    assert!(charged > 0, "it ran");
    let least = charged / 100 * 99;
    assert!(used >= least, "{used} ns of {charged} ns counted");
    for id in [storm, root] {
        assert!(host.kill(id));
    }
}

/// Spec `isolation`, "Beside slices as short as they come": whatever comes
/// before a slice on its CPU, the filing of a neighbour whose slices are as
/// short as they come or a millisecond of the host's work, counts at most
/// `GAP_NS` against the quota of the cell that runs next.
fn what_comes_before_a_slice_weighs_little() {
    let mut host = Host::new();
    let cells = [("spin", &[][..]), ("signals", &[&b"timer-storm"[..], b"0"])];
    let cells = cells.map(|(name, args)| {
        let id = spawn(&mut host, name, args);
        let quota = Quota {
            cpu_ns: 1 << 60,
            ..Quota::DEFAULT
        };
        assert!(host.set_quota(id, quota));
        id
    });
    host.run(|h| h.output(cells[1]) == Some(b"storming\n"));
    let mut ran = [0; 2];
    for _ in 0..40 {
        let from = now_ns();
        while now_ns() < from + 1_000_000 {}
        let before = cells.map(|c| cpu_of(&mut host, &[c]));
        let start = now_ns();
        host.step();
        let most = now_ns() - start + rhizo_sched::GAP_NS;
        let after = cells.map(|c| cpu_of(&mut host, &[c]));
        for i in 0..2 {
            let used = after[i] - before[i];
            assert!(used <= most, "{used} ns counted, {most} ns at most");
            ran[i] += u32::from(used > 0);
        }
    }
    assert!(ran.iter().all(|&n| n > 5), "both ran: {ran:?}");
    for id in cells {
        assert!(host.kill(id));
    }
}

/// Spec `isolation`, "A timer no thread runs for": every thread in `pause`,
/// two or many, and an ignored `SIGALRM` every microsecond, so all the
/// cell's CPU time is the kernel's. The scheduler counts it from when a CPU
/// takes the cell to when it files it; the quota misses only taking and
/// filing, a fixed work per slice. With two threads it must still count more
/// than it misses; with many, whose looks weigh most, nine tenths: on one
/// CPU only, as on several the host may wait seconds for the cell's lock.
fn timers_no_thread_runs_for_are_charged() {
    let all = [(&b"1"[..], 5), (b"200", 9)];
    let here = if crate::smp::count() == 1 { 2 } else { 1 };
    for (extra, tenths) in &all[..here] {
        let mut host = Host::new();
        let root = spawn(&mut host, "idle", &[]);
        let quota = Quota {
            memory: 48 * MIB, // the many threads' stacks
            cpu_ns: u64::MAX - 1,
            ..Quota::DEFAULT
        };
        assert!(host.set_limits(root, quota, 1), "limits of {root}");
        let storm = spawn(&mut host, "signals", &[b"timer-storm", extra]);
        let spec = child(40, 1 << 60, 0, u32::MAX);
        host.adopt(storm, root, spec, Actor::Host).expect("placed");
        host.run(|h| h.output(storm) == Some(b"storming\n"));
        host.run_until(now_ns() + 50_000_000, |_| false); // all in `pause`
        let counts = |host: &mut Host| {
            let charged = host.charged_ns(root).expect("shared by weight");
            (cpu_of(host, &[storm]), charged)
        };
        let before = counts(&mut host);
        host.run_until(now_ns() + 1_000_000_000, |_| false);
        let after = counts(&mut host);
        let (used, charged) = (after.0 - before.0, after.1 - before.1);
        assert!(charged > 0, "it ran");
        let least = charged / 10 * tenths;
        assert!(used >= least, "{used} ns of {charged} ns counted");
        for id in [storm, root] {
            assert!(host.kill(id));
        }
    }
}

/// Spec `scheduling`, "CPU time counted on request": two spinning roots, scheduled round robin,
/// count the time one CPU gave them and no more, the first slice from
/// `GAP_NS` before it at most; a copy of one starts at nothing, and one that
/// ended has no count.
fn a_count_is_the_time_cells_ran() {
    counts_the_time(0);
}

/// The same, and the two count all but 5 % of the time that passes. Under
/// `-icount` only (step `ktest-icount`): a host stops a VM between two slices
/// as well.
pub(super) fn two_cells_count_all_the_time() {
    counts_the_time(95);
}

/// Two spinning cells run for a second and count at least `percent` of it.
fn counts_the_time(percent: u64) {
    let mut host = Host::new();
    let cells = [(); 2].map(|()| spawn(&mut host, "spin", &[]));
    let t0 = now_ns();
    for id in cells {
        assert_eq!(host.count_cpu(id), None, "the first question");
    }
    while now_ns() - t0 < 1_000_000_000 {
        host.step();
    }
    let counted = cells.map(|id| host.count_cpu(id).expect("counted").ns);
    assert!(counted.iter().all(|&ns| ns > 0), "both ran: {counted:?}");
    let counted: u64 = counted.iter().sum();
    let passed = now_ns() - t0;
    assert!(
        counted <= passed + rhizo_sched::GAP_NS && counted >= passed / 100 * percent,
        "{counted} ns counted of {passed}"
    );
    let copy = host.fork(cells[0], 1).expect("a copy")[0];
    assert_eq!(host.count_cpu(copy), None, "a copy starts at nothing");
    for id in [copy, cells[0], cells[1]] {
        assert!(host.kill(id));
        assert_eq!(host.count_cpu(id), None, "{id} ended");
    }
}

/// Spec `scheduling`, "CPU time counted on request": a cell with a thread spinning on each of
/// two CPUs counts both. As a thread moves to another CPU, the one it leaves
/// is still in the cell and counts too.
fn a_count_adds_the_cpus_of_a_cell() {
    if crate::smp::count() == 1 {
        return;
    }
    let mut host = Host::new();
    let id = spawn(&mut host, "threads", &[b"spin", b"2"]);
    host.run_until(now_ns() + 50_000_000, |_| false); // both threads run
    assert_eq!(host.count_cpu(id), None);
    let t0 = now_ns();
    host.run_until(t0 + 1_000_000_000, |_| false);
    let counted = host.count_cpu(id).expect("counted").ns;
    let passed = now_ns() - t0;
    // The first slice of each CPU may have begun up to `GAP_NS` before `t0`.
    let most = (passed + rhizo_sched::GAP_NS) * crate::smp::count() as u64;
    assert!(
        counted >= passed / 2 * 3 && counted <= most,
        "{counted} ns counted in {passed}"
    );
    assert!(host.kill(id));
}

/// Spec `scheduling`, "CPU time counted on request": a cell without a CPU time limit, whose
/// time is all the kernel's (`timers_no_thread_runs_for_are_charged`),
/// counts nine tenths at least of what its domain is charged.
fn a_count_sees_what_the_kernel_does_for_a_cell() {
    let mut host = Host::new();
    let root = spawn(&mut host, "idle", &[]);
    let quota = Quota {
        memory: 20 * MIB,
        ..Quota::DEFAULT
    };
    assert_eq!(quota.cpu_ns, u64::MAX, "no limit");
    assert!(host.set_limits(root, quota, 1), "limits of {root}");
    let storm = spawn(&mut host, "signals", &[b"timer-storm", b"1"]);
    let spec = child(8, u64::MAX, 0, u32::MAX);
    host.adopt(storm, root, spec, Actor::Host).expect("placed");
    host.run(|h| h.output(storm) == Some(b"storming\n"));
    assert_eq!(host.count_cpu(storm), None);
    let before = host.charged_ns(root).expect("shared by weight");
    host.run_until(now_ns() + 1_000_000_000, |_| false);
    let counted = host.count_cpu(storm).expect("counted").ns;
    let charged = host.charged_ns(root).expect("shared by weight") - before;
    assert!(
        charged > 0 && counted >= charged / 10 * 9 && counted <= charged,
        "{counted} ns counted of {charged} charged"
    );
    for id in [storm, root] {
        assert!(host.kill(id));
    }
}

/// Spec `cell-hierarchy`, "A cell that ends within its slice": the time it
/// ran is charged to its domain, whose other cells sleep (one of them a
/// child, so the domain is still shared by weight once the cell ended).
fn an_ended_cell_is_charged() {
    let mut host = Host::new();
    let root = spawn(&mut host, "idle", &[]);
    parent(&mut host, root, 2);
    let spec = child(1, 1 << 60, 0, u32::MAX);
    let sleeper = spawn(&mut host, "idle", &[]);
    host.adopt(sleeper, root, spec.clone(), Actor::Host)
        .expect("placed");
    host.run_until(now_ns() + 20_000_000, |_| false); // both sleep
    let ended = spawn(&mut host, "hello", &[]);
    host.adopt(ended, root, spec, Actor::Host).expect("placed");
    let before = host.charged_ns(root).expect("shared by weight");
    host.run_until(now_ns() + 1_000_000_000, |h| h.finished(ended).is_some());
    let after = host.charged_ns(root).expect("shared by weight");
    assert!(after > before, "charged {before} ns, then {after} ns");
    for id in [sleeper, root] {
        assert!(host.kill(id));
    }
}

/// Spec `cell-hierarchy`, "CPU time spent through children", hostile: a
/// cell with 2 s of CPU time has children spin for it, one after another.
/// Whichever way each ends, what it used does not come back to the cell
/// with its reservation; what it did not use does.
fn cpu_time_children_used_is_spent() {
    // Far apart: a cell that spins alone overruns by up to its slice of two
    // ticks, 20 ms, and by whatever its host stalls.
    const SPIN: u64 = 20_000_000;
    const LIMIT: u64 = 400_000_000;
    let mut host = Host::new();
    let mut root = spawn(&mut host, "idle", &[]);
    let quota = Quota {
        memory: 20 * MIB,
        cpu_ns: 2_000_000_000,
        ..Quota::DEFAULT
    };
    assert!(host.set_limits(root, quota, 4));
    let left = cpu_left;
    let spins = |host: &mut Host, id| spin_for(host, id, SPIN);
    for how in [
        "killed",
        "its snapshot dropped",
        "a template dropped",
        "with its parent",
        "under a suspended parent",
    ] {
        let before = left(&host, root);
        let cell = spinner_under(&mut host, root, child(4, LIMIT, 1, u32::MAX));
        let mut used = spins(&mut host, cell);
        match how {
            "killed" => assert!(host.kill(cell)),
            "its snapshot dropped" => {
                let snapshot = host.suspend(cell).expect("suspended");
                host.drop_snapshot(&snapshot);
            }
            "a template dropped" => {
                assert!(host.freeze(cell));
                assert!(host.drop_template(cell));
            }
            "with its parent" => {
                let below = spinner_under(&mut host, cell, child(1, LIMIT / 2, 0, u32::MAX));
                used = spins(&mut host, below) + host.cpu_ns(cell).expect("live");
                assert!(host.kill(cell));
            }
            _ => {
                let snapshot = host.suspend(root).expect("suspended");
                assert!(host.kill(cell));
                let back = host.resume(snapshot, Resume::Eager, false, false);
                root = back.expect("resumed");
            }
        }
        let after = left(&host, root);
        assert_eq!(
            before - after,
            used,
            "{how}: {after} ns left of {before}, {used} used"
        );
    }
    assert!(host.kill(root));
    assert!(host.tree().is_empty());
}

/// The CPU time `root` may still use, itself and through its children.
fn cpu_left(host: &Host, root: u32) -> u64 {
    let own = host.tree().own(root).expect("the root").cpu_ns;
    own + (host.tree().children(root))
        .map(|c| host.tree().get(c).expect("a child").limits().cpu_ns)
        .sum::<u64>()
}

/// Runs cell `id` until it used `ns` of CPU time; returns what it used.
fn spin_for(host: &mut Host, id: u32, ns: u64) -> u64 {
    while host.cpu_ns(id).expect("live") < ns {
        host.step();
    }
    host.cpu_ns(id).expect("live")
}

/// Spec `cell-hierarchy`, "CPU time used elsewhere": a file whose cell used
/// more than the limit it gets under a parent, loaded there as a cell and
/// as a template, and a copy of a template's snapshot, whose cell used half
/// of its own: each counts from its place, and the parent pays for that.
fn cpu_time_used_elsewhere_is_not_the_parents() {
    // Far apart: a cell that spins alone overruns by up to its slice of two
    // ticks, 20 ms, and by whatever its host stalls.
    const SPIN: u64 = 20_000_000;
    const LIMIT: u64 = 400_000_000;
    let mut host = Host::new();
    let root = spawn(&mut host, "idle", &[]);
    let quota = Quota {
        memory: 20 * MIB,
        cpu_ns: 1_000_000_000,
        ..Quota::DEFAULT
    };
    assert!(host.set_limits(root, quota, 4));
    let spec = || child(4, LIMIT, 0, u32::MAX);
    let runs_and_pays = |host: &mut Host, cell: u32| {
        let before = cpu_left(host, root);
        assert_eq!(host.tree().get(cell).expect("live").parent(), root);
        let used = spin_for(host, cell, SPIN);
        assert!(used < LIMIT / 2, "{used} ns: more than it used here");
        assert!(host.kill(cell));
        assert_eq!(before - cpu_left(host, root), used, "paid and used");
    };

    let cell = spawn(&mut host, "spin", &[]);
    assert!(host.set_limits(cell, quota, 0));
    spin_for(&mut host, cell, LIMIT + SPIN);
    let snapshot = host.suspend(cell).expect("suspended");
    let bytes = snapshot.export(&DirectMap, crate::arch::mem::crc32c);
    host.drop_snapshot(&snapshot);
    drop(snapshot);
    let load = || {
        let crc = crate::arch::mem::crc32c;
        let mut file =
            Snapshot::from_bytes(bytes.clone(), arch::user::MACHINE, crc).expect("a snapshot");
        crate::cell::to_place(&mut file);
        file
    };
    let loaded = host
        .resume(load(), Resume::Eager, false, false)
        .unwrap_or_else(|_| panic!("not loaded"));
    host.place(loaded, root, spec(), 0).expect("placed");
    runs_and_pays(&mut host, loaded);

    let before = cpu_left(&host, root);
    let template = host
        .load_template(load())
        .unwrap_or_else(|_| panic!("not loaded"));
    host.place(template, root, spec(), 0).expect("placed");
    assert!(host.drop_template(template));
    assert_eq!(cpu_left(&host, root), before, "it never ran here");

    let template = spinner_under(&mut host, root, spec());
    spin_for(&mut host, template, LIMIT / 2);
    assert!(host.freeze(template));
    let snapshot = host.template_snapshot(template).expect("a snapshot");
    let copy = host
        .resume(snapshot, Resume::Eager, false, false)
        .unwrap_or_else(|_| panic!("not resumed"));
    runs_and_pays(&mut host, copy);
    assert!(host.drop_template(template) && host.kill(root));
    assert!(host.tree().is_empty());
}

/// Spec `cell-hierarchy`, "CPU time is paid where it is used": the time a
/// cell and its child used leaves the limits where they used it when the
/// cell moves, and their counts start anew, whether it is live, loaded from
/// a file, suspended, a template or has nothing left. A refused move
/// changes nothing.
fn a_moved_cell_pays_where_it_ran() {
    const SPIN: u64 = 20_000_000;
    const LIMIT: u64 = 1_000_000_000;
    const ALL: u64 = 4_000_000_000;
    let mut host = Host::new();
    let [a, b, small] = [ALL, ALL, SPIN].map(|cpu_ns| {
        let id = spawn(&mut host, "idle", &[]);
        let quota = Quota {
            memory: 20 * MIB,
            cpu_ns,
            ..Quota::DEFAULT
        };
        assert!(host.set_limits(id, quota, 4));
        id
    });
    let limit = |host: &Host, id| host.tree().get(id).expect("there").limits().cpu_ns;
    let own = |host: &Host, id| host.tree().own(id).expect("there").cpu_ns;
    let spec = |cells| child(4, LIMIT, cells, u32::MAX);
    let crc = crate::arch::mem::crc32c;

    // Live, with a child, from `a` to `b`; refused by `small` first.
    let cell = spinner_under(&mut host, a, spec(1));
    let below = spinner_under(&mut host, cell, child(1, LIMIT / 4, 0, u32::MAX));
    spin_for(&mut host, cell, SPIN);
    spin_for(&mut host, below, SPIN);
    let used = [cell, below].map(|c| host.cpu_ns(c).expect("live"));
    let refused = host.reparent(cell, small, Actor::Host);
    assert_eq!(refused, Err(TreeError::Budget));
    assert_eq!([cell, below].map(|c| host.cpu_ns(c).expect("live")), used);
    assert_eq!((limit(&host, a), limit(&host, cell)), (ALL, LIMIT));
    host.reparent(cell, b, Actor::Host).expect("moved");
    let first = used[0] + used[1];
    assert_eq!((limit(&host, a), own(&host, a)), (ALL - first, ALL - first));
    assert_eq!(limit(&host, cell), LIMIT - first);
    assert_eq!(limit(&host, below), LIMIT / 4 - used[1]);
    assert_eq!([cell, below].map(|c| host.cpu_ns(c)), [Some(0); 2]);
    spin_for(&mut host, below, SPIN);
    let then = cpu_of(&mut host, &[cell, below]);
    assert!(host.kill(cell));
    assert_eq!(
        (limit(&host, a), limit(&host, b)),
        (ALL - first, ALL - then)
    );
    let left = ALL - then;

    // Suspended, then resumed and ended, saved to a file on the way or not.
    let (mut spent, mut file) = (first, None);
    for save in [false, true] {
        let cell = spinner_under(&mut host, a, spec(0));
        let used = spin_for(&mut host, cell, SPIN);
        let mut snapshot = host.suspend(cell).expect("suspended");
        host.reparent(cell, b, Actor::Host).expect("moved");
        spent += used;
        assert_eq!(limit(&host, a), ALL - spent);
        if save {
            host.record_suspended(&mut snapshot, cell);
            let bytes = snapshot.export(&DirectMap, crc);
            let read = Snapshot::from_bytes(bytes, arch::user::MACHINE, crc).expect("a snapshot");
            let state = read.state();
            assert_eq!((state.cpu_ns, state.quota.cpu_ns), (0, LIMIT - used));
            file = Some((read, used));
        }
        let cell = host
            .resume(snapshot, Resume::Eager, false, false)
            .unwrap_or_else(|_| panic!("not resumed"));
        assert_eq!(
            (host.cpu_ns(cell), limit(&host, cell)),
            (Some(0), LIMIT - used)
        );
        assert!(host.kill(cell));
        assert_eq!(limit(&host, b), left);
    }
    let (file, used) = file.expect("saved");

    // Loaded as a root, where it used more, then moved.
    let loaded = host
        .resume(file, Resume::Eager, false, false)
        .unwrap_or_else(|_| panic!("not loaded"));
    let used = used + spin_for(&mut host, loaded, SPIN);
    host.reparent(loaded, b, Actor::Host).expect("moved");
    assert_eq!(
        (host.cpu_ns(loaded), limit(&host, loaded)),
        (Some(0), LIMIT - used)
    );
    assert_eq!(own(&host, b), left - (LIMIT - used), "only what was left");
    let then = spin_for(&mut host, loaded, SPIN);
    assert!(host.kill(loaded));
    assert_eq!(limit(&host, b), left - then);

    // A template: its copies get what it had left.
    let template = spinner_under(&mut host, a, spec(0));
    let used = spin_for(&mut host, template, SPIN);
    assert!(host.freeze(template));
    host.reparent(template, b, Actor::Host).expect("moved");
    let copy = host
        .spawn_from_template(template, false, false)
        .expect("a copy");
    assert_eq!(
        (host.cpu_ns(copy), limit(&host, copy)),
        (Some(0), LIMIT - used)
    );
    let before = limit(&host, b);
    assert!(host.drop_template(template) && host.kill(copy));
    assert_eq!(limit(&host, b), before, "neither ran here");

    // Nothing left: zero, not no limit, and it ends at its next slice.
    let cell = spinner_under(&mut host, a, spec(0));
    let used = spin_for(&mut host, cell, SPIN);
    let quota = Quota {
        memory: 4 * MIB,
        cpu_ns: used,
        sockets: 1,
        ..Quota::DEFAULT
    };
    assert!(host.set_limits(cell, quota, 0));
    host.reparent(cell, b, Actor::Host).expect("moved");
    assert_eq!(limit(&host, cell), 0);
    let mut slices = 0;
    while host.finished(cell).is_none() {
        host.step();
        slices += 1;
        assert!(slices < 20, "it goes on with nothing left");
    }
    for id in [a, b, small] {
        assert!(host.kill(id));
    }
    assert!(host.tree().is_empty());
}

/// Spec `cell-hierarchy`, "CPU time is paid where it is used", all the way
/// round: a cell uses time, is moved, uses more, is suspended, saved and
/// loaded two times, and each copy uses more under a third parent. The
/// budgets lost, in all, the time that was used, each part where it was;
/// each copy starts with what the saved cell had left.
fn time_used_is_paid_once_all_the_way_round() {
    const SPIN: u64 = 20_000_000;
    const LIMIT: u64 = 1_000_000_000;
    const ALL: u64 = 4_000_000_000;
    let mut host = Host::new();
    let [a, b, c] = [(); 3].map(|()| {
        let id = spawn(&mut host, "idle", &[]);
        let quota = Quota {
            memory: 20 * MIB,
            cpu_ns: ALL,
            ..Quota::DEFAULT
        };
        assert!(host.set_limits(id, quota, 4));
        id
    });
    let limit = |host: &Host, id| host.tree().get(id).expect("there").limits().cpu_ns;
    let lost = |host: &Host| [a, b, c].map(|id| ALL - limit(host, id));

    let cell = spinner_under(&mut host, a, child(4, LIMIT, 0, u32::MAX));
    let first = spin_for(&mut host, cell, SPIN);
    host.reparent(cell, b, Actor::Host).expect("moved");
    let second = spin_for(&mut host, cell, SPIN);
    let mut snapshot = host.suspend(cell).expect("suspended");
    host.record_suspended(&mut snapshot, cell);
    let crc = crate::arch::mem::crc32c;
    let bytes = snapshot.export(&DirectMap, crc);
    host.drop_snapshot(&snapshot);
    drop(snapshot);
    assert_eq!(lost(&host), [first, second, 0], "paid once each");

    let mut third = 0;
    for _ in 0..2 {
        let file = Snapshot::from_bytes(bytes.clone(), arch::user::MACHINE, crc).expect("valid");
        let copy = host
            .resume(file, Resume::Eager, false, false)
            .unwrap_or_else(|_| panic!("not loaded"));
        host.reparent(copy, c, Actor::Host).expect("moved");
        let left = LIMIT - first - second;
        assert_eq!((host.cpu_ns(copy), limit(&host, copy)), (Some(0), left));
        third += spin_for(&mut host, copy, SPIN);
        assert!(host.kill(copy));
        assert_eq!(lost(&host), [first, second, third]);
    }
    for id in [a, b, c] {
        assert!(host.kill(id));
    }
    assert!(host.tree().is_empty());
}

/// Spec `isolation`, "Exclusive CPU sets per domain" (design D17),
/// hostile: a domain given the upper half of the CPUs (2 and 3 of 4) runs
/// only there, and no cell of another domain runs there, over a busy run
/// with stealing and balancing: the domain's three cells, one spreading
/// three threads, on its two CPUs; two spinning roots per CPU, one of
/// weight 300 (cells share by weight too), and a root spreading a thread
/// per CPU, on the others, which serve them all. Checked by the CPUs each
/// cell ran on. Sets holding the boot CPU or CPUs the machine lacks, or
/// leaving no CPU shared beside it, a set overlapping another root's and a
/// set for a child are refused (on fewer than three CPUs, every set).
fn exclusive_sets_hold() {
    let cpus = crate::smp::count();
    let all = (1u64 << cpus) - 1;
    let mut host = Host::new();
    let with = |set: u64, cells: u32| Spec {
        cpus: set,
        limits: Limits {
            cells,
            ..Limits::UNLIMITED
        },
        ..Spec::default()
    };
    let probe = spawn(&mut host, "idle", &[]);
    for bad in [1, 0b11, 1 << cpus, all, all & !1]
        .into_iter()
        .filter(|&b| b != 0)
    {
        let refused = host.place(probe, HOST, with(bad, 0), 0);
        assert_eq!(refused, Err(TreeError::Invalid), "set {bad:#b}");
    }
    if cpus < 3 {
        assert!(host.kill(probe));
        assert!(host.tree().is_empty());
        return;
    }
    let set = all & !(all >> (cpus / 2)); // CPUs 2 and 3 of 4
    let shared = all & !set;
    // The domain with the set: a spinning root, a spinning child and a
    // child spreading three threads.
    let root = spawn(&mut host, "spin", &[]);
    parent(&mut host, root, 2);
    host.place(root, HOST, with(set, 2), 0).expect("its set");
    let threads = spawn(&mut host, "threads", &[b"spin", b"3"]);
    let child_spec = child(1, 1 << 56, 0, u32::MAX);
    host.adopt(threads, root, child_spec.clone(), Actor::Host)
        .expect("placed");
    let inside = [root, spinner_under(&mut host, root, child_spec), threads];
    let low = set & set.wrapping_neg();
    let overlap = host.place(probe, HOST, with(low, 0), 0);
    assert_eq!(overlap, Err(TreeError::Invalid), "another root's CPU");
    let to_child = host.adopt(probe, root, with(low, 0), Actor::Host);
    assert_eq!(to_child, Err(TreeError::Invalid), "a child's set");
    assert!(host.kill(probe));
    // Every other domain, hostile: more cells than the shared CPUs, one
    // heavier, one spreading over every CPU.
    let mut outside: Vec<u32> = (0..2 * cpus)
        .map(|_| spawn(&mut host, "spin", &[]))
        .collect();
    let heavy = Spec {
        weight: 300,
        ..Spec::default()
    };
    host.place(outside[0], HOST, heavy, 0).expect("weight");
    let spread = alloc::format!("{cpus}");
    outside.push(spawn(&mut host, "threads", &[b"spin", spread.as_bytes()]));
    host.run_until(now_ns() + 1_000_000_000, |_| false);
    for &id in inside.iter().rev().chain(&outside) {
        assert!(host.kill(id), "cell {id} still ran");
    }
    let ran = |ids: &[u32]| -> Vec<u64> {
        let on = |id: u32| u64::from(host.finished(id).expect("ended").cpus);
        ids.iter().map(|&id| on(id)).collect()
    };
    let (mine, theirs) = (ran(&inside), ran(&outside));
    for (id, on) in inside.iter().zip(&mine) {
        assert!(
            *on != 0 && on & !set == 0,
            "cell {id} of the domain with CPUs {set:#b} ran on {on:#b}"
        );
    }
    for (id, on) in outside.iter().zip(&theirs) {
        assert!(
            *on != 0 && on & set == 0,
            "cell {id} of another domain ran on {on:#b}, inside the set {set:#b}"
        );
    }
    let used = |r: &[u64]| r.iter().fold(0, |m, on| m | on);
    assert_eq!(used(&mine), set, "the domain ran on each of its CPUs");
    assert_eq!(used(&theirs), shared, "the shared CPUs served the others");
    assert!(host.tree().is_empty());
}

/// Cells that come to a domain with an exclusive CPU set, leave it, are
/// suspended there and come back, and roots beside it: each is told to the
/// scheduler alone, with what the whole tree gives (test builds compare),
/// and the domain keeps to its CPU. Needs a third CPU.
fn a_set_follows_the_cells_of_its_domain() {
    let cpus = crate::smp::count();
    if cpus < 3 {
        return;
    }
    let mut host = Host::new();
    host.wait_unwatched();
    let set = 1 << (cpus - 1);
    let root = spawn(&mut host, "spin", &[]);
    parent(&mut host, root, 8);
    let spec = Spec {
        limits: host.tree().get(root).expect("live").limits(),
        cpus: set,
        ..Spec::default()
    };
    host.place(root, HOST, spec, 0).expect("its set");
    let first = spinner_under(&mut host, root, child(8, 1 << 50, 2, u32::MAX));
    let learnt = host.learnt_whole();
    let below = spinner_under(&mut host, first, child(1, 1 << 40, 0, u32::MAX));
    let beside = spawn(&mut host, "spin", &[]);
    let snapshot = host.suspend(below).expect("suspended");
    let back = host
        .resume(snapshot, Resume::Eager, false, false)
        .expect("resumed");
    host.run_until(now_ns() + 300_000_000, |_| false);
    for id in [back, first, beside, root] {
        assert!(host.kill(id), "cell {id} still ran");
    }
    assert_eq!(host.learnt_whole(), learnt, "the whole tree learnt");
    for (id, inside) in [(back, true), (first, true), (root, true), (beside, false)] {
        let on = u64::from(host.finished(id).expect("ended").cpus);
        assert!(on != 0 && (on & !set == 0) == inside, "{id} ran on {on:#b}");
    }
}

/// A root with an exclusive CPU set ends: its copy, in its domain, goes on
/// on the shared CPUs, and another root may have the set. Needs a third CPU.
fn a_set_goes_with_its_root() {
    let cpus = crate::smp::count();
    if cpus < 3 {
        return;
    }
    let mut host = Host::new();
    host.wait_unwatched();
    let with = |cpus| Spec {
        cpus,
        ..Spec::default()
    };
    let set = 1 << (cpus - 1);
    let root = spawn(&mut host, "spin", &[]);
    host.place(root, HOST, with(set), 0).expect("its set");
    host.run_until(now_ns() + 100_000_000, |_| false);
    // It waits for the CPU of the set, and has not run there.
    let copy = host.fork(root, 1).expect("copied")[0];
    assert_eq!(host.tree().domain(copy), host.tree().domain(root));
    assert!(host.kill(root));
    let next = spawn(&mut host, "spin", &[]);
    host.place(next, HOST, with(set), 0).expect("the set again");
    host.run_until(now_ns() + 200_000_000, |_| false);
    assert!(host.kill(copy) && host.kill(next));
    let on = |id| u64::from(host.finished(id).expect("ended").cpus);
    assert!(on(copy) != 0 && on(copy) & set == 0, "{:#b}", on(copy));
    assert_eq!(on(next), set);
}

/// Spec `isolation`, "Exclusive CPU sets per domain" (design D17): a cell
/// keeps both CPUs of its set busy with four threads, while a fifth
/// sleeps a millisecond at a time. The CPUs outside the set, idle, may not
/// run it, so its deadlines, which often pass before a CPU of the set
/// looks, do not make them look for work over and over. At most five looks
/// for each millisecond, that is for each deadline: each of the two CPUs
/// once when woken for it and once when its timer fires, and one to spare.
fn idle_cpus_outside_a_set_wait() {
    use crate::prof::{self, Count};
    if crate::smp::count() < 4 {
        return;
    }
    let mut host = Host::new();
    host.wait_unwatched();
    let gang = spawn(&mut host, "threads", &[b"gang", b"0"]);
    let spec = Spec {
        cpus: 0b1100,
        ..Spec::default()
    };
    host.place(gang, HOST, spec, 0).expect("its set");
    let (looks, t0) = (prof::get(Count::IdleLooks), now_ns());
    host.run_until(t0 + 1_000_000_000, |_| false);
    let (looks, elapsed) = (prof::get(Count::IdleLooks) - looks, now_ns() - t0);
    let most = elapsed / 1_000_000 * 5;
    assert!(looks <= most, "{looks} looks for work (at most {most})");
    assert!(host.kill(gang));
}

/// The median lateness, in nanoseconds, of a thread that sleeps a
/// millisecond at a time while another of its cell spins: the better of
/// two runs, with CPUs 2 and 3 as the cell's exclusive `set` or none, and
/// with a cell `outside` it that sleeps as often or none.
fn lateness(set: bool, outside: bool) -> u64 {
    let run = |_| {
        let mut host = Host::new();
        host.wait_unwatched();
        let other = outside.then(|| spawn(&mut host, "threads", &[b"nap"]));
        let id = spawn(&mut host, "threads", &[b"late"]);
        if set {
            let spec = Spec {
                cpus: 0b1100,
                ..Spec::default()
            };
            host.place(id, HOST, spec, 0).expect("its set");
        }
        host.run(|h| h.finished(id).is_some());
        let (ending, output) = ended(&host, id);
        assert_eq!(ending, Ending::Exit(0), "{output}");
        assert!(other.is_none_or(|other| host.kill(other)));
        let late = output.trim().strip_prefix("late_ns=");
        late.and_then(|n| n.parse().ok()).expect("its lateness")
    };
    (0..2).map(run).min().expect("two runs")
}

/// Spec `isolation`, "Exclusive CPU sets per domain" (design D17): a cell
/// keeps one CPU of its set busy, and another of its threads sleeps a
/// millisecond at a time. The set's other CPU idles, as do two outside it,
/// which may not run the thread: it wakes on time all the same, not at the
/// end of the busy CPU's slice. On time is under half a slice later than
/// without a set, which leaves out how busy the machine's host is. Then
/// again with a cell outside that sleeps as often, so that the one timer
/// of the idle CPUs is mostly held outside the set.
fn deadlines_in_a_set_are_met() {
    if crate::smp::count() < 4 {
        return;
    }
    for outside in [false, true] {
        let (free, late) = (lateness(false, outside), lateness(true, outside));
        assert!(
            late < free + SLICE_NS / 2,
            "woken {late} ns late, {free} without a set (a cell outside: {outside})"
        );
    }
}

/// A cell below another ends in a domain with an exclusive CPU set: test
/// builds compare the shares of those left with what the whole tree gives.
/// Needs a second CPU.
fn an_end_in_a_set_leaves_the_shares_of_the_rest() {
    if crate::smp::count() < 2 {
        return;
    }
    let mut host = Host::new();
    let root = spawn(&mut host, "spin", &[]);
    parent(&mut host, root, 4);
    let spec = Spec {
        limits: host.tree().get(root).expect("live").limits(),
        cpus: 0b10,
        ..Spec::default()
    };
    host.place(root, HOST, spec, 0).expect("a set");
    let mid = spinner_under(&mut host, root, child(4, 1 << 50, 2, u32::MAX));
    let cells = [0; 2].map(|_| spinner_under(&mut host, mid, child(1, 1 << 40, 0, u32::MAX)));
    assert!(host.kill(cells[1]));
    assert!(host.kill(cells[0]) && host.kill(mid) && host.kill(root));
}

/// Spec `isolation`, "Exclusive CPU sets per domain" (design D17), through
/// `reparent` to root with a CPU set (control protocol version 5, `rhizo
/// reparent --cpus`): a spinning cell under a parent, with a spinning
/// child of its own, made a root with the upper half of the CPUs, runs
/// only there from then on, and so does its child. A set with a move
/// under a cell, a set from a cell and a set holding the boot CPU are
/// refused, the cell staying where it was (on fewer than three CPUs,
/// every set).
fn reparented_root_takes_its_set() {
    let cpus = crate::smp::count();
    let all = (1u64 << cpus) - 1;
    let mut host = Host::new();
    let root = spawn(&mut host, "idle", &[]);
    parent(&mut host, root, 2);
    let moved = spinner_under(&mut host, root, child(8, 1 << 56, 1, u32::MAX));
    let below = spinner_under(&mut host, moved, child(1, 1 << 55, 0, u32::MAX));
    let set = match cpus {
        0..3 => 0b10,
        _ => all & !(all >> (cpus / 2)), // CPUs 2 and 3 of 4
    };
    let refused = [
        host.reparent_on(moved, root, set, Actor::Host),
        host.reparent_on(moved, HOST, set, Actor::Cell(root)),
        host.reparent_on(moved, HOST, set | 1, Actor::Host),
    ];
    assert_eq!(refused, [Err(TreeError::Invalid); 3]);
    let parent_of = |h: &Host, id: u32| h.tree().get(id).map(|n| n.parent());
    assert_eq!(parent_of(&host, moved), Some(root), "it stayed");
    if cpus < 3 {
        let alone = host.reparent_on(moved, HOST, set, Actor::Host);
        assert_eq!(alone, Err(TreeError::Invalid), "no CPU left shared");
        for id in [below, moved, root] {
            assert!(host.kill(id));
        }
        assert!(host.tree().is_empty());
        return;
    }
    host.reparent_on(moved, HOST, set, Actor::Host)
        .expect("a root with its set");
    assert_eq!(parent_of(&host, moved), Some(HOST));
    assert_eq!(host.tree().get(moved).map(|n| n.cpus()), Some(set));
    host.run_until(now_ns() + 500_000_000, |_| false);
    for id in [below, moved, root] {
        assert!(host.kill(id), "cell {id} still ran");
    }
    for id in [moved, below] {
        let on = u64::from(host.finished(id).expect("ended").cpus);
        assert!(
            on != 0 && on & !set == 0,
            "cell {id}, made a root with CPUs {set:#b}, ran on {on:#b}"
        );
    }
    assert!(host.tree().is_empty());
}

/// Spec `cell-hierarchy`, "Limits changed while suspended": a suspended
/// cell given an exclusive CPU set runs only there once resumed. Needs a
/// third CPU.
fn a_set_given_while_suspended_holds() {
    let cpus = crate::smp::count();
    if cpus < 3 {
        return;
    }
    let mut host = Host::new();
    let root = spawn(&mut host, "idle", &[]);
    parent(&mut host, root, 1);
    let cell = spinner_under(&mut host, root, child(4, 1 << 55, 0, u32::MAX));
    let snapshot = host.suspend(cell).expect("suspended");
    let set = 1 << (cpus - 1);
    host.reparent_on(cell, HOST, set, Actor::Host)
        .expect("a root with its set");
    let back = host
        .resume(snapshot, Resume::Eager, false, false)
        .expect("resumed");
    host.run_until(now_ns() + 200_000_000, |_| false);
    assert!(host.kill(back));
    let on = u64::from(host.finished(back).expect("ended").cpus);
    assert_eq!(on, set, "the CPUs it ran on");
    assert!(host.kill(root));
}

/// A run ends only once no cell can ever run again: a cell alone in the
/// host, on a CPU of its own, sleeps, and whichever CPU finds it due, the
/// run waits until it ends. The boot CPU stepping alone, which may not run
/// it, does not wait for it.
fn a_run_waits_for_every_set() {
    let cpus = crate::smp::count();
    let mut host = Host::new();
    host.wait_unwatched();
    for round in 0..100 {
        let cell = spawn(&mut host, "sleeper", &[b"1"]);
        if cpus >= 3 {
            host.reparent_on(cell, HOST, 1 << (cpus - 1), Actor::Host)
                .expect("its set");
            for _ in 0..round % 4 {
                assert!(host.step(), "still live");
            }
        }
        host.run(|_| false);
        assert_eq!(ended(&host, cell).0, Ending::Exit(0));
    }
}

/// Spec `cell-hierarchy`, "Promotion stays within CPU caps and sets" and
/// "Under a capped ancestor": a cell's request to promote out of a cap is
/// refused and audited; at its parent's end the cell goes under the capped
/// one, in its domain, where the two get no more than the cap; when that
/// one ends, those it leaves share the cap.
fn cells_kept_stay_within_the_cap() {
    let mut host = Host::new();
    host.wait_unwatched();
    let root = spawn(&mut host, "spin", &[]);
    parent(&mut host, root, 4);
    let mut limits = host.tree().get(root).expect("live").limits();
    limits.cells = 4;
    let capped = Spec {
        limits,
        cpu_max: 500,
        ..Spec::default()
    };
    host.place(root, HOST, capped, 0).expect("a cap");
    let kept = |cells| Spec {
        on_parent_end: OnParentEnd::Promote,
        ..child(4, 1 << 50, cells, 500)
    };
    let middle = spinner_under(&mut host, root, child(12, 1 << 52, 1, 500));
    let low = spinner_under(&mut host, middle, kept(0));
    crate::audit::forget();
    assert_eq!(
        host.reparent(low, HOST, Actor::Cell(middle)),
        Err(TreeError::Denied)
    );
    let refused = core::iter::from_fn(crate::audit::take)
        .find(|r| r.kind == Kind::Tree && r.cell == low)
        .expect("audited");
    let detail = core::str::from_utf8(&refused.detail).expect("text");
    assert!(detail.contains("CPU cap"), "{detail}");
    let domain = host.tree().domain(root);
    assert!(host.kill(middle));
    let n = host.tree().get(low).expect("kept");
    assert_eq!((n.parent(), host.tree().domain(low)), (root, domain));

    // As in `cpu_cap_holds`: the cap, and what a slice overruns it.
    let (t0, before) = (now_ns(), cpu_of(&mut host, &[root, low]));
    host.run_until(t0 + 2_000_000_000, |_| false);
    let (time, used) = (now_ns() - t0, cpu_of(&mut host, &[root, low]) - before);
    let running = (crate::smp::count() as u64).min(2);
    let slice = host.longest_slice_ns().expect("shared by weight");
    let most = budgets(t0, time, 500) + running * slice;
    assert!(used <= most, "{used} ns of CPU in {time} (at most {most})");

    let other = spinner_under(&mut host, root, kept(0));
    assert!(host.kill(root));
    for id in [low, other] {
        let n = host.tree().get(id).expect("kept");
        assert_eq!((n.is_root(), host.tree().standing(n).cpu_max), (true, 250));
        assert!(host.kill(id));
    }
    assert!(host.tree().is_empty());
}

/// Spec `cell-hierarchy`, "Promoted copies weigh no more" and "The weight
/// comes back": a cell and the three it promoted get half of a CPU beside
/// another domain, and once they ended it weighs what it did.
fn promoted_copies_weigh_no_more() {
    let mut host = Host::new();
    let (root, other) = (spawn(&mut host, "spin", &[]), spawn(&mut host, "spin", &[]));
    parent(&mut host, root, 4);
    parent(&mut host, other, 0);
    let mut all = alloc::vec![root];
    for _ in 0..3 {
        let id = spinner_under(&mut host, root, child(1, 1 << 50, 0, u32::MAX));
        host.reparent(id, HOST, Actor::Cell(root))
            .expect("promoted");
        all.push(id);
    }
    let weights: u16 = all
        .iter()
        .map(|&c| host.tree().get(c).expect("live").weight())
        .sum();
    assert_eq!(weights, 100);
    if crate::smp::count() == 1 {
        let cpu = |host: &mut Host| (cpu_of(host, &all), cpu_of(host, &[other]));
        host.run_until(now_ns() + 200_000_000, |_| false);
        let before = cpu(&mut host);
        host.run_until(now_ns() + 3_000_000_000, |_| false);
        let after = cpu(&mut host);
        let (ours, theirs) = (after.0 - before.0, after.1 - before.1);
        assert!(
            ours * 100 <= (ours + theirs) * 55 && ours * 100 >= (ours + theirs) * 45,
            "{ours} of {}",
            ours + theirs
        );
    }
    for &id in &all[1..] {
        assert!(host.kill(id));
    }
    assert_eq!(host.tree().get(root).expect("live").weight(), 100);
    host.even_sooner(u64::MAX);
    assert!(!host.shares_by_weight(), "back to round robin");
    // A successor has all of its weight, as nobody else used it.
    let heir = Spec {
        on_parent_end: OnParentEnd::Promote,
        ..child(1, 1 << 50, 0, u32::MAX)
    };
    let heir = spinner_under(&mut host, root, heir);
    assert!(host.kill(root));
    assert_eq!(host.tree().get(heir).expect("kept").weight(), 100);
    host.even_sooner(u64::MAX);
    assert!(!host.shares_by_weight(), "round robin again");
    assert!(host.kill(heir) && host.kill(other));

    // Nothing is left to give of a weight of 1: refused and audited.
    let least = spawn(&mut host, "spin", &[]);
    parent(&mut host, least, 1);
    let spec = Spec {
        limits: host.tree().get(least).expect("live").limits(),
        weight: 1,
        ..Spec::default()
    };
    host.place(least, HOST, spec, 0).expect("the least weight");
    let id = spinner_under(&mut host, least, child(1, 1 << 50, 0, u32::MAX));
    crate::audit::forget();
    assert_eq!(
        host.reparent(id, HOST, Actor::Cell(least)),
        Err(TreeError::Budget)
    );
    let refused = core::iter::from_fn(crate::audit::take)
        .find(|r| r.kind == Kind::Tree && r.cell == id)
        .expect("audited");
    assert_eq!(
        refused.detail,
        b"promotion refused: no part left of a CPU weight"
    );
    assert!(host.kill(least));
}

/// The other ways to become a root (design D8 of `bound-promotion`): a
/// suspended child and a template whose capped parent ends each get their
/// part of its cap, and keep it once resumed and copied. What only the
/// operator does makes no new bound: a copy of the capped root is another
/// root with its cap, a copy of its child stays under it, and a file saved
/// before the parent ended is loaded with the cap it had.
fn stopped_cells_keep_their_part_of_a_cap() {
    let mut host = Host::new();
    let root = spawn(&mut host, "idle", &[]);
    parent(&mut host, root, 4);
    let capped = Spec {
        limits: host.tree().get(root).expect("live").limits(),
        cpu_max: 500,
        ..Spec::default()
    };
    host.place(root, HOST, capped, 0).expect("a cap");
    let kept = || Spec {
        on_parent_end: OnParentEnd::Promote,
        ..child(4, 1 << 50, 0, 500)
    };
    let place = |host: &Host, id| {
        let n = host.tree().get(id).expect("in the tree");
        (n.parent(), host.tree().standing(n).cpu_max)
    };
    let stopped = spinner_under(&mut host, root, kept());
    let twin = host.fork(stopped, 1).expect("the operator's copy")[0];
    assert_eq!(place(&host, twin), (root, 500), "within the same cap");
    assert!(host.kill(twin));
    let template = spinner_under(&mut host, root, kept());
    assert!(host.freeze(template));
    let snapshot = host.suspend(stopped).expect("suspended");
    let bytes = snapshot.export(&DirectMap, crate::arch::mem::crc32c);

    assert!(host.kill(root));
    for id in [stopped, template] {
        assert_eq!(place(&host, id), (HOST, 250));
    }
    let resumed = host
        .resume(snapshot, Resume::Eager, false, false)
        .unwrap_or_else(|_| panic!("not resumed"));
    let copy = host
        .spawn_from_template(template, false, false)
        .expect("a copy");
    for id in [resumed, copy] {
        assert_eq!(place(&host, id), (HOST, 250));
    }
    let file = Snapshot::from_bytes(bytes, arch::user::MACHINE, crate::arch::mem::crc32c)
        .expect("a snapshot");
    let loaded = host
        .resume(file, Resume::Eager, false, false)
        .unwrap_or_else(|_| panic!("not loaded"));
    assert_eq!(place(&host, loaded), (HOST, 500), "the operator's");
    for id in [resumed, copy, loaded] {
        assert!(host.kill(id));
    }
    assert!(host.drop_template(template));
    assert!(host.tree().is_empty());
}

/// Every frame cells may take, taken, until [`Full::free`].
pub(super) struct Full(u64);

/// Frames left free where the kernel's reserve is used up too: 256 KiB,
/// less than the shares of [`CROWD`] cells take.
const FEW: usize = 64;

impl Full {
    /// With `reserve`, the kernel keeps its reserve; without, all but
    /// [`FEW`] frames are taken, as other tables of the kernel would.
    pub(super) fn new(reserve: bool) -> Self {
        crate::heap::trim();
        // The frames are listed in themselves: the heap stays as it is.
        let mut taken = u64::MAX;
        while let Some(frame) = memory::alloc_for_cell(1) {
            DirectMap.write_u64(frame, taken);
            taken = frame;
        }
        while !reserve && let Some(frame) = memory::take_by_hand(FEW) {
            DirectMap.write_u64(frame, taken);
            taken = frame;
        }
        Self(taken)
    }

    pub(super) fn free(mut self) {
        while self.0 != u64::MAX {
            let next = DirectMap.read_u64(self.0);
            memory::give_by_hand(self.0);
            self.0 = next;
        }
    }
}

/// Spec `scheduling`, "A move and a promotion without memory" and "A parent
/// ends without memory".
fn shares_without_memory_are_refused() {
    // Each names itself: a silence in the log is then of that part.
    let part = |name: &str| {
        use core::fmt::Write;
        let _ = write!(
            rhizo_hal::ConsoleWriter(&mut crate::arch::console::BootConsole),
            "{name} "
        );
    };
    part("refused");
    moves_with_nothing_left_are_refused();
    part("capped");
    a_move_under_a_cap_takes_all_its_room_first();
    part("uncopied");
    a_move_the_scheduler_has_no_room_for_copies_nothing();
    part("asked");
    a_cell_moves_its_children_beside_a_full_machine();
    part("full");
    a_cell_with_nothing_left_is_refused();
    part("retry");
    requests_refused_for_memory_count_what_they_took();
    part("loud");
    loud_cells_leave_room_for_a_move();
    part("crowd");
    a_request_over_a_crowd_is_refused_whole();
    part("limit");
    a_limit_holds_after_a_move();
    part("end");
    a_parent_ends_beside_a_full_machine();
    part("race");
    children_that_end_during_a_move();
}

/// Plain roots in the tree beside a test's cells.
const CROWD: u32 = 2_000;

/// With no memory free and nothing left of its limit, a cell's move and
/// promotion of a child are refused, and change nothing. Made for the cell,
/// as its requests are: the cell itself may be parked for lack of memory,
/// and then asks nothing.
fn moves_with_nothing_left_are_refused() {
    let mut host = Host::new();
    let asker = spawn(&mut host, "spin", &[]);
    parent(&mut host, asker, 3);
    let to = spinner_under(&mut host, asker, child(4, 1 << 60, 1, u32::MAX));
    let moved = spinner_under(&mut host, asker, child(1, 1 << 50, 0, u32::MAX));
    let own = host.tree().own(asker).expect("live").memory;
    let given = Quota {
        memory: 20 * MIB - own,
        cpu_ns: u64::MAX - 1,
        ..Quota::DEFAULT
    };
    assert!(host.set_limits(asker, given, 3), "nothing left of its own");
    host.crowd(CROWD);
    let before = host.tree().clone();
    let full = Full::new(false);
    let refused = [to, HOST].map(|to| host.reparent(moved, to, Actor::Cell(asker)));
    full.free();
    assert_eq!(refused, [Err(TreeError::NoMemory); 2]);
    assert_eq!(*host.tree(), before, "a refused move changes nothing");
    host.kill_tree(asker, Actor::Host).expect("ended");
    host.crowd(0);
}

/// With no memory free, the host's move of several cells under a parent with
/// a CPU cap, which each of them gets then, is refused, and changes nothing:
/// it takes the room for everything it changes before it changes anything.
fn a_move_under_a_cap_takes_all_its_room_first() {
    let mut host = Host::new();
    let top = spawn(&mut host, "idle", &[]);
    let quota = Quota {
        memory: 84 * MIB,
        cpu_ns: u64::MAX - 1,
        ..Quota::DEFAULT
    };
    assert!(host.set_limits(top, quota, 80), "a budget");
    let capped = spinner_under(&mut host, top, child(42, 1 << 60, 40, 500));
    let moved = spinner_under(&mut host, top, child(36, 1 << 50, 32, u32::MAX));
    for _ in 0..32 {
        let id = spawn(&mut host, "idle", &[]);
        let spec = child(1, 1 << 40, 0, u32::MAX);
        host.adopt(id, moved, spec, Actor::Host).expect("placed");
    }
    let before = host.tree().clone();
    let full = Full::new(false);
    let refused = host.reparent(moved, capped, Actor::Host);
    full.free();
    assert_eq!(refused, Err(TreeError::NoMemory));
    assert_eq!(*host.tree(), before, "a refused move changes nothing");
    assert_eq!(host.reparent(moved, capped, Actor::Host), Ok(()));
    let cap = |id| {
        host.tree()
            .standing(host.tree().get(id).expect("there"))
            .cpu_max
    };
    assert!(host.tree().children(moved).all(|id| cap(id) == 500));
    host.kill_tree(top, Actor::Host).expect("ended");
}

/// A cell with nothing left of its limit, and no memory free but what is set
/// aside for its child's copies, promotes that child: the scheduler has no
/// room for the move, which is refused before the child copies anything.
fn a_move_the_scheduler_has_no_room_for_copies_nothing() {
    let copied = || crate::cell::COPIED.load(core::sync::atomic::Ordering::Relaxed);
    let mut host = Host::new();
    let asker = spawn(&mut host, "idle", &[]);
    parent(&mut host, asker, 3);
    let source = spawn(&mut host, "scoped", &[b"write", b"2"]);
    let spec = child(8, 1 << 50, 0, u32::MAX);
    host.adopt(source, asker, spec, Actor::Host)
        .expect("placed");
    host.run(|h| h.output(source) == Some(b"ready\n") && h.asleep(source));
    let moved = host.fork(source, 1).expect("fork")[0];
    let own = host.tree().own(asker).expect("live").memory;
    let given = Quota {
        memory: 20 * MIB - own,
        cpu_ns: u64::MAX - 1,
        ..Quota::DEFAULT
    };
    assert!(host.set_limits(asker, given, 3), "nothing left of its own");
    host.crowd(CROWD);
    let (tree, was) = (host.tree().clone(), copied());
    crate::cell::drop_images();
    let full = Full::new(true);
    let refused = host.reparent(moved, HOST, Actor::Cell(asker));
    full.free();
    assert_eq!(refused, Err(TreeError::NoMemory));
    assert_eq!(copied(), was, "refused before any copy");
    assert_eq!(*host.tree(), tree, "a refused move changes nothing");
    assert_eq!(host.reparent(moved, HOST, Actor::Cell(asker)), Ok(()));
    assert!(copied() > was, "its copies, with memory");
    assert!(host.kill(moved));
    host.kill_tree(asker, Actor::Host).expect("ended");
    host.crowd(0);
}

/// A cell that has memory of its limit left, which is set aside for it,
/// asks to move and to promote its child with no other memory free.
fn a_cell_moves_its_children_beside_a_full_machine() {
    let mut host = Host::new();
    // The boot CPU may idle while others run the cells, with nothing to wake
    // it: it would never see what this waits for.
    host.look_every(Some(1_000_000));
    let (asker, template) = asker(&mut host, b"spawn", 48);
    host.run(|h| said(h, asker, "\nnarrow "));
    host.crowd(CROWD);
    let full = Full::new(true);
    host.run(|h| said(h, asker, "\ngone "));
    full.free();
    assert!(said(&mut host, asker, "\nreparent 0\n"), "a move");
    assert!(said(&mut host, asker, "\npromote 0\n"), "a promotion");
    host.kill_tree(asker, Actor::Host).expect("ended");
    host.crowd(0);
    assert!(host.drop_template(template));
    // The child it promoted stays.
    let left: Vec<u32> = host.tree().iter().map(|n| n.id()).collect();
    assert_eq!(left.len(), 1);
    assert!(left.into_iter().all(|id| host.kill(id)));
}

/// The same asked by a cell that used up its own limit, with no memory free:
/// both refused, and done once there is memory. It sleeps while the host
/// takes the memory, so it asks nothing before.
fn a_cell_with_nothing_left_is_refused() {
    let mut host = Host::new();
    host.look_every(Some(1_000_000));
    let (asker, template) = asker(&mut host, b"full", 16);
    host.run(|h| said(h, asker, "\nfull\n") && h.asleep(asker));
    host.crowd(CROWD);
    let before = host.tree().clone();
    // What the kernel could still drop for a request goes first.
    crate::cell::drop_images();
    let full = Full::new(true);
    assert!(
        !crate::cell::cells_may_take(FRAME_SIZE),
        "only the reserve is left"
    );
    let (ids, counted) = (crate::cell::next_id(), asked(&host));
    while crate::audit::take().is_some() {}
    assert!(host.wake(asker));
    let refused = "\nfull\nreparent 12\npromote 12\nasked\n";
    host.run(|h| said(h, asker, "\nasked\n") && h.asleep(asker));
    let after = host.tree().clone();
    full.free();
    assert!(said(&mut host, asker, refused), "a move and a promotion");
    let took = u64::from(crate::cell::next_id() - ids);
    assert_eq!(asked(&host) - counted, took, "what the refused ones took");
    assert_eq!(after, before, "a refused move changes nothing");
    let told: Vec<_> = core::iter::from_fn(crate::audit::take)
        .filter(|r| r.kind == crate::audit::Kind::Tree && r.cell == asker)
        .map(|r| r.detail)
        .collect();
    assert_eq!(
        told,
        [&b"reparent refused: ENOMEM"[..], b"promote refused: ENOMEM"]
    );
    assert!(host.wake(asker));
    let done = "\nasked\nreparent 0\npromote 0\nasked\n";
    host.run(|h| said(h, asker, "\nasked\nreparent") && h.asleep(asker));
    assert!(said(&mut host, asker, done), "both, with memory");
    host.kill_tree(asker, Actor::Host).expect("ended");
    host.crowd(0);
    assert!(host.drop_template(template));
    let left: Vec<u32> = host.tree().iter().map(|n| n.id()).collect();
    assert_eq!(left.len(), 1, "the promoted child");
    assert!(left.into_iter().all(|id| host.kill(id)));
}

/// How many identifiers cells asked for.
fn asked(host: &Host) -> u64 {
    host.tree().asked_most().map_or(0, |a| a.all)
}

/// Hostile, spec `cells`, "A domain leaves identifiers to the others": a cell
/// refused for memory again and again is counted the identifiers those
/// requests took and no more: it does not use up what its domain may ask for
/// without using up identifiers.
fn requests_refused_for_memory_count_what_they_took() {
    let mut host = Host::new();
    host.look_every(Some(1_000_000));
    let (asker, template) = asker(&mut host, b"retry", 16);
    let stranger = spawn(&mut host, "idle", &[]);
    host.run(|h| said(h, asker, "full\n") && h.asleep(asker));
    let (ids, before) = (crate::cell::next_id(), asked(&host));
    let mut out = Vec::from(host.output(asker).expect("live"));
    for _ in 0..8 {
        out.extend_from_slice(b"spawn 122\n");
        assert!(host.wake(asker));
        host.run(|h| h.output(asker).is_none_or(|o| o.len() >= out.len()) && h.asleep(asker));
    }
    assert_eq!(
        host.output(asker),
        Some(&out[..]),
        "no memory left for a child"
    );
    let took = u64::from(crate::cell::next_id() - ids);
    assert_eq!(asked(&host) - before, took);
    // One refused for its rights takes none.
    for _ in 0..8 {
        let denied = host.reparent(stranger, HOST, Actor::Cell(asker));
        assert_eq!(denied, Err(TreeError::Denied));
    }
    assert_eq!(asked(&host) - before, took);
    host.kill_tree(asker, Actor::Host).expect("ended");
    assert!(host.drop_template(template) && host.kill(stranger));
}

/// An `asker` in `role` with `mib` MiB, room for children and a template to
/// copy, which is returned too.
fn asker(host: &mut Host, role: &[u8], mib: u64) -> (u32, u32) {
    use rhizo_control::cell::kernel;
    let mut files = rhizo_fs::Fs::new();
    files
        .put_file(b"/hello", crate::cell::test_image("hello"))
        .expect("a program in its files");
    let asker = host
        .spawn_with_files(
            crate::cell::test_image("asker"),
            &[b"asker", role],
            files,
            true,
            false,
        )
        .expect("spawn asker");
    let budget = Quota {
        memory: mib * MIB,
        sockets: 64,
        ..Quota::DEFAULT
    };
    assert!(host.set_limits(asker, budget, 5), "a budget for children");
    host.grant_kernel(asker, kernel::ALL)
        .expect("kernel endpoint");
    let template = spawn(host, "spin", &[]);
    assert!(host.freeze(template));
    let control = rhizo_cap::Rights::CONTROL;
    host.grant(Actor::Host, asker, template, control, b"tpl")
        .expect("a control handle on the template");
    (asker, template)
}

/// Whether live `cell` has printed `what`.
fn said(host: &mut Host, cell: u32, what: &str) -> bool {
    let out = host.output(cell).unwrap_or_default();
    core::str::from_utf8(out).is_ok_and(|o| o.contains(what))
}

/// Hostile: on a full machine, cells that print until the kernel keeps no
/// more of it leave another owner's move and promotion their part of the
/// reserve.
fn loud_cells_leave_room_for_a_move() {
    let mut host = Host::new();
    host.look_every(Some(1_000_000));
    let owner = spawn(&mut host, "ballast", &[b"all", b"1", b"hold"]);
    parent(&mut host, owner, 3);
    let mut below = |mib, cpu_ns, cells| {
        let id = spawn(&mut host, "ballast", &[b"all", b"1", b"hold"]);
        let spec = child(mib, cpu_ns, cells, u32::MAX);
        host.adopt(id, owner, spec, Actor::Host).expect("placed");
        id
    };
    let (to, moved) = (below(8, 1 << 60, 1), below(4, 1 << 50, 0));
    // Memory for the loud cells to run in, given back below.
    let room = spawn(&mut host, "ballast", &[b"all", b"6", b"hold"]);
    host.run(|h| h.asleep(room));
    host.crowd(CROWD);
    let full = Full::new(true);
    assert!(host.kill(room));
    let loud: Vec<u32> = (0..12)
        .map(|_| {
            let mut files = rhizo_fs::Fs::new();
            files
                .put_file(b"/spill", &[b'x'; 64 << 10])
                .expect("its file");
            let argv: &[&[u8]] = &[b"spill", b"16", b"hold"];
            let image = crate::cell::test_image("spill");
            host.spawn_with_files(image, argv, files, true, false)
                .expect("spawn spill")
        })
        .collect();
    host.run(|h| loud.iter().all(|&id| h.asleep(id)));
    // What a cell prints counts twice until the kernel has said it took the
    // memory: the others may have ended refused meanwhile, with room left.
    // Now none prints, and what more is captured gets that.
    let piece = alloc::vec![b'x'; 64 << 10];
    let more = || Some(crate::cell::captured(&piece)).filter(|c| !c.is_empty());
    let printed: Vec<Vec<u8>> = core::iter::from_fn(more).collect();
    let rest = Full::new(true);
    assert!(!memory::spare(MIB, 2), "less than a growth is left of it");
    // What the last refused growths left of the loud cells' half.
    let mut half = Vec::new();
    while memory::spare(FRAME_SIZE, 2) {
        memory::spared(FRAME_SIZE);
        half.push(Vec::<u8>::with_capacity(FRAME_SIZE as usize));
    }
    let closed = rhizo_cap::Egress::None;
    host.set_policy(moved, closed.clone(), closed, Actor::Cell(owner))
        .expect("a parent cuts its child's network");
    for to in [to, HOST] {
        host.reparent(moved, to, Actor::Cell(owner))
            .expect("with memory of its limit left");
    }
    drop(printed);
    rest.free();
    full.free();
    assert!(loud.into_iter().all(|id| host.kill(id)));
    for cell in [owner, moved] {
        host.kill_tree(cell, Actor::Host).expect("ended");
    }
    host.crowd(0);
}

/// On a full machine a parent cuts the network of a child, but a request
/// over a crowd of cells, each with policies of its own, is refused whole.
/// From the leaves up, a cell at a time, the whole crowd is cut.
fn a_request_over_a_crowd_is_refused_whole() {
    use rhizo_cap::{Egress, Proto, Rule};
    let port = |p| {
        let rule = Rule::new(Proto::Tcp, [10, 0, 0, 0], 8, p, p).expect("a rule");
        Egress::rules(&[rule]).expect("a list")
    };
    let all = Rule::new(Proto::Tcp, [10, 0, 0, 0], 8, 1, 999).expect("a rule");
    let all = Egress::rules(&[all]).expect("a list");
    let mut host = Host::new();
    let top = spawn(&mut host, "idle", &[]);
    let quota = Quota {
        memory: 80 * MIB,
        ..Quota::DEFAULT
    };
    assert!(host.set_limits(top, quota, 80));
    host.set_policy(top, all.clone(), all, Actor::Host)
        .expect("its policy");
    let below: Vec<u32> = (1..=64)
        .map(|p| {
            let id = spawn(&mut host, "idle", &[]);
            let spec = Spec {
                egress: port(p),
                ..child(1, 1 << 50, 0, u32::MAX)
            };
            host.adopt(id, top, spec, Actor::Host).expect("placed");
            id
        })
        .collect();
    let full = Full::new(true);
    let before = host.tree().clone();
    let free = memory::free_bytes();
    let crowd = host.set_policy(top, Egress::None, Egress::None, Actor::Host);
    let (took, same) = (free - memory::free_bytes(), *host.tree() == before);
    // A cell at a time, the leaves first, it goes through.
    let leaves = below
        .iter()
        .map(|&id| host.set_policy(id, Egress::None, Egress::None, Actor::Cell(top)))
        .filter(|cut| cut.is_ok())
        .count();
    let cut = host.set_policy(top, Egress::None, Egress::None, Actor::Host);
    full.free();
    assert_eq!((crowd, same), (Err(TreeError::NoMemory), true));
    assert!(took <= MIB, "{took} bytes");
    assert_eq!((leaves, cut), (below.len(), Ok(())), "from the leaves up");
    assert!(
        below
            .iter()
            .all(|&id| *host.tree().get(id).expect("there").egress() == Egress::None)
    );
    host.kill_tree(top, Actor::Host).expect("ended");
}

/// Two parents end on another CPU while the host moves one of them: the
/// room taken for the move is not spent on the children they leave, and
/// each of these gets its own part of the CPUs.
fn children_that_end_during_a_move() {
    if crate::smp::count() == 1 {
        return;
    }
    let mut host = Host::new();
    host.look_every(Some(1_000_000));
    let top = spawn(&mut host, "spin", &[]);
    parent(&mut host, top, 4);
    let kept = Spec {
        on_parent_end: OnParentEnd::Promote,
        ..child(1, 1 << 50, 0, u32::MAX)
    };
    let pairs = [(); 2].map(|()| {
        let cell = super::handles::handles_in(&mut host, &[b"echo"]);
        let spec = child(8, 1 << 55, 1, u32::MAX);
        host.adopt(cell, top, spec, Actor::Host).expect("placed");
        (cell, spinner_under(&mut host, cell, kept.clone()))
    });
    let mut looks = 0;
    let end = now_ns() + 20_000_000_000;
    host.run(|h| {
        looks += 1;
        if looks == 2 {
            // The other CPUs run; both end at a line of input, and this one
            // looks away until they have.
            for (cell, _) in pairs {
                super::handles::go(h, cell);
            }
            let until = now_ns() + 300_000_000;
            while now_ns() < until {
                core::hint::spin_loop();
            }
            h.reparent(pairs[0].0, HOST, Actor::Host).expect("there");
        }
        let ran = pairs.map(|(_, kept)| h.charged_ns(kept).is_some_and(|ns| ns > 0));
        looks > 2 && ran == [true; 2] || now_ns() > end
    });
    for (cell, kept) in pairs {
        assert!(host.finished(cell).is_some(), "it ended");
        assert!(host.tree().get(kept).is_some_and(|n| n.is_root()));
        let charged = host.charged_ns(kept);
        assert!(charged.is_some_and(|ns| ns > 0), "in its own domain");
        assert!(host.kill(kept));
    }
    host.kill_tree(top, Actor::Host).expect("ended");
    assert!(host.tree().is_empty());
}

/// A cell that promoted its child beside a full machine still takes all the
/// memory its limit leaves it: the shares' tables took none of it for good.
fn a_limit_holds_after_a_move() {
    let mut host = Host::new();
    host.look_every(Some(1_000_000));
    let hog = spawn(&mut host, "hog", &[b"wait"]);
    parent(&mut host, hog, 1);
    let below = spinner_under(&mut host, hog, child(8, 1 << 60, 0, u32::MAX));
    // Another family: the weights stay in use.
    let family = spawn(&mut host, "spin", &[]);
    parent(&mut host, family, 1);
    spinner_under(&mut host, family, child(8, 1 << 60, 0, u32::MAX));
    host.crowd(CROWD);
    let full = Full::new(true);
    host.reparent(below, HOST, Actor::Cell(hog))
        .expect("promoted with its own memory");
    let left = host.tree().own(hog).expect("live").memory;
    assert_eq!(left, 12 * MIB);
    assert!(host.write_file(hog, b"/go", b""));
    let done = |h: &mut Host| h.output(hog) == Some(b"exhausted\n");
    let end = now_ns() + 20_000_000_000;
    host.run(|h| done(h) || now_ns() > end);
    assert!(done(&mut host), "it took what it could");
    let charged = host.charged_frames(hog).expect("live") * FRAME_SIZE;
    full.free();
    // `mmap` takes 1 MiB at a time, then `brk` 64 KiB.
    assert!(charged <= left && charged > left - (128 << 10), "{charged}");
    for cell in [hog, below, family] {
        host.kill_tree(cell, Actor::Host).expect("ended");
    }
    host.crowd(0);
}

/// The end of a parent, which nothing can refuse, while another family
/// keeps the weights in use.
fn a_parent_ends_beside_a_full_machine() {
    let mut host = Host::new();
    host.look_every(Some(1_000_000));
    let family = spawn(&mut host, "spin", &[]);
    parent(&mut host, family, 1);
    spinner_under(&mut host, family, child(8, 1 << 60, 0, u32::MAX));
    let root = spawn(&mut host, "spin", &[]);
    // CPU 1 is its own: the boot CPU, which finds the shares again, does so
    // for a cell on another one.
    let others = crate::smp::count() > 1;
    let spec = Spec {
        cpus: u64::from(others) << 1,
        ..Spec::default()
    };
    host.place(root, HOST, spec, 0).expect("its set");
    parent(&mut host, root, 1);
    // It holds nearly all its parent does: the end frees next to nothing.
    let kept = Spec {
        on_parent_end: OnParentEnd::Promote,
        ..child(19, 1 << 60, 0, u32::MAX)
    };
    let kept = spinner_under(&mut host, root, kept);
    assert!(host.shares_by_weight());
    host.run(|h| h.cpu_ns(kept).is_some_and(|ns| ns > 0));
    host.crowd(CROWD);
    let full = Full::new(false);
    assert!(host.kill(root));
    assert!(host.tree().get(kept).is_some_and(|n| n.is_root()));
    assert_eq!(host.charged_ns(kept), None, "still in its old domain");
    assert!(host.shares_late(), "left for later");
    full.free();
    let end = now_ns() + 10_000_000_000;
    host.run(|h| h.charged_ns(kept).is_some_and(|ns| ns > 0) || now_ns() > end);
    assert!(
        host.charged_ns(kept).is_some_and(|ns| ns > 0),
        "in its own domain once there is memory"
    );
    assert!(!host.shares_late(), "nothing to wake for any more");
    assert!(host.kill(kept));
    let cpus = host.finished(kept).expect("ended").cpus;
    assert!(!others || cpus & 0b10 != 0, "it ran on CPU 1: {cpus:b}");
    host.kill_tree(family, Actor::Host).expect("ended");
    host.crowd(0);
}
