//! CPU profiles (change `add-cpu-profile`): what a cell sees of the CPU
//! under its profile, the cells made from it, and its snapshots.

use super::*;
use alloc::format;
use alloc::string::String;
use rhizo_cell::cpu::{CANNOT_HIDE, Features, Name, Seen};
use rhizo_snapshot::Snapshot;

/// This area's tests, in execution order.
pub(super) const ALL: &[TestCase] = &[
    ktest_case!(a_host_cell_sees_what_it_saw),
    ktest_case!(copies_keep_the_profile),
    ktest_case!(a_program_child_sees_what_its_parent_sees),
    ktest_case!(snapshots_keep_the_profile),
    ktest_case!(a_load_needing_more_is_refused),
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

/// A `forkme` cell under profile `name`, once ready, or `None` where this
/// CPU cannot keep the profile (the cell is then gone).
fn ready(host: &mut Host, name: Name) -> Option<u32> {
    let id = spawn(host, "forkme", &[]);
    let set = host.set_cpu_profile(id, name).expect("live");
    if set == Err(String::from(CANNOT_HIDE)) {
        assert!(host.kill(id));
        host.run(|_| false);
        say(b"(no CPUID faulting: refused) ");
        return None;
    }
    set.expect("the profile is kept");
    while host.output(id) != Some(b"ready\n") {
        host.step();
    }
    Some(id)
}

/// Exported and decoded again: what a load reads.
pub(super) fn reloaded(snapshot: &Snapshot) -> Snapshot {
    let crc = crate::arch::mem::crc32c;
    let bytes = snapshot.export(&DirectMap, crc);
    Snapshot::from_bytes(bytes, arch::user::MACHINE, crc).expect("valid")
}

/// Spec `snapshots`, "Profile across suspend, fork and templates": a
/// snapshot records the cell's profile with the features it let the cell
/// see on this CPU, everything it has for `host`; the cell resumed from
/// it, and one loaded from its bytes, keep the profile.
fn snapshots_keep_the_profile() {
    let host_features = arch::user::cpu_features();
    for name in [Name::Host, Name::Baseline] {
        let mut host = Host::new();
        let Some(id) = ready(&mut host, name) else {
            continue;
        };
        let seen = host.cpu_seen(id).expect("live");
        let snapshot = host.suspend(id).expect("suspend");
        let recorded = snapshot.cpu();
        assert_eq!(recorded.name, name);
        assert_eq!(recorded.features, Some(seen.recorded(host_features)));
        let bytes = reloaded(&snapshot);
        let back = host
            .resume(snapshot, Resume::Lazy, true, false)
            .unwrap_or_else(|_| panic!("resume"));
        assert_eq!(host.cpu_seen(back), Some(seen), "{name:?} resumed");
        let loaded = host
            .resume(bytes, Resume::Lazy, true, false)
            .unwrap_or_else(|_| panic!("load"));
        assert_eq!(host.cpu_seen(loaded), Some(seen), "{name:?} loaded");
        host.run(|_| false);
    }
}

/// Spec `snapshots`, "Loaded on a host that lacks a feature": a snapshot
/// whose recorded words name a feature this CPU lacks is refused, with
/// the profile and the feature, and nothing is made; the snapshot comes
/// back whole, and loads once its words fit.
fn a_load_needing_more_is_refused() {
    let mut host = Host::new();
    let id = ready(&mut host, Name::Host).expect("host is always kept");
    let suspended = host.suspend(id).expect("suspend");
    let mut snapshot = reloaded(&suspended);
    crate::cell::close_parked(&suspended);
    host.drop_snapshot(&suspended);
    drop(suspended);
    let have = arch::user::cpu_features();
    let (word, bit) = (0..rhizo_cell::cpu::WORDS)
        .flat_map(|w| (0..32).map(move |b| (w, b)))
        .find(|&(w, b)| have.0[w] & 1 << b == 0)
        .expect("a bit this CPU lacks");
    let mut more = have;
    more.0[word] |= 1 << bit;
    snapshot.set_cpu(Seen {
        name: Name::Host,
        features: Some(more),
    });
    let mut lacks = Features::NONE;
    lacks.0[word] = 1 << bit;
    let why = format!(
        "cpu profile host needs {}, which this CPU lacks",
        lacks.names(arch::user::MACHINE)
    );
    assert_eq!(Host::cpu_kept(&snapshot), Err(why));
    let live = host.live();
    let mut snapshot = match host.resume(snapshot, Resume::Lazy, true, false) {
        Ok(_) => panic!("a profile this CPU cannot keep resumed"),
        Err(back) => back,
    };
    assert_eq!(host.live(), live, "nothing made");
    snapshot.set_cpu(Seen {
        name: Name::Host,
        features: Some(have),
    });
    assert_eq!(Host::cpu_kept(&snapshot), Ok(()));
    host.resume(snapshot, Resume::Lazy, true, false)
        .unwrap_or_else(|_| panic!("it fits now"));
    host.run(|_| false);
}

fn say(note: &[u8]) {
    arch::console::BootConsole.write_bytes(note);
}
