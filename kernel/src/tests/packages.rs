//! Packages from PyPI (C.2), alone in the kernel built with the packages
//! embedded (change `add-pip-packages`), whose VM has the memory they need.
//! requests first: the network card gets its address there, which takes
//! memory for good, before numpy's test checks that none is left behind.

use super::dynamic::spawn_dynamic;
use super::*;

/// This area's tests, in execution order.
pub(super) const ALL: &[TestCase] = &[
    ktest_case!(console_output_works),
    ktest_case!(requests_gets_from_the_host_as_on_linux),
    ktest_case!(numpy_from_a_wheel_computes_as_on_linux),
    ktest_case!(a_cell_that_imported_numpy_suspends_resumes_and_forks),
    ktest_case!(numpy_as_a_capability),
    ktest_case!(module_children_reseed),
    ktest_case!(pip_inside_an_agent_stays_private),
];

/// The files of the packages' CPython, or `None` (said on the console)
/// when they were not packed.
fn packages() -> Option<rhizo_fs::Fs> {
    let files = crate::cell::packages_files();
    if files.is_none() {
        arch::console::BootConsole.write_bytes(b"(packages not packed: not run) ");
    }
    files
}

/// Spawns the packages' CPython with `argv` (spec `workloads`, packages
/// from PyPI).
fn spawn_python(host: &mut Host, files: &rhizo_fs::Fs, argv: &[&str]) -> u32 {
    spawn_dynamic(host, files, expected::NUMPY_ARGV[0], argv)
}

/// numpy from its manylinux wheel: CPython opens its extension modules and
/// the OpenBLAS they need with `dlopen`, and the computation prints what it
/// prints on Linux (`cells/expected.rs`, by the differential check). Once
/// the kept file pages are dropped, every frame and heap allocation is
/// back.
fn numpy_from_a_wheel_computes_as_on_linux() {
    let Some(files) = packages() else { return };
    let before = memory_balance();
    let mut host = Host::new();
    let id = spawn_python(&mut host, &files, &expected::NUMPY_ARGV);
    host.run(|h| h.finished(id).is_some());
    assert_eq!(
        ended(&host, id),
        (Ending::Exit(0), expected::NUMPY_STDOUT.into())
    );
    drop(host);
    assert!(crate::cell::kept_pages() > 0, "file pages were kept");
    assert_eq!(memory_balance(), before, "nothing leaked");
}

/// requests (with urllib3, idna, charset_normalizer and certifi) makes an
/// HTTP GET to the host's fake model through the network card and prints
/// what a Linux process prints of the answer.
fn requests_gets_from_the_host_as_on_linux() {
    let Some(files) = packages() else { return };
    let Some((ip, port)) = crate::wire::options().llm else {
        arch::console::BootConsole.write_bytes(b"(no network card and model server: not run) ");
        return;
    };
    let mut host = Host::new();
    assert!(
        host.wire_address(10_000_000_000).is_some(),
        "the card got an address"
    );
    let url = alloc::format!("http://{}.{}.{}.{}:{port}", ip[0], ip[1], ip[2], ip[3]);
    let [python, flag, script] = expected::REQUESTS_ARGV;
    let id = spawn_python(&mut host, &files, &[python, flag, script, &url]);
    // Egress `model` (design D7 of `add-cell-hierarchy`): the fake model
    // server is what it gets from.
    assert!(host.set_egress(id, crate::wire::model_egress()));
    let end = crate::cell::now_ns() + 600_000_000_000;
    while host.finished(id).is_none() && crate::cell::now_ns() < end {
        host.step();
    }
    assert_eq!(
        ended(&host, id),
        (Ending::Exit(0), expected::REQUESTS_STDOUT.into())
    );
    drop(host);
    assert_eq!(crate::cell::open_sockets(), 0);
    // Its connection finishes closing with the host: the kernel goes back
    // to holding nothing for it.
    settle_wire();
}

/// The template case: a cell that imported numpy, suspended and resumed
/// from the snapshot's bytes, forked, and frozen as a template, every copy
/// finishes the computation without importing numpy again.
fn a_cell_that_imported_numpy_suspends_resumes_and_forks() {
    let Some(files) = packages() else { return };
    let [python, flag, script] = expected::NUMPY_ARGV;
    let mut host = Host::new();
    let ready = |host: &mut Host| {
        let id = spawn_python(host, &files, &[python, flag, script, "wait"]);
        host.run_to_pause(id, b"ready", Pause::Slice)
            .unwrap_or_else(|why| panic!("{why}"));
        id
    };
    let id = ready(&mut host);
    let bytes = host
        .suspend(id)
        .expect("live")
        .export(&DirectMap, crate::arch::mem::crc32c);
    let snapshot =
        Snapshot::from_bytes(bytes, crate::arch::user::MACHINE, crate::arch::mem::crc32c)
            .expect("valid");
    let resumed = host
        .resume(snapshot, Resume::Lazy, true, true)
        .expect("resume");
    let children = host.fork(resumed, 2).expect("fork");
    let template = ready(&mut host);
    assert!(host.freeze(template));
    let from_template: Vec<u32> = (0..2)
        .map(|_| {
            host.spawn_from_template(template, true, true)
                .expect("fork")
        })
        .collect();
    let all: Vec<u32> = [resumed]
        .into_iter()
        .chain(children)
        .chain(from_template)
        .collect();
    host.run(|h| all.iter().all(|&id| h.finished(id).is_some()));
    for id in all {
        assert_eq!(
            ended(&host, id),
            (Ending::Exit(0), expected::NUMPY_STDOUT.into())
        );
    }
}

/// Spec `cell-modules`, "numpy as a capability" (task 1.4 of
/// `add-cell-modules`, design D1): a template of `rhizo_module.py`'s
/// `repl:python` server that imported numpy is loaded as module `numpy`;
/// an agent (`module_agent.py`) adds it through `rhizo_module.add` and
/// reads the answers of two requests in one session over the module's
/// channel. numpy never comes into the agent (its frames grow by less
/// than 2 MiB, and it never imports numpy), and killing the module child
/// gives its budget back. Every frame and heap allocation comes back once
/// the host is gone (measured over a second round: the first keeps the
/// pages of files read for the first time).
fn numpy_as_a_capability() {
    let Some(files) = packages() else { return };
    adds_numpy(&files);
    let before = memory_balance();
    adds_numpy(&files);
    assert_eq!(memory_balance(), before, "nothing leaked");
}

/// One round of [`numpy_as_a_capability`].
fn adds_numpy(files: &rhizo_fs::Fs) {
    use rhizo_cap::modules::{Approver, Budget, Caps, Entry, Policy};
    use rhizo_cap::{Egress, Label, Limits};
    use rhizo_cell::quota::Quota;
    use rhizo_control::cell::kernel;
    const MIB: u64 = 1 << 20;
    let mut host = Host::new();
    let [python, flag, _] = expected::NUMPY_ARGV;
    let server = spawn_python(
        &mut host,
        files,
        &[
            python,
            flag,
            "app/rhizo_module.py",
            "serve",
            "repl:python",
            "numpy",
        ],
    );
    host.run_to_pause(server, b"warm", Pause::Slice)
        .unwrap_or_else(|why| panic!("{why}"));
    assert!(host.freeze(server));
    let least = Limits {
        memory: 128 * MIB,
        // Ten minutes of CPU time: a module child runs on what it is given.
        cpu_ns: 600_000_000_000,
        sockets: 2,
        cells: 0,
    };
    host.load_module(
        server,
        b"numpy",
        b"2.5.4",
        &[0; 64],
        false,
        Egress::None,
        least,
    )
    .expect("a module");
    let agent = spawn_python(
        &mut host,
        files,
        &[python, flag, "app/module_agent.py", "numpy"],
    );
    let limits = Quota {
        memory: 512 * MIB,
        sockets: 64,
        ..Quota::DEFAULT
    };
    assert!(host.set_limits(agent, limits, 2));
    let budget = Budget {
        children: 1,
        memory: 256 * MIB,
        cpu_ns: u64::MAX,
        sockets: 8,
    };
    let entry = Entry {
        module: Label::new(b"numpy").expect("a label"),
        version: Label::new(b"2").expect("a label"),
        caps: Caps::NONE,
        ask: false,
        egress_granted: false,
        unsigned: false,
    };
    let policy = Policy::new(budget, Approver::Host, &[entry]).expect("a policy");
    host.set_modules(agent, policy).expect("a module policy");
    host.grant_kernel(agent, kernel::MODULES)
        .expect("kernel endpoint");
    host.run_to_pause(agent, b"ready", Pause::Slice)
        .unwrap_or_else(|why| panic!("{why}"));
    let frames = host.charged_frames(agent).expect("live");
    host.run(|h| h.output(agent).is_some_and(|o| o.ends_with(b"done\n")));
    let grown = host.charged_frames(agent).expect("live") - frames;
    let out =
        alloc::string::String::from_utf8_lossy(host.output(agent).expect("live")).into_owned();
    let children: Vec<u32> = host.tree().children(agent).collect();
    assert_eq!(children.len(), 1, "one module child: {out}");
    let child = children[0];
    assert!(host.tree().get(child).expect("the module").is_module());
    assert_eq!(
        out.strip_prefix("ready\n")
            .and_then(|o| o.split_once('\n'))
            .map(|(_, rest)| rest),
        Some("(no output)\ndet 11.0\n[15, 18, 21, 24]\nnumpy in the agent: False\ndone\n"),
        "{out}"
    );
    assert!(out.contains("added "), "{out}");
    assert!(grown * 4096 < 2 * MIB, "the agent grew by {grown} frames");
    let left = |h: &Host| h.tree().modules_left(agent).expect("agent");
    assert_eq!(left(&host).children, 0);
    assert!(host.kill(child));
    host.run(|h| h.finished(child).is_some());
    assert_eq!(left(&host).children, 1, "a killed module gives back");
    assert_eq!(left(&host).memory, 256 * MIB);
}

/// Spec `cell-modules`, "Module children reseed" and "Module templates are
/// public" (task 1.4a of `add-cell-modules`, design D1): a template of
/// `rhizo_module.py`'s `repl:python` server that imported `random` is
/// loaded as module `python`, which publishes it. Two agents, in two
/// domains, each add it and evaluate `random.random()`: the answers
/// differ (each module child reseeds once it sees its copy generation
/// changed), and each module child shares the template's frames across
/// domains instead of copying them (published), so it holds under 4 MiB
/// of its own (some 330 KiB; unpublished, over 16 MiB). Every frame and
/// heap allocation comes back once the host is gone (over a second round,
/// as in [`numpy_as_a_capability`]).
fn module_children_reseed() {
    let Some(files) = packages() else { return };
    draws(&files);
    let before = memory_balance();
    draws(&files);
    assert_eq!(memory_balance(), before, "nothing leaked");
}

/// One round of [`module_children_reseed`].
fn draws(files: &rhizo_fs::Fs) {
    use rhizo_cap::modules::{Approver, Budget, Caps, Entry, Policy};
    use rhizo_cap::{Egress, Label, Limits};
    use rhizo_cell::quota::Quota;
    use rhizo_control::cell::kernel;
    const MIB: u64 = 1 << 20;
    let mut host = Host::new();
    let [python, flag, _] = expected::NUMPY_ARGV;
    let server = spawn_python(
        &mut host,
        files,
        &[
            python,
            flag,
            "app/rhizo_module.py",
            "serve",
            "repl:python",
            "random",
        ],
    );
    host.run_to_pause(server, b"warm", Pause::Slice)
        .unwrap_or_else(|why| panic!("{why}"));
    assert!(host.freeze(server));
    let least = Limits {
        memory: 64 * MIB,
        cpu_ns: 600_000_000_000,
        sockets: 2,
        cells: 0,
    };
    host.load_module(
        server,
        b"python",
        b"3.13.18",
        &[0; 64],
        false,
        Egress::None,
        least,
    )
    .expect("a module");
    let entry = Entry {
        module: Label::new(b"python").expect("a label"),
        version: Label::new(b"3.13").expect("a label"),
        caps: Caps::NONE,
        ask: false,
        egress_granted: false,
        unsigned: false,
    };
    let agents: Vec<u32> = (0..2)
        .map(|_| {
            let agent = spawn_python(
                &mut host,
                files,
                &[python, flag, "app/module_agent.py", "random"],
            );
            let limits = Quota {
                memory: 256 * MIB,
                sockets: 64,
                ..Quota::DEFAULT
            };
            assert!(host.set_limits(agent, limits, 2));
            let budget = Budget {
                children: 1,
                memory: 128 * MIB,
                cpu_ns: u64::MAX,
                sockets: 8,
            };
            let policy = Policy::new(budget, Approver::Host, core::slice::from_ref(&entry))
                .expect("a policy");
            host.set_modules(agent, policy).expect("a module policy");
            host.grant_kernel(agent, kernel::MODULES)
                .expect("kernel endpoint");
            agent
        })
        .collect();
    let domains: Vec<_> = agents.iter().map(|&a| host.domain(a)).collect();
    assert_ne!(domains[0], domains[1], "two domains");
    assert_ne!(domains[0], host.domain(server), "not the template's");
    let drawn = |h: &mut Host, a: u32| {
        h.output(a)
            .is_some_and(|o| o.ends_with(b"\n") && o.windows(5).any(|w| w == b"draw "))
    };
    host.run(|h| agents.iter().all(|&a| drawn(h, a)));
    let answers: Vec<alloc::string::String> = agents
        .iter()
        .map(|&a| {
            let out = alloc::string::String::from_utf8_lossy(host.output(a).expect("live"));
            let line = out
                .lines()
                .find(|l| l.starts_with("draw "))
                .map(alloc::string::String::from);
            line.unwrap_or_else(|| panic!("{out}"))
        })
        .collect();
    assert_ne!(answers[0], answers[1], "two module children drew the same");
    for &a in &agents {
        let child = host.tree().children(a).next().expect("its module");
        let own = host.charged_frames(child).expect("live") * 4096;
        assert!(own < 4 * MIB, "the module child holds {own} bytes");
    }
}

/// Spec `cell-modules`, "pip inside an agent" (task 3.3 of
/// `add-cell-modules`, design D5): an agent whose egress allows the host's
/// package index (the fake model server's) runs pip from its wheel and
/// installs `rhizo-private` into its own `site-packages`, then imports it.
/// Its sibling under the same parent and a cell of another domain, started
/// from the same files, do not find it; once the parent ends, and the agent
/// with it, a new cell does not find it either, the files it was started
/// from never held it, and every frame and heap allocation is back (over a
/// second round, as in [`numpy_as_a_capability`]).
fn pip_inside_an_agent_stays_private() {
    let Some(files) = packages() else { return };
    let Some((ip, port)) = crate::wire::options().llm else {
        arch::console::BootConsole.write_bytes(b"(no network card and model server: not run) ");
        return;
    };
    let url = alloc::format!("http://{}.{}.{}.{}:{port}", ip[0], ip[1], ip[2], ip[3]);
    installs(&files, &url);
    let before = memory_balance();
    installs(&files, &url);
    assert_eq!(memory_balance(), before, "nothing of it remains");
}

/// One round of [`pip_inside_an_agent_stays_private`], from the index at
/// `url`.
fn installs(files: &rhizo_fs::Fs, url: &str) {
    use rhizo_cap::{Actor, Limits, Spec};
    use rhizo_cell::quota::Quota;
    const MIB: u64 = 1 << 20;
    const INSTALLED: &[u8] = b"/usr/lib/python3.13/site-packages/rhizo_private.py";
    let mut host = Host::new();
    assert!(
        host.wire_address(10_000_000_000).is_some(),
        "the card got an address"
    );
    let [python, flag, _] = expected::NUMPY_ARGV;
    let look =
        |host: &mut Host| spawn_python(host, files, &[python, flag, "app/pip_agent.py", "look"]);
    let child = |egress: rhizo_cap::Egress| Spec {
        limits: Limits {
            memory: 192 * MIB,
            cpu_ns: u64::MAX,
            sockets: 16,
            cells: 0,
        },
        ceiling: Some(egress.clone()),
        egress,
        ..Spec::default()
    };
    let parent = spawn(&mut host, "idle", &[]);
    let quota = Quota {
        memory: 512 * MIB,
        ..Quota::DEFAULT
    };
    assert!(host.set_limits(parent, quota, 2));
    assert!(host.set_egress(parent, crate::wire::model_egress()));
    let agent = spawn_python(
        &mut host,
        files,
        &[
            python,
            flag,
            "app/pip_agent.py",
            "install",
            url,
            "/app/pip.whl",
        ],
    );
    host.adopt(
        agent,
        parent,
        child(crate::wire::model_egress()),
        Actor::Host,
    )
    .expect("placed");
    host.run(|h| {
        h.finished(agent).is_some() || h.output(agent).is_some_and(|o| o.ends_with(b"done\n"))
    });
    let out = host
        .output(agent)
        .map(|o| alloc::string::String::from_utf8_lossy(o).into_owned());
    let why = out.is_none().then(|| ended(&host, agent));
    assert_eq!(out.as_deref(), Some("installed 42\ndone\n"), "{why:?}");
    // Progress: on a slow machine a silent test is taken for a hung one.
    arch::console::BootConsole.write_bytes(b"installed\n");
    let sibling = look(&mut host);
    host.adopt(sibling, parent, child(rhizo_cap::Egress::None), Actor::Host)
        .expect("placed");
    let other = look(&mut host);
    assert_eq!(host.domain(sibling), host.domain(agent), "a sibling");
    assert_ne!(host.domain(other), host.domain(agent), "another domain");
    host.run(|h| h.finished(sibling).is_some() && h.finished(other).is_some());
    for id in [sibling, other] {
        assert_eq!(ended(&host, id), (Ending::Exit(0), "missing\n".into()));
    }
    assert!(host.kill(parent));
    host.run(|h| h.finished(agent).is_some());
    let after = look(&mut host);
    host.run(|h| h.finished(after).is_some());
    assert_eq!(ended(&host, after), (Ending::Exit(0), "missing\n".into()));
    assert!(files.file_at(INSTALLED).is_err(), "the files never held it");
}
