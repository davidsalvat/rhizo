//! CPU profiles (change `add-cpu-profile`): what a cell sees of the CPU
//! under its profile, and the cells made from it.

use super::*;
use alloc::string::String;
use rhizo_cell::cpu::{CANNOT_HIDE, Name};

/// This area's tests, in execution order.
pub(super) const ALL: &[TestCase] = &[
    ktest_case!(a_host_cell_sees_what_it_saw),
    ktest_case!(copies_keep_the_profile),
    ktest_case!(a_program_child_sees_what_its_parent_sees),
];

/// The line `cpuview` prints under profile `name`, or why this CPU cannot
/// keep the profile (the cell then never runs). Architecture tests check
/// the line.
pub(crate) fn cpu_view(name: Name) -> Result<String, String> {
    let mut host = Host::new();
    let id = spawn(&mut host, "cpuview", &[]);
    if let Err(why) = host.set_cpu_profile(id, name).expect("live") {
        assert!(host.kill(id));
        host.run(|_| false);
        return Err(why);
    }
    host.run(|_| false);
    let (ending, out) = ended(&host, id);
    assert_eq!(ending, Ending::Exit(0), "{out}");
    Ok(out)
}

/// The default profile is the host's, unresolved, and hides nothing: the
/// cell runs as before the change.
fn a_host_cell_sees_what_it_saw() {
    let mut host = Host::new();
    let id = spawn(&mut host, "cpuview", &[]);
    assert_eq!(host.cpu_seen(id), Some(rhizo_cell::cpu::Seen::default()));
    assert_eq!(host.set_cpu_profile(id, Name::Host), Some(Ok(())));
    assert_eq!(
        host.cpu_seen(id),
        Some(rhizo_cell::cpu::Seen::default()),
        "the host profile resolves to nothing hidden"
    );
    host.run(|_| false);
    assert_eq!(ended(&host, id).0, Ending::Exit(0));
}

/// Forks and copies of a template keep the profile of the cell they were
/// made of (design D2).
fn copies_keep_the_profile() {
    let mut host = Host::new();
    let id = spawn(&mut host, "forkme", &[]);
    let set = host.set_cpu_profile(id, Name::Baseline).expect("live");
    if set == Err(String::from(CANNOT_HIDE)) {
        assert!(host.kill(id));
        host.run(|_| false);
        say(b"(no CPUID faulting: refused) ");
        return;
    }
    set.expect("the baseline is kept");
    let profile = host.cpu_seen(id).expect("live");
    assert_eq!(profile.name, Name::Baseline);
    while host.output(id) != Some(b"ready\n") {
        host.step();
    }
    let forks = host.fork(id, 2).expect("forks");
    for &f in &forks {
        assert_eq!(host.cpu_seen(f), Some(profile), "fork {f}");
    }
    assert!(host.freeze(id));
    let copy = host.spawn_from_template(id, true, false).expect("copy");
    assert_eq!(host.cpu_seen(copy), Some(profile), "template copy");
    host.run(|_| false);
    assert!(host.drop_template(id));
}

/// A child a cell starts from a program in its files sees what its parent
/// sees of the CPU (design D2): `cpuview` started by `asker` prints the
/// line it prints run directly under its parent's profile.
fn a_program_child_sees_what_its_parent_sees() {
    use rhizo_control::cell::kernel;
    let direct = match cpu_view(Name::Baseline) {
        Ok(line) => line,
        Err(why) => {
            assert_eq!(why, CANNOT_HIDE);
            say(b"(no CPUID faulting: refused) ");
            return;
        }
    };
    let mut host = Host::new();
    let template = spawn(&mut host, "hello", &[]);
    assert!(host.freeze(template));
    let mut files = rhizo_fs::Fs::new();
    files
        .put_file(b"/hello", crate::cell::test_image("cpuview"))
        .expect("a program in its files");
    let asker = host
        .spawn_with_files(
            crate::cell::test_image("asker"),
            &[b"asker", b"kinds"],
            files,
            true,
            false,
        )
        .expect("spawn asker");
    assert_eq!(host.set_cpu_profile(asker, Name::Baseline), Some(Ok(())));
    let budget = rhizo_cell::quota::Quota {
        memory: 48 << 20,
        sockets: 64,
        ..rhizo_cell::quota::Quota::DEFAULT
    };
    assert!(host.set_limits(asker, budget, 3), "a budget for children");
    host.grant_kernel(asker, kernel::SPAWN)
        .expect("kernel endpoint");
    host.grant(
        rhizo_cap::Actor::Host,
        asker,
        template,
        rhizo_cap::Rights::CONTROL,
        b"tpl",
    )
    .expect("a control handle on the template");
    host.run(|h| {
        h.output(asker).is_some_and(|o| {
            o.split_inclusive(|&b| b == b'\n')
                .any(|l| l.starts_with(b"template") && l.ends_with(b"\n"))
        }) && h.tree().children(asker).next().is_none()
    });
    let theirs: Vec<_> = host
        .take_finished()
        .into_iter()
        .map(|f| String::from_utf8_lossy(&f.output).into_owned())
        .collect();
    assert!(theirs.contains(&direct), "{theirs:?} lacks {direct:?}");
    assert!(host.kill(asker));
    host.run(|_| false);
    assert!(host.drop_template(template));
}

fn say(note: &[u8]) {
    arch::console::BootConsole.write_bytes(note);
}
