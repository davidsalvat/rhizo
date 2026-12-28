# Usage: fresh.py c|t : count, per suspend, the frames taken that nobody took
# before in this boot; t: write every free frame once before the first suspend;
# n: count the frames a suspend is the first to write (a mark in each at boot);
# x: no export in the eager rounds; y: write once, beforehand, the run an
# export takes; h, l: write once the highest or the lowest 1024 free frames beforehand.
import sys
def sub(s,a,b,n=1,start=0):
    i=s.index(a,start); assert n==1; return s[:i]+b+s[i+len(a):]
p='crates/rhizo-mm/src/frames.rs'; s=open(p).read()
s=sub(s,'use crate::{FRAME_SIZE, align_down, align_up};','''use crate::{FRAME_SIZE, align_down, align_up};
use core::sync::atomic::{AtomicU64, Ordering::Relaxed};
static EVER: [AtomicU64; 16384] = [const { AtomicU64::new(0) }; 16384];
/// Frames taken that nobody took before.
pub static FRESH: AtomicU64 = AtomicU64::new(0);
fn took(word: usize, mask: u64) {
    let had = EVER[word].load(Relaxed);
    if had & mask != mask {
        EVER[word].store(had | mask, Relaxed);
        FRESH.fetch_add((mask & !had).count_ones() as u64, Relaxed);
    }
}''')
s=sub(s,'self.bitmap[i] = word & (word - 1);','self.bitmap[i] = word & (word - 1);\n                    took(i, 1 << word.trailing_zeros());')
s=sub(s,'self.bitmap[i] &= !(1 << bit);','self.bitmap[i] &= !(1 << bit);\n                    took(i, 1 << bit);')
i=s.index('fn update_range')
s=sub(s,'let word = &mut self.bitmap[i];','if !free {\n                took(i, mask as u64);\n            }\n            let word = &mut self.bitmap[i];',start=i)
s=sub(s,'    pub fn free_frames(&self) -> usize {','''    pub fn each_free(&self, mut f: impl FnMut(u64)) {
        for n in 0..self.frames {
            if self.is_free(n) {
                f(n as u64 * FRAME_SIZE);
            }
        }
    }

    pub fn free_frames(&self) -> usize {''')
open(p,'w').write(s)
p='kernel/src/cell/bench/cells.rs'; s=open(p).read()
a=s.index('pub(super) fn suspend_resume()'); e=s.index('\n}\n',a); f=s[a:e]
f=sub(f,'            let snapshot = host.suspend(id).expect("live");\n            let t1 = bench_clock();','            let f0 = fresh();\n            let t0 = { let _ = t0; bench_clock() };\n            let snapshot = host.suspend(id).expect("live");\n            let t1 = bench_clock();\n            news.push(fresh() - f0);\n            wheres.push(snapshot.place());')
f=sub(f,'exported = snapshot.export(&DirectMap, crc);','exported = snapshot.export(&DirectMap, crc);\n                exports.push((exported.as_ptr() as u64 >> 12 & 0xf_ffff, exported.capacity() as u64, fresh() - f0));')
f=sub(f,'    let mut host = Host::new();\n','''    let mut exports: Vec<(u64, u64, u64)> = Vec::with_capacity(16);
    let mut host = Host::new();
    let fresh = || rhizo_mm::frames::FRESH.load(core::sync::atomic::Ordering::Relaxed);
    let mut news: Vec<u64> = Vec::with_capacity(16);
    let mut wheres: Vec<(u64, u64)> = Vec::with_capacity(16);
    let first = fresh();
    let free = crate::memory::with_frames(|f| f.free_frames()).unwrap_or(0);
    let mut nth = 0;
    if %s {
        crate::memory::with_frames(|f| {
            f.each_free(|at| {
                nth += 1;
                if %s {
                    return;
                }
                let p = (at + rhizo_mm::DIRECT_MAP_BASE) as *mut u64;
                // SAFETY: a free frame, which nobody else uses; it keeps its value.
                unsafe { p.write_volatile(p.read_volatile()) }
            })
        });
    }
''' % ('true' if sys.argv[1] in 'thl' else 'false', {'h':'nth + 1024 <= free','l':'nth > 1024'}.get(sys.argv[1],'free == 0')))
f=sub(f,'    let mut out = [0u64; 8];\n','''    {
        use core::fmt::Write;
        let mut console = crate::arch::console::BootConsole;
        let mut w = rhizo_hal::ConsoleWriter(&mut console);
        let _ = write!(w, "rhizo-sus first={first}");
        for (i, ns) in samples[0].iter().enumerate() {
            let _ = write!(w, " s{i}={ns} f{i}={} a{i}={} l{i}={}", news[i], wheres[i].0 >> 12 & 0xf_ffff, wheres[i].1);
        }
        for (i, e) in exports.iter().enumerate() {
            let _ = write!(w, " ea{i}={} el{i}={} en{i}={}", e.0, e.1, e.2);
        }
        let _ = writeln!(w);
    }
    let mut out = [0u64; 8];
''')
if sys.argv[1]=='x':
    f=sub(f,'            if eager {\n                let crc','            if eager {\n                samples[4].push(0);\n                samples[5].push(0);\n            }\n            if eager && news.is_empty() {\n                let crc')
if sys.argv[1]=='y':
    f=sub(f,'    for _ in 0..ROUNDS {','''    {
        let mut run: Vec<u8> = Vec::with_capacity((8 << 20) + (256 << 10));
        for at in (0..run.capacity()).step_by(4096) {
            // SAFETY: within the vector's own room.
            unsafe { run.as_mut_ptr().add(at).write_volatile(1) }
        }
    }
    for _ in 0..ROUNDS {''')
open(p,'w').write(s[:a]+f+s[e:])

if sys.argv[1]=='n':
    p='kernel/src/cell/bench/cells.rs'; s=open(p).read()
    s=s.replace('rhizo_mm::frames::FRESH.load(core::sync::atomic::Ordering::Relaxed)','(!0u64 >> 1) - crate::memory::marked()'); open(p,'w').write(s)
    p='kernel/src/memory.rs'; s=open(p).read()
    s=s.replace('    FRAMES.with(|slot| *slot = Some(frames));\n','    FRAMES.with(|slot| *slot = Some(frames));\n    with_frames(|f| f.each_free(|at| unsafe { ((at + DIRECT_MAP_BASE) as *mut u64).write_volatile(0x5ca1_ab1e_dead_f00d ^ at) }));\n',1)
    s+='''
pub fn marked() -> u64 {
    let mut n = 0;
    with_frames(|f| f.each_all(|at| if unsafe { ((at + DIRECT_MAP_BASE) as *const u64).read_volatile() } == 0x5ca1_ab1e_dead_f00d ^ at { n += 1 }));
    n
}
'''
    open(p,'w').write(s)
    p='crates/rhizo-mm/src/frames.rs'; s=open(p).read()
    s=s.replace('    pub fn each_free(','    pub fn each_all(&self, mut f: impl FnMut(u64)) {\n        for n in 512..65024.min(self.frames) {\n            f(n as u64 * FRAME_SIZE);\n        }\n    }\n\n    pub fn each_free(',1); open(p,'w').write(s)

p='crates/rhizo-snapshot/src/lib.rs'; s=open(p).read()
s=s.replace('    pub fn held_bytes(&self)','    pub fn place(&self) -> (u64, u64) {\n        (self.bytes.as_ptr() as u64, self.bytes.capacity() as u64)\n    }\n\n    pub fn held_bytes(&self)',1); open(p,'w').write(s)
