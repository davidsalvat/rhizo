//! What the names of files count against the cell's memory (design D4 of
//! `add-cell-hierarchy`), whichever call makes, moves or removes them.

use super::tests::{DATA, World};
use super::*;
use proptest::prelude::*;
use std::sync::Mutex;

const AT_FDCWD: u64 = -100i64 as u64;
const O_CREAT: u64 = 0x40;
const O_TRUNC: u64 = 0x200;
/// Where the tests put paths.
const A: u64 = DATA + 0x800;
const B: u64 = DATA + 0x900;
const EPERM: i64 = 1;

struct Alone(Mutex<rhizo_fs::Tables>);

impl rhizo_fs::Lock for Alone {
    fn with(&self, f: &mut dyn FnMut(&mut rhizo_fs::Tables)) {
        f(&mut self.0.lock().unwrap());
    }
}

/// A cell with a memory limit it is far from, and a directory of its own,
/// one it shares as a volume and one it sees a copy of.
fn world() -> (World, rhizo_fs::Volume) {
    let mut w = World::new(Arch::X86_64);
    w.frames.metered = Some((0, 1 << 30));
    w.fs.put_file(b"/d/f", &[1; 5000]).unwrap();
    w.fs.put_file(b"/v/f", &[2; 100]).unwrap();
    let copy = w.fs.snapshot(b"/d").unwrap();
    w.fs.mount_snapshot(b"/copy", &copy).unwrap();
    let volume = (w.fs).share(b"/v", |t| Box::new(Alone(t.into())));
    (w, volume.unwrap())
}

/// What is counted for the files of `w` when all of it is.
fn holds(w: &World) -> u64 {
    files_hold(&w.fs) + w.fs.lent() - w.fs.uncounted()
}

fn socket(w: &mut World) -> u64 {
    let s = w.call(41, &[1, 1, 0]).0;
    u64::try_from(s).expect("a Unix socket")
}

fn bind(w: &mut World, s: u64, path: &str) -> i64 {
    w.poke(A, format!("\x01\0{path}\0").as_bytes());
    w.call(49, &[s, A, 3 + path.len() as u64]).0
}

fn unlink(w: &mut World, path: &str) -> i64 {
    w.poke(A, format!("{path}\0").as_bytes());
    w.call(87, &[A]).0
}

/// Without room for its name a socket gets none, nothing is counted, and it
/// may be bound later.
#[test]
fn a_sockets_name_counts_as_a_files() {
    let (mut w, _volume) = world();
    let s = socket(&mut w);
    let before = w.frames.kernel;
    let files = |w: &World| {
        let mut out = Vec::new();
        w.fs.encode(&mut out);
        out
    };
    let was = files(&w);
    w.frames.kernel_limit = before;
    assert_eq!(bind(&mut w, s, "/sock"), -ENOMEM);
    assert_eq!((w.frames.kernel, files(&w)), (before, was));
    w.frames.kernel_limit = u64::MAX;
    assert_eq!(bind(&mut w, s, "/v/sock"), -EPERM, "no sockets in a volume");
    assert_eq!(w.frames.kernel, before);

    assert_eq!(bind(&mut w, s, "/sock"), 0);
    let named = before + rhizo_fs::NAME_COST + 4;
    assert_eq!(w.frames.kernel, named);
    assert_eq!(bind(&mut w, s, "/other"), -22, "it has a name");
    let other = socket(&mut w);
    assert_eq!(bind(&mut w, other, "/sock"), -98, "another has this one");
    assert_eq!(w.call(3 /* close */, &[other]).0, 0);
    assert_eq!(w.frames.kernel, named);
    assert_eq!(unlink(&mut w, "/sock"), 0);
    assert_eq!(w.frames.kernel, before);
}

/// In a copy whose files are shared until it changes them, a socket's name
/// counts what a directory's does.
#[test]
fn a_sockets_name_counts_in_a_copy() {
    let counted = |bound: bool| {
        let (mut w, _volume) = world();
        let s = socket(&mut w);
        let source = w.fs.clone();
        let _source = core::mem::replace(&mut w.fs, source);
        let before = w.frames.kernel;
        match bound {
            true => assert_eq!(bind(&mut w, s, "/d/new"), 0),
            false => {
                w.poke(A, b"/d/new\0");
                assert_eq!(w.call(83 /* mkdir */, &[A]).0, 0);
            }
        }
        let made = w.frames.kernel - before;
        w.poke(A, b"/d/new\0");
        let gone = w.call(if bound { 87 } else { 84 }, &[A]).0;
        assert_eq!(gone, 0);
        (made, w.frames.kernel - before)
    };
    assert_eq!(counted(true), counted(false));
}

/// A call that makes, moves or removes a name.
#[derive(Debug, Clone, Copy)]
enum Step {
    Bind,
    Mkdir,
    Create,
    Write,
    Symlink,
    Rename { new: bool },
    Unlink,
    Rmdir,
}

fn step() -> impl Strategy<Value = Step> {
    prop_oneof![
        Just(Step::Bind),
        Just(Step::Mkdir),
        Just(Step::Create),
        Just(Step::Write),
        Just(Step::Symlink),
        any::<bool>().prop_map(|new| Step::Rename { new }),
        Just(Step::Unlink),
        Just(Step::Rmdir),
    ]
}

const PATHS: [&str; 9] = [
    "/a", "/longer", "/d", "/d/f", "/d/x", "/d/x/y", "/v/f", "/v/x", "/copy/x",
];

proptest! {
    /// After each call a cell, or a copy whose files another holds too, counts
    /// what its files hold.
    #[test]
    fn whatever_names_a_file_counts_it(
        copy: bool,
        steps in prop::collection::vec(
            (step(), prop::sample::select(&PATHS[..]), prop::sample::select(&PATHS[..])),
            1..40,
        ),
    ) {
        let (mut w, _volume) = world();
        // A copy has tables of its own, and shares what is in them.
        let _source = copy.then(|| w.fs.clone());
        w.fs.own();
        w.frames.kernel = holds(&w);
        for (i, (step, a, b)) in steps.into_iter().enumerate() {
            w.poke(A, format!("{a}\0").as_bytes());
            w.poke(B, format!("{b}\0").as_bytes());
            match step {
                Step::Bind => {
                    let s = socket(&mut w);
                    bind(&mut w, s, a);
                    w.call(3, &[s]);
                }
                Step::Mkdir => _ = w.call(83, &[A]),
                Step::Create | Step::Write => {
                    let how = match step {
                        Step::Write => 1, // O_WRONLY
                        _ => O_TRUNC,
                    };
                    let fd = w.call(257, &[AT_FDCWD, A, O_CREAT | how, 0o644]).0;
                    if fd >= 0 {
                        w.call(1, &[fd as u64, DATA, 600]);
                        w.call(3, &[fd as u64]);
                    }
                }
                Step::Symlink => _ = w.call(88, &[B, A]),
                Step::Rename { new } => {
                    w.call(316, &[AT_FDCWD, A, AT_FDCWD, B, new.into()]);
                }
                Step::Unlink => _ = w.call(87, &[A]),
                Step::Rmdir => _ = w.call(84, &[A]),
            }
            prop_assert_eq!(
                w.frames.kernel, holds(&w),
                "after step {}, {:?} of {} and {}", i, step, a, b
            );
        }
    }
}
