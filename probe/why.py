# why.py TREE [low] [quiet] [touch] [look]: what the heap's runs cost the agent's fork.
#   low: runs from the bottom, as before #632; quiet: no reports of the kernel's own;
#   touch: the top 64 MiB written before the first figure; look: time the first write of each page of a run.
import sys
t,how=sys.argv[1],sys.argv[2:]
def ed(p,*rs):
    s=open(t+p).read()
    for a,b in rs:
        assert s.count(a)==1,(p,s.count(a),a); s=s.replace(a,b)
    open(t+p,'w').write(s)
low='alloc_contiguous(count)' if 'low' in how else 'alloc_contiguous_high(count)'
look='''if phys.is_some() && count > 1 && ON.load(Relaxed) {
                    for i in 0..count as u64 {
                        let at = DirectMap::virt(phys.unwrap() + i * 4096) as *mut u8;
                        let t0 = crate::arch::timer::Counter.cycles();
                        // SAFETY: a frame just taken, nobody else's.
                        unsafe { at.write_volatile(0) };
                        let d = crate::arch::timer::Counter.cycles() - t0;
                        WAIT.fetch_add(d, Relaxed);
                        if crate::arch::timer::cycles_to_ns(d).unwrap_or(0) > 400 {
                            SLOW.fetch_add(1, Relaxed);
                        }
                    }
                }''' if 'look' in how else ''
ed('/kernel/src/heap.rs',('                _ => f.alloc_contiguous_high(count),\n            };\n','                _ => f.'+low+''',
            };
            #[cfg(feature = "cells")]
            {
                use core::sync::atomic::Ordering::Relaxed;
                if count > 1 && ON.load(Relaxed) {
                    RUNS.fetch_add(1, Relaxed);
                    PAGES.fetch_add(count as u64, Relaxed);
                }
                '''+look+'''
            }
'''),('#[derive(Debug)]\nstruct FramePages;','''use core::sync::atomic::{AtomicBool, AtomicU64};
#[allow(unused_imports)]
use rhizo_hal::CycleCounter;
pub static ON: AtomicBool = AtomicBool::new(false);
pub static RUNS: AtomicU64 = AtomicU64::new(0);
pub static PAGES: AtomicU64 = AtomicU64::new(0);
pub static SLOW: AtomicU64 = AtomicU64::new(0);
pub static WAIT: AtomicU64 = AtomicU64::new(0);
#[derive(Debug)]
struct FramePages;'''))
ed('/kernel/src/cell/agent.rs',('''    let t0 = Counter.cycles();
    if !host.freeze(id) {
        return Err("cannot freeze the agent".into());
    }
''','''    use core::sync::atomic::Ordering::Relaxed;
    use crate::heap::{ON, PAGES, RUNS, SLOW, WAIT};
    for c in [&RUNS, &PAGES, &SLOW, &WAIT] {
        c.store(0, Relaxed);
    }
    ON.store(true, Relaxed);
    let t0 = Counter.cycles();
    if !host.freeze(id) {
        return Err("cannot freeze the agent".into());
    }
    let t1 = Counter.cycles();
'''),('''    let running = |host''','''    let t2 = Counter.cycles();
    let running = |host'''),('''    run.fork_ns = ns(t0, Counter.cycles());
''','''    let t3 = Counter.cycles();
    run.fork_ns = ns(t0, t3);
    ON.store(false, Relaxed);
    let _ = core::fmt::Write::write_fmt(
        &mut rhizo_hal::ConsoleWriter(&mut crate::arch::console::BootConsole),
        format_args!(
            "rhizo-piece freeze_ns={} forks_ns={} first_ns={} runs={} pages={} slow={} slow_ns={}\\n",
            ns(t0, t1), ns(t1, t2), ns(t2, t3),
            RUNS.load(Relaxed), PAGES.load(Relaxed), SLOW.load(Relaxed), ns(0, WAIT.load(Relaxed))
        ),
    );
'''))
if 'quiet' in how:
    ed('/kernel/src/balloon.rs',('fn reports(aged: bool, own: bool) -> usize {\n','fn reports(aged: bool, own: bool) -> usize {\n    if core::hint::black_box(own) {\n        return 0;\n    }\n'))
if 'touch' in how:
    p=t+'/kernel/src/cell/bench.rs'; s=open(p).read()
    s=s.replace('    match agent_figures() {','''    {
        let mut held = alloc::vec::Vec::with_capacity(16_384);
        while held.len() < 16_384
            && let Some(at) = memory::with_frames(|f| f.alloc_high()).flatten()
        {
            let to = <memory::DirectMap>::virt(at) as *mut u8;
            // SAFETY: a frame just taken, nobody else's.
            unsafe { to.write_volatile(0) };
            held.push(at);
        }
        held.into_iter().for_each(|at| memory::with_frames(|f| f.free(at)).unwrap());
    }
    match agent_figures() {''',1); open(p,'w').write(s)

if 'pack' in how:
    # A run first looks in blocks partly in use.
    p=t+'/crates/rhizo-mm/src/frames.rs'; s=open(p).read()
    i=s.index('        let mut run = 0; // free frames counted down from `end`'); j=s.index('        self.alloc_contiguous(count)\n    }\n',i)
    body=s[i:j]
    loop='        for w in (0..=self.top).rev().take(HIGH_WORDS) {\n'; assert body.count(loop)==1
    body=body.replace(loop,'''        let low = (self.top + 1).saturating_sub(HIGH_WORDS);
        let mut next = self.top + 1;
        while next > low {
            next -= 1;
            let w = next;
            if partly
                && w % BLOCK_WORDS == BLOCK_WORDS - 1
                && self.bitmap[w + 1 - BLOCK_WORDS..=w].iter().all(|&x| x == u64::MAX)
            {
                run = 0;
                next = w + 1 - BLOCK_WORDS;
                continue;
            }
''')
    body=body.replace('''                self.update_range(start, start + count, false);
                self.free -= count;
                return Some(start as u64 * FRAME_SIZE);
''','                return Some(start);\n')
    s=s[:i]+'''        let part = match count <= BLOCK_FRAMES {
            true => self.find_high(count, true),
            false => None,
        };
        if let Some(start) = part.or_else(|| self.find_high(count, false)) {
            self.update_range(start, start + count, false);
            self.free -= count;
            return Some(start as u64 * FRAME_SIZE);
        }
        self.alloc_contiguous(count)
    }

    fn find_high(&self, count: usize, partly: bool) -> Option<usize> {
'''+body+'        None\n    }\n'+s[j+len('        self.alloc_contiguous(count)\n    }\n'):]
    open(p,'w').write(s)
if 'frames' in how:
    # Every frame cells take while the fork is timed: how many, how many beside
    # the one before, and the first write of each of their 4 KiB.
    ed('/crates/rhizo-mm/src/frames.rs',('const BITS: usize = 64;\n','''const BITS: usize = 64;
/// Frames freed in this boot, and those of them the host got since.
pub static WAS: [[core::sync::atomic::AtomicU64; 16384]; 2] =
    [const { [const { core::sync::atomic::AtomicU64::new(0) }; 16384] }; 2];
fn was(first: usize, count: usize, back: bool) {
    for f in first..(first + count).min(16384 * 64) {
        let bit = 1 << (f % 64);
        WAS[usize::from(back)][f / 64].fetch_or(bit, core::sync::atomic::Ordering::Relaxed);
        WAS[usize::from(!back)][f / 64].fetch_and(!bit, core::sync::atomic::Ordering::Relaxed);
    }
}
'''),('        if count == 1 {\n            // Most frees','        was(first, count, false);\n        if count == 1 {\n            // Most frees'),
    ('        self.update_range(first, first + BLOCK_FRAMES, true);\n','        self.update_range(first, first + BLOCK_FRAMES, true);\n        was(first, BLOCK_FRAMES, true);\n'))
    p=t+'/kernel/src/memory.rs'; s=open(p).read()
    a='            1 => f.alloc(),\n            _ => f.alloc_large(),\n        }\n    })\n    .flatten()\n'; assert s.count(a)==1
    s=s.replace(a,a+'    .inspect(|&at| crate::heap::seen(at, count))\n')
    a='        aside.fetch_sub(count as u64, Ordering::Relaxed);\n        Some(phys)\n    })\n    .flatten()\n'; assert s.count(a)==1
    s=s.replace(a,a+'    .inspect(|&at| crate::heap::seen(at, count))\n')
    a='            return None;\n        }\n        f.alloc()\n    })\n    .flatten()\n'; assert s.count(a)==1
    s=s.replace(a,a+'    .inspect(|&at| crate::heap::seen(at, 1))\n')
    open(p,'w').write(s)
    ed('/kernel/src/heap.rs',('#[derive(Debug)]\nstruct FramePages;','''pub static F: [AtomicU64; 17] = [const { AtomicU64::new(0) }; 17];
#[cfg(feature = "cells")]
pub fn seen(at: u64, count: usize) {
    use core::sync::atomic::Ordering::Relaxed;
    if !ON.load(Relaxed) {
        return;
    }
    F[if count == 1 { 0 } else { 1 }].fetch_add(1, Relaxed);
    if F[2].swap(at + count as u64 * 4096, Relaxed) == at {
        F[3].fetch_add(1, Relaxed);
    }
    for i in 0..count as u64 {
        let to = DirectMap::virt(at + i * 4096) as *mut u8;
        let t0 = crate::arch::timer::Counter.cycles();
        // SAFETY: a frame just taken, nobody else's, filled after this.
        unsafe { to.write_volatile(0) };
        let d = crate::arch::timer::Counter.cycles() - t0;
        F[4].fetch_add(d, Relaxed);
        // 0: never used in this boot, 1: used and still ours, 2: the host's since.
        let f = at / 4096 + i;
        let has = |w: usize| {
            rhizo_mm::frames::WAS[w][f as usize / 64].load(Relaxed) & (1 << (f % 64)) != 0
        };
        let kind = if has(0) { 1 } else if has(1) { 2 } else { 0 };
        F[8 + kind].fetch_add(1, Relaxed);
        F[11 + kind].fetch_add(d, Relaxed);
        if crate::arch::timer::cycles_to_ns(d).unwrap_or(0) > 400 {
            F[5].fetch_add(1, Relaxed);
            F[14 + kind].fetch_add(1, Relaxed);
        }
    }
    F[6].fetch_min(at, Relaxed);
    F[7].fetch_max(at, Relaxed);
}
#[derive(Debug)]
struct FramePages;'''))
    ed('/kernel/src/cell/agent.rs',('    ON.store(true, Relaxed);\n','''    crate::heap::F.iter().for_each(|f| f.store(0, Relaxed));
    crate::heap::F[6].store(u64::MAX, Relaxed);
    ON.store(true, Relaxed);
'''),('    let _ = core::fmt::Write::write_fmt(\n        &mut rhizo_hal::ConsoleWriter(&mut crate::arch::console::BootConsole),\n','''    let f = |i: usize| crate::heap::F[i].load(Relaxed);
    let _ = core::fmt::Write::write_fmt(
        &mut rhizo_hal::ConsoleWriter(&mut crate::arch::console::BootConsole),
        format_args!(
            "rhizo-frames small={} large={} beside={} ns={} slow={} low={} high={} new={} mine={} back={} new_ns={} mine_ns={} back_ns={} new_slow={} mine_slow={} back_slow={}\\n",
            f(0), f(1), f(3), ns(0, f(4)), f(5), f(6) >> 12, f(7) >> 12, f(8), f(9), f(10), ns(0, f(11)), ns(0, f(12)), ns(0, f(13)), f(14), f(15), f(16)
        ),
    );
    let _ = core::fmt::Write::write_fmt(
        &mut rhizo_hal::ConsoleWriter(&mut crate::arch::console::BootConsole),
'''))
