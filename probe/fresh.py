# Usage: fresh.py c|t : count, per suspend, the frames taken that nobody took
# before in this boot; t: write every free frame once before the first suspend.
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
f=sub(f,'            let snapshot = host.suspend(id).expect("live");\n            let t1 = bench_clock();','            let f0 = fresh();\n            let t0 = { let _ = t0; bench_clock() };\n            let snapshot = host.suspend(id).expect("live");\n            let t1 = bench_clock();\n            news.push(fresh() - f0);')
f=sub(f,'    let mut host = Host::new();\n','''    let mut host = Host::new();
    let fresh = || rhizo_mm::frames::FRESH.load(core::sync::atomic::Ordering::Relaxed);
    let mut news: Vec<u64> = Vec::with_capacity(16);
    if %s {
        crate::memory::with_frames(|f| {
            f.each_free(|at| {
                let p = (at + rhizo_mm::DIRECT_MAP_BASE) as *mut u64;
                // SAFETY: a free frame, which nobody else uses; it keeps its value.
                unsafe { p.write_volatile(p.read_volatile()) }
            })
        });
    }
''' % ('true' if sys.argv[1]=='t' else 'false'))
f=sub(f,'    let mut out = [0u64; 8];\n','''    {
        use core::fmt::Write;
        let mut console = crate::arch::console::BootConsole;
        let mut w = rhizo_hal::ConsoleWriter(&mut console);
        let _ = write!(w, "rhizo-sus");
        for (i, ns) in samples[0].iter().enumerate() {
            let _ = write!(w, " s{i}={ns} f{i}={}", news[i]);
        }
        let _ = writeln!(w);
    }
    let mut out = [0u64; 8];
''')
open(p,'w').write(s[:a]+f+s[e:])
