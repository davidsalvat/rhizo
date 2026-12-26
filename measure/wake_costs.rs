
/// Measurement only: time and wake-ups of runs of short cells on every CPU.
pub(super) fn wake_costs(console: &mut dyn rhizo_hal::Console) {
    use crate::prof::{self, Count};
    use core::fmt::Write;
    let cpus = crate::smp::count();
    let mut say = |name: &str, n: u64, f: &mut dyn FnMut() -> u64| {
        for _ in 0..7 {
            let (w0, l0) = (prof::get(Count::IdleWakeups), prof::get(Count::IdleLooks));
            let t0 = crate::smp::TOGETHER.load(core::sync::atomic::Ordering::Relaxed);
            let ns = f();
            let t = crate::smp::TOGETHER.load(core::sync::atomic::Ordering::Relaxed) - t0;
            let w = prof::get(Count::IdleWakeups) - w0;
            let l = prof::get(Count::IdleLooks) - l0;
            let _ = writeln!(
                rhizo_hal::ConsoleWriter(console),
                "ZZW {name} cpus {cpus} ns_each {} wakes_per_s {} looks_per_s {} together {t}",
                ns / n,
                w * 1_000_000_000 / ns.max(1),
                l * 1_000_000_000 / ns.max(1)
            );
        }
    };
    fn pairs(k: usize) -> u64 {
        let image = test_image("handles");
        let mut host = Host::new();
        let mut all = Vec::new();
        for _ in 0..k {
            let rtt: [&[u8]; 4] = [b"handles", b"rtt", b"peer", b"200"];
            let a = host.spawn(image, &rtt, true, false).expect("spawn");
            let echo: [&[u8]; 3] = [b"handles", b"echoes", b"peer"];
            let b = host.spawn(image, &echo, true, false).expect("spawn");
            host.grant_channel(a, b, TALK, b"peer").expect("a channel");
            all.push((a, b));
        }
        while host.waiting() < k {
            host.step();
        }
        let t0 = bench_clock();
        for &(a, _) in &all {
            assert!(host.wake(a));
        }
        host.run(|h| all.iter().all(|p| h.finished(p.1).is_some()));
        bench_ns(bench_clock() - t0).unwrap_or(0)
    }
    say("one_pair", 200, &mut || pairs(1));
    say("two_pairs", 200, &mut || pairs(2));
    say("four_pairs", 200, &mut || pairs(4));
    fn waves(n: usize, waves: usize) -> u64 {
        let (hello, argv): (_, [&[u8]; 1]) = (test_image("hello"), [b"hello"]);
        let mut host = Host::new();
        let mut left = waves;
        let mut now = Vec::new();
        let t0 = bench_clock();
        host.run(|h| {
            if !now.iter().all(|&id| h.finished(id).is_some()) {
                return false;
            }
            if left == 0 {
                return true;
            }
            left -= 1;
            h.finished.clear();
            now.clear();
            for _ in 0..n {
                now.push(h.spawn(hello, &argv, false, false).expect("spawn"));
            }
            false
        });
        bench_ns(bench_clock() - t0).unwrap_or(0)
    }
    say("wave_of_1", 200, &mut || waves(1, 200));
    say("wave_of_2", 200, &mut || waves(2, 200));
    say("wave_of_3", 200, &mut || waves(3, 200));
    say("wave_of_8", 200, &mut || waves(8, 200));
    say("crowd_of_200", 1, &mut || waves(200, 1));
    say("spinners_16", 16, &mut || {
        let mut host = Host::new();
        let argv: [&[u8]; 2] = [b"spin", b"5"];
        for _ in 0..16 {
            host.spawn(test_image("spin"), &argv, false, false).expect("spawn");
        }
        let t0 = bench_clock();
        host.run(|_| false);
        bench_ns(bench_clock() - t0).unwrap_or(0)
    });
    // Cells due at the same 20 moments, each then busy for some time: from
    // the moment until the last stopped, the mean over the moments.
    fn together(cells: usize, us: &[u8]) -> u64 {
        let mut host = Host::new();
        let argv: [&[u8]; 3] = [b"sleeper", us, b"gain"];
        let ids: Vec<u32> = (0..cells)
            .map(|_| host.spawn(test_image("sleeper"), &argv, true, false).expect("spawn"))
            .collect();
        host.run(|_| false);
        let mut last = [0u64; 20];
        for id in ids {
            let out = &host.finished(id).expect("ended").output;
            assert_eq!(out.len(), 20 * 8);
            for (last, d) in last.iter_mut().zip(out.chunks(8)) {
                let us = d.iter().fold(0, |n, &c| n * 10 + u64::from(c - b'0'));
                *last = us.max(*last);
            }
        }
        last.iter().sum::<u64>() * 1000 / 20
    }
    say("due2_x_2ms", 1, &mut || together(2, b"2000"));
    say("due3_x_5ms", 1, &mut || together(3, b"5000"));
    say("due4_x_5ms", 1, &mut || together(4, b"5000"));
    say("due8_x_2ms", 1, &mut || together(8, b"2000"));
    say("due4_x_20us", 1, &mut || together(4, b"20"));
    say("due20_x_20us", 1, &mut || together(20, b"20"));
    // An idle machine: 20 cells asleep for a second.
    say("asleep_1s", 1, &mut || {
        let mut host = Host::new();
        let argv: [&[u8]; 2] = [b"sleeper", b"1000"];
        for _ in 0..20 {
            host.spawn(test_image("sleeper"), &argv, false, false).expect("spawn");
        }
        let t0 = bench_clock();
        host.run(|_| false);
        bench_ns(bench_clock() - t0).unwrap_or(0)
    });
}
