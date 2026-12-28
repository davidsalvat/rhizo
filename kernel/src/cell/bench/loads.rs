//! `bench-cell`: what a load holds its CPU for at a time (task 3.2c of
//! `speed-up-snapshot-transfers`).

use super::*;
use crate::arch::mem::crc32c;
use rhizo_snapshot::bundle;

/// How long the CPU is held while the CPython agent's file is loaded, in
/// nanoseconds.
pub(super) struct Holds {
    /// The longest part of its reading.
    pub part: u64,
    /// Making a template of what was read.
    pub template: u64,
    /// Making the cell of a subtree's file that holds it alone.
    pub subtree: u64,
    /// Its file's size.
    pub bytes: u64,
}

/// The CPython agent of [`cpython`] suspended once warm, its file read a
/// part at a time and made a template, and as a subtree's file made a cell.
/// Medians over 7 rounds; `None` when CPython was not built.
pub(super) fn loads() -> Option<Holds> {
    const ROUNDS: usize = 7;
    const ARGV: [&[u8]; 2] = [b"/usr/bin/python3", b"/app/agent_demo.py"];
    let files = cpython_files()?;
    let mut host = Host::new();
    let id = host
        .spawn_with_files(test_image("cpython"), &ARGV, files, true, false)
        .expect("spawn");
    host.run_to_pause(id, b"warm", Pause::Waits)
        .unwrap_or_else(|why| panic!("{why}"));
    let snapshot = host.suspend(id).expect("suspend");
    let file = snapshot.export(&DirectMap, crc32c);
    drop(snapshot);
    let bytes = file.len() as u64;
    let mut held = |what: &mut dyn FnMut(&mut Host) -> u64| {
        let mut samples: Vec<u64> = (0..ROUNDS).map(|_| what(&mut host)).collect();
        samples.sort_unstable();
        samples[ROUNDS / 2]
    };
    let part = held(&mut |host| read(host, &file).1);
    let template = held(&mut |host| {
        let Loaded::File(snapshot) = read(host, &file).0 else {
            panic!("a cell's file");
        };
        let t0 = Counter.cycles();
        let made = host.load_template(snapshot);
        let ns = ns(t0);
        assert!(host.drop_template(made.unwrap_or_else(|_| panic!("the template fits"))));
        ns
    });
    let file = bundle::encode(user::MACHINE, &[(None, file)], crc32c);
    let subtree = held(&mut |host| {
        let Loaded::Bundle(mut members) = read(host, &file).0 else {
            panic!("a subtree's file");
        };
        let t0 = Counter.cycles();
        let made = host.load_members(&mut members, &mut Binds::default());
        let ns = ns(t0);
        assert!(host.kill(made.expect("the subtree fits")[0]));
        ns
    });
    Some(Holds {
        part,
        template,
        subtree,
        bytes,
    })
}

fn ns(t0: u64) -> u64 {
    timer::cycles_to_ns(Counter.cycles() - t0).unwrap_or(0)
}

/// What `file` holds, read as a load's that came, and how long its longest
/// part took.
fn read(host: &mut Host, file: &[u8]) -> (Loaded, u64) {
    let mut stream = Stream::holding(file).expect("the file fits");
    let mut longest = 0;
    loop {
        let t0 = Counter.cycles();
        let end = host.part(&mut stream, 0);
        longest = longest.max(ns(t0));
        if let Some(end) = end {
            assert!(end.is_ok(), "read");
            return (stream.loaded().expect("whole").0, longest);
        }
    }
}
