//! Modules (spec `cell-modules`, change `add-cell-modules`).

use super::*;
use rhizo_cap::modules::{Approver, Budget, Caps, Entry, Policy};
use rhizo_cap::{Actor, Egress, Error as TreeError, Label, Limits, Spec};
use rhizo_cell::quota::Quota;

/// This area's tests, in execution order.
pub(super) const ALL: &[TestCase] = &[
    ktest_case!(modules_are_child_cells),
    ktest_case!(module_approvals),
    ktest_case!(root_adds_need_the_operator),
    ktest_case!(module_child_asks_its_agent),
    ktest_case!(delegated_grandchildren),
    ktest_case!(exec_module),
    ktest_case!(file_only_module),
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

/// An entry for `module` at version prefix `version`, capped at `mib` MiB
/// (`None`: no cap).
fn entry(module: &[u8], version: &[u8], mib: Option<u64>) -> Entry {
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
        host.load_module(echo, name, b"3.13", false, egress, least)
            .expect("a module");
    }
    assert_eq!(
        host.load_module(echo, b"python", b"3.13", false, Egress::None, min),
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
        host.load_module(echo, b"python", b"3.14", false, Egress::None, min),
        Err(TreeError::NotFound),
        "no template to load"
    );
    assert!(host.tree().is_empty());
}

/// The least limits of the test modules: 4 MiB and two sockets.
const MIN: Limits = Limits {
    memory: 4 * MIB,
    cpu_ns: 0,
    sockets: 2,
    cells: 0,
};

/// A module budget for two children of 4 MiB.
const TWO: Budget = Budget {
    children: 2,
    memory: 8 * MIB,
    cpu_ns: u64::MAX,
    sockets: 4,
};

/// A module budget for one child of 4 MiB.
const ONE: Budget = Budget {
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
    host.load_module(echo, b"python", b"3.13", false, Egress::None, MIN)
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
    host.load_module(echo, b"net", b"1", false, Egress::Full, MIN)
        .expect("a module");
    // Records of earlier tests out of the way: nothing empties the ring
    // in a test build.
    while crate::audit::take().is_some() {}
    host.run(|h| !h.host_approvals().is_empty());
    let asked = host.host_approvals();
    assert_eq!(asked.len(), 1);
    let (id, approval) = &asked[0];
    assert_eq!(
        (approval.cell, &approval.module[..], &approval.label[..]),
        (agent, &b"net"[..], &b"n"[..])
    );
    assert_eq!(approval.egress, rhizo_control::Egress::Full);
    assert!(host.answer_approval(*id, true), "the operator approves");
    host.run(|h| h.host_approvals().len() == 1);
    assert_eq!(host.output(agent), Some(&b"kernel 0\nnet 0 2\n"[..]));
    assert_eq!(host.tree().children(agent).count(), 1);
    let second = host.host_approvals()[0].0;
    let snapshot = host.suspend(agent).expect("suspended");
    assert!(host.host_approvals().is_empty(), "refused on the suspend");
    assert!(!host.answer_approval(second, true));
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
    host.load_module(req, b"req", b"1", false, Egress::None, room)
        .expect("a module");
    let docs = spawn(&mut host, "handles", &[b"echoes", b"parent"]);
    assert!(host.freeze(docs));
    host.load_module(docs, b"docs", b"1", false, Egress::None, MIN)
        .expect("a module");
    while crate::audit::take().is_some() {}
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
    host.load_module(coder, b"coder", b"1", false, Egress::None, room)
        .expect("a module");
    let echo = spawn(&mut host, "handles", &[b"echoes", b"parent"]);
    assert!(host.freeze(echo));
    for (name, egress) in [
        (&b"python"[..], Egress::None),
        (b"numpy", Egress::None),
        (b"net", Egress::Full),
    ] {
        host.load_module(echo, name, b"3.13", false, egress, MIN)
            .expect("a module");
    }
    while crate::audit::take().is_some() {}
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
         approver parent; entries: python 3, numpy, net"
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

/// Spec `cell-modules`, "Modules are connected child cells", with the
/// `exec` interface (task 1.4, design D1): `exec_wc`, a command linked
/// with `rhizo_mod.h`'s server, frozen after its warm-up, is loaded as
/// module `wc`. An agent running `rhizo-mod` adds it and sends three
/// requests: standard input; a file the request writes and one missing
/// (status 1, its error on standard error, the run count kept from the
/// first run); and a message that is no request. Everything comes back
/// when they end.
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
    assert!(host.freeze(wc));
    let room = Limits {
        memory: 8 * MIB,
        cpu_ns: 10_000_000_000,
        ..MIN
    };
    host.load_module(wc, b"wc", b"1.0", false, Egress::None, room)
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
}

/// One round of [`file_only_module`].
fn files_module() {
    use rhizo_control::cell::kernel;
    let mut host = Host::new();
    let echo = spawn(&mut host, "handles", &[b"echoes", b"parent"]);
    assert!(host.freeze(echo));
    host.load_module(echo, b"python", b"3.13", false, Egress::None, MIN)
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
    let py = host.tree().get(children[0]).expect("python").pid();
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
