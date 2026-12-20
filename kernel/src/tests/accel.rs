//! Accelerators (spec `accelerators`, task 1.4 of `add-accelerators`): a
//! cell chats with the fake broker `xtask` starts (`accel=`) through its
//! handle, within its handle's budgets; a cell without one reaches neither
//! the entry nor the broker; a copy of a cell continues its sessions from
//! where they were (task 2.2). The cell is `cells/src/bin/accel.rs`.

use super::cells::{ended, spawn};
use super::*;
use alloc::format;
use rhizo_cap::{AccelBudget, AccelTerms, Rights};

/// This area's tests, in execution order.
pub(super) const ALL: &[TestCase] = &[
    ktest_case!(a_cell_chats_through_its_accelerator),
    ktest_case!(no_handle_no_accelerator),
    ktest_case!(forked_sessions_continue_without_prefill),
];

/// The fingerprint of the fake broker's model (`rhizo accel serve
/// --engine fake`; the cli's `the_fake_model_keeps_its_fingerprint`
/// checks it).
const FAKE_MODEL: rhizo_accel::Fingerprint = [
    0x04, 0xa2, 0xe1, 0xc5, 0x11, 0xca, 0xbe, 0x5d, 0x5c, 0xf5, 0xcb, 0x91, 0x72, 0x53, 0x88, 0xff,
    0x32, 0x93, 0xc3, 0x68, 0x89, 0x43, 0x69, 0xfc, 0xf0, 0xd9, 0x69, 0xb5, 0x25, 0x65, 0x08, 0xc3,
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
