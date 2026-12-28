//! `bench=dataset` (task 5.4 of `add-volumes`, design D10): 100 copies of a
//! template that holds a volume of 1 GiB, read-only, against 100 of the same
//! program without one; and what a large cache does for writes in order.

use super::*;
use rhizo_fs::store::format::Shape;

const COPIES: usize = 100;
/// What a copy may take for the volume: far less than what it reads of it.
const COPY_BYTES_MAX: i64 = 64 << 10;

/// Runs `host` until cell `id` has printed `line`, however long it takes.
fn said(host: &mut Host, id: u32, line: &[u8]) {
    host.run(|h| {
        assert!(h.finished(id).is_none(), "{:?}", h.finished(id));
        h.output(id).is_some_and(|o| o.ends_with(line))
    });
}

/// Memory taken, the pages of the kernel heap included.
fn taken() -> i64 {
    -(memory::free_bytes() as i64)
}

fn make(host: &mut Host, name: &[u8], mib: u32, cache_mib: u32) {
    let shape = Shape {
        blocks: mib << 8,
        files: 4096,
        cache: cache_mib << 8,
    };
    host.create_volume(name, shape, None).expect("asked");
    over(host).expect("made");
}

/// Nanoseconds a cell takes to write 256 MiB into new volume `name`.
fn write(host: &mut Host, name: &[u8], cache_mib: u32) -> u64 {
    make(host, name, 256, cache_mib);
    let cell = volume_cell(host, &[b"volume", b"write", b"256"]);
    grant(host, name, cell, true);
    host.run(|h| h.finished(cell).is_some());
    let done = host.finished(cell).expect("ended");
    assert_eq!(done.ending, Ending::Exit(0), "{:?}", done.output);
    let said = core::str::from_utf8(&done.output).expect("text");
    let ns = said.trim().strip_prefix("write_ns=").expect("its time");
    ns.parse().expect("a number")
}

/// A template of `volume` in `mode`, frozen once it sleeps.
fn template(host: &mut Host, mode: &[u8], volume: Option<&[u8]>) -> u32 {
    let id = volume_cell(host, &[b"volume", mode]);
    if let Some(name) = volume {
        grant(host, name, id, false);
    }
    said(host, id, b"ready\n");
    while !host.asleep(id) {
        host.step();
    }
    assert!(host.freeze(id));
    id
}

struct Copies {
    /// The median time to make one.
    copy: u64,
    /// The time they all take to read their parts.
    read: u64,
    /// The memory they take, asleep after it.
    bytes: i64,
}

/// Copies `template`, each to read its hundredth, all alive at once.
fn copies(host: &mut Host, template: u32) -> Copies {
    let ns = |t0: u64| bench_ns(bench_clock() - t0).unwrap_or(0);
    let before = taken();
    let mut times = Vec::with_capacity(COPIES);
    let ids: Vec<u32> = (0..COPIES)
        .map(|i| {
            let t0 = bench_clock();
            let id = host.spawn_from_template(template, true, false);
            times.push(ns(t0));
            let id = id.expect("a copy");
            let part = alloc::format!("{i}");
            assert!(host.write_file(id, b"/part", part.as_bytes()));
            id
        })
        .collect();
    // They find the template's sleep over, and run once the host steps.
    let t0 = bench_clock();
    for &id in &ids {
        said(host, id, b"read\n");
    }
    let read = ns(t0);
    for &id in &ids {
        while !host.asleep(id) {
            host.step();
        }
    }
    drop(ids);
    times.sort_unstable();
    let copy = times[COPIES / 2];
    drop(times);
    Copies {
        copy,
        read,
        bytes: taken() - before,
    }
}

/// Runs the workload and prints its line. Checks that the copies take no more
/// for the volume's data than one would.
pub fn dataset(console: &mut impl Console) {
    use core::fmt::Write;
    let mut out = rhizo_hal::ConsoleWriter(console);
    if crate::disk::blocks().is_none() {
        let _ = writeln!(out, "rhizo-dataset skipped: no disk");
        return;
    }
    let mut host = Host::new();
    let before = memory::RESERVE.frames();
    let settle = |host: &mut Host| run_until(host, |_| memory::RESERVE.frames() == before);
    let small = write(&mut host, b"small", 8);
    settle(&mut host);
    let cached = write(&mut host, b"cached", 96);
    settle(&mut host);

    make(&mut host, b"dataset", 1024, 8);
    let writer = volume_cell(&mut host, &[b"volume", b"dataset"]);
    grant(&mut host, b"dataset", writer, true);
    said(&mut host, writer, b"written\n");
    let plain = template(&mut host, b"zeros", None);
    let held = template(&mut host, b"part", Some(b"dataset"));
    // Not before: the volume stays attached, its cache full.
    assert!(host.kill(writer));
    host.run(|_| false);

    let aside = crate::cell::volumes::frames_aside();
    let without = copies(&mut host, plain);
    let with = copies(&mut host, held);
    let after = crate::cell::volumes::frames_aside();
    assert_eq!(aside, after, "what is set aside for volumes");
    let bytes = (with.bytes - without.bytes) / COPIES as i64;
    assert!(bytes < COPY_BYTES_MAX, "a copy takes {bytes} bytes more");
    let _ = writeln!(
        out,
        "rhizo-dataset copy_bytes={} plain_bytes={} copy_ns={} plain_copy_ns={} read_ns={} write_small_ns={small} \
         write_cached_ns={cached}",
        bytes.max(0),
        without.bytes / COPIES as i64,
        with.copy,
        without.copy,
        with.read,
    );
}
