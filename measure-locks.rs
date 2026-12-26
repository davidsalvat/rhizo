// Host comparison of lock shapes: longest wait and overtakes (#682). Measuring only.
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::*};
use std::time::Instant;
trait Lock: Sync { fn lock(&self, me: u32); fn unlock(&self, me: u32); }
#[derive(Default)] struct Ttas { holder: AtomicU32 }
impl Lock for Ttas {
    fn lock(&self, me: u32) { while self.holder.compare_exchange_weak(0, me, Acquire, Relaxed).is_err() {
        while self.holder.load(Relaxed) != 0 { std::hint::spin_loop(); } } }
    fn unlock(&self, _: u32) { self.holder.store(0, Release); }
}
#[derive(Default)] struct Ticket { next: AtomicU32, now: AtomicU32, holder: AtomicU32 }
impl Lock for Ticket {
    fn lock(&self, me: u32) { let t = self.next.fetch_add(1, Relaxed);
        while self.now.load(Acquire) != t { std::hint::spin_loop(); } self.holder.store(me, Relaxed); }
    fn unlock(&self, _: u32) { self.holder.store(0, Relaxed); self.now.store(self.now.load(Relaxed).wrapping_add(1), Release); }
}
// The last holder lets a waiter in first, for GIVE looks at most.
#[derive(Default)] struct Give { holder: AtomicU32, waiting: AtomicU32, last: AtomicU32 }
const GIVE: u32 = 200;
impl Lock for Give {
    fn lock(&self, me: u32) {
        if self.last.load(Relaxed) == me && self.waiting.load(Relaxed) != 0 {
            for _ in 0..GIVE { if self.last.load(Relaxed) != me { break; } std::hint::spin_loop(); } }
        if self.holder.compare_exchange(0, me, Acquire, Relaxed).is_err() {
            self.waiting.fetch_add(1, Relaxed);
            while self.holder.compare_exchange_weak(0, me, Acquire, Relaxed).is_err() {
                while self.holder.load(Relaxed) != 0 { std::hint::spin_loop(); } }
            self.waiting.fetch_sub(1, Relaxed); }
        self.last.store(me, Relaxed); }
    fn unlock(&self, _: u32) { self.holder.store(0, Release); }
}
// On release, a gap for a waiter, GIVE looks at most.
#[derive(Default)] struct Gap { holder: AtomicU32, waiting: AtomicU32 }
impl Lock for Gap {
    fn lock(&self, me: u32) { while self.holder.compare_exchange_weak(0, me, Acquire, Relaxed).is_err() {
        self.waiting.fetch_add(1, Relaxed);
        while self.holder.load(Relaxed) != 0 { std::hint::spin_loop(); }
        self.waiting.fetch_sub(1, Relaxed); } }
    fn unlock(&self, _: u32) { self.holder.store(0, Release);
        if self.waiting.load(Relaxed) != 0 { for _ in 0..GIVE {
            if self.holder.load(Relaxed) != 0 || self.waiting.load(Relaxed) == 0 { break; } std::hint::spin_loop(); } } }
}
fn work(ns: u64) { let t = Instant::now(); while (t.elapsed().as_nanos() as u64) < ns { std::hint::spin_loop(); } }
fn run<L: Lock + Default>(name: &str, threads: u32, hold: u64, gap: u64, secs: u64) {
    let (l, taken, stop) = (L::default(), AtomicU64::new(0), AtomicBool::new(false));
    let mut all: Vec<(u64, u64, Vec<u64>)> = Vec::new();
    std::thread::scope(|s| {
        let hs: Vec<_> = (1..=threads).map(|me| { let (l, taken, stop) = (&l, &taken, &stop);
            s.spawn(move || { let (mut n, mut over, mut waits) = (0, 0, Vec::with_capacity(1 << 20));
                while !stop.load(Relaxed) {
                    let (t, a) = (Instant::now(), taken.load(Relaxed));
                    l.lock(me); let b = taken.fetch_add(1, Relaxed); let w = t.elapsed().as_nanos() as u64;
                    over = over.max(b - a); if waits.len() < 1 << 20 { waits.push(w); } n += 1;
                    work(hold); l.unlock(me); work(gap); }
                (n, over, waits) }) }).collect();
        std::thread::sleep(std::time::Duration::from_secs(secs)); stop.store(true, Relaxed);
        for h in hs { all.push(h.join().unwrap()); } });
    let n: u64 = all.iter().map(|a| a.0).sum();
    let mut w: Vec<u64> = all.iter().flat_map(|a| a.2.iter().copied()).collect(); w.sort_unstable();
    println!("LK {name:6} threads {threads} hold {hold} gap {gap} per_s {} fewest_share {:.2} overtaken {} wait_us p50 {:.1} p99.9 {:.1} longest {:.1}",
        n / secs, all.iter().map(|a| a.0).min().unwrap() as f64 * threads as f64 / n as f64, all.iter().map(|a| a.1).max().unwrap(),
        w[w.len() / 2] as f64 / 1e3, w[w.len() * 999 / 1000] as f64 / 1e3, *w.last().unwrap() as f64 / 1e3);
}
fn free<L: Lock + Default>(name: &str) { let l = L::default(); let t = Instant::now();
    for _ in 0..100_000_000u32 { l.lock(1); std::hint::black_box(&l); l.unlock(1); }
    println!("LK {name:6} free: {:.2} ns a pair", t.elapsed().as_nanos() as f64 / 1e8); }
fn main() {
    let secs = std::env::args().nth(1).map_or(3, |a| a.parse().unwrap());
    free::<Ttas>("ttas"); free::<Ticket>("ticket"); free::<Give>("give"); free::<Gap>("gap");
    for (hold, gap) in [(5_000, 300), (1_000, 1_000), (300, 3_000)] { for threads in [4, 8] {
        run::<Ttas>("ttas", threads, hold, gap, secs); run::<Ticket>("ticket", threads, hold, gap, secs); run::<Give>("give", threads, hold, gap, secs); run::<Gap>("gap", threads, hold, gap, secs); } }
}
