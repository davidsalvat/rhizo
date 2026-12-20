//! Modules (spec `cell-modules`, change `add-cell-modules`).

use super::*;
use rhizo_cap::modules::{Approver, Budget, Caps, Entry, Policy};
use rhizo_cap::{Egress, Error as TreeError, Label, Limits};
use rhizo_cell::quota::Quota;

/// This area's tests, in execution order.
pub(super) const ALL: &[TestCase] = &[ktest_case!(modules_are_child_cells)];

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
