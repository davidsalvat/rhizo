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
                        if crate::arch::timer::cycles_to_ns(d).unwrap_or(0) > 2_000 {
                            SLOW.fetch_add(1, Relaxed);
                            WAIT.fetch_add(d, Relaxed);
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
