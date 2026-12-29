# loud.py TREE old|new: only the loud cells' test, with counts of refused growths and waits.
import sys
t,how=sys.argv[1:]
def ed(p,*r):
    s=open(t+'/'+p).read()
    for a,b in r:
        assert s.count(a)==1,(p,s.count(a),a); s=s.replace(a,b)
    open(t+'/'+p,'w').write(s)
new=how=='new'
w,p2=(', wait: bool',', wait') if new else ('','')
ed('kernel/src/cell/services.rs',('fn grow(capture: &mut Vec<u8>, n: usize%s) -> bool {\n'%w,'''fn grow(capture: &mut Vec<u8>, n: usize%s) -> bool {
    let size = (capture.len() + n).max(2 * capture.capacity());
    let parts = if size <= CAPTURE_SMALL { 4 } else { 2 };
    let ok = grow_(capture, n%s);
    LOUD[if ok { 0 } else { 1 }].fetch_add(1, Ordering::Relaxed);
    if !ok && memory::fits_alone(size as u64, parts) {
        LOUD[2].fetch_add(1, Ordering::Relaxed);
    }
    ok
}
/// Grown, refused, refused for promises alone, bytes lost, then waits: how
/// many, ns, longest, at the limit, over 20 us.
pub static LOUD: [AtomicU64; 9] = [const { AtomicU64::new(0) }; 9];
fn grow_(capture: &mut Vec<u8>, n: usize%s) -> bool {
'''%(w,p2,w)),('            *lost += (bytes.len() - n) as u64;\n','            *lost += (bytes.len() - n) as u64;\n            LOUD[3].fetch_add((bytes.len() - n) as u64, Ordering::Relaxed);\n'))
s=open(t+'/kernel/src/cell.rs').read(); i=s.index('pub use services::{'); s=s[:i]+'pub use services::LOUD;\n'+s[i:]; open(t+'/kernel/src/cell.rs','w').write(s)
s=open(t+'/kernel/src/memory.rs').read()
s+='''
/// Whether they fit but for what others were promised.
#[cfg(feature = "cells")]
pub fn fits_alone(bytes: u64, parts: usize) -> bool {
    with_frames(|f| {
        let kept = (reserve_frames(f) / parts) as u64 + RESERVE.frames();
        f.free_frames() as u64 >= kept + bytes.div_ceil(FRAME_SIZE)
    })
    .unwrap_or(false)
}
'''
open(t+'/kernel/src/memory.rs','w').write(s)
if new:
    ed('kernel/src/memory.rs',('''    let start = crate::cell::now_ns();
    let mut looks = 0u32;
    loop {
        let promised''','''    let start = crate::cell::now_ns();
    let mut looks = 0u32;
    let done = |over: u64| {
        use crate::cell::LOUD;
        let d = crate::cell::now_ns() - start;
        LOUD[4].fetch_add(1, Ordering::Relaxed);
        LOUD[5].fetch_add(d, Ordering::Relaxed);
        LOUD[6].fetch_max(d, Ordering::Relaxed);
        LOUD[7].fetch_add(over, Ordering::Relaxed);
        LOUD[8].fetch_add(u64::from(d > 20_000), Ordering::Relaxed);
    };
    let mut spun = false;
    loop {
        let promised'''),('''        if spare(bytes, parts) {
            return Some(());
        }
        let alone''','''        if spare(bytes, parts) {
            if spun {
                done(0);
            }
            return Some(());
        }
        let alone'''),('''        while SPARED.load(Ordering::Acquire) == promised {
            looks += 1;
            if crate::cell::now_ns().saturating_sub(start) >= limit || looks >= 1 << 28 {
''','''        spun = true;
        while SPARED.load(Ordering::Acquire) == promised {
            looks += 1;
            if crate::cell::now_ns().saturating_sub(start) >= limit || looks >= 1 << 28 {
                done(1);
'''))
ed('kernel/src/tests/shares.rs',('fn loud_cells_leave_room_for_a_move() {\n','pub(super) fn loud_cells_leave_room_for_a_move() {\n'),
('    host.run(|h| loud.iter().all(|&id| h.asleep(id)));\n','''    let base: Vec<u64> = crate::cell::LOUD.iter().map(|n| n.load(core::sync::atomic::Ordering::Relaxed)).collect();
    host.run(|h| loud.iter().all(|&id| h.asleep(id)));
    {
        use core::fmt::Write;
        let g: Vec<u64> = crate::cell::LOUD.iter().map(|n| n.load(core::sync::atomic::Ordering::Relaxed)).collect();
        let _ = writeln!(
            rhizo_hal::ConsoleWriter(&mut crate::arch::console::BootConsole),
            "LOUD grown={} refused={} promise={} lost={} waits={} ns={} longest={} limit={} over20={}",
            g[0] - base[0], g[1] - base[1], g[2] - base[2], g[3] - base[3], g[4], g[5], g[6], g[7], g[8]
        );
    }
'''))
s=open(t+'/kernel/src/tests.rs').read()
i=s.index('const AREAS: &[&[TestCase]] = &['); j=s.index('];',i)
s=s[:i]+'const AREAS: &[&[TestCase]] = &[\n    &[ktest_case!(shares::loud_cells_leave_room_for_a_move)],\n'+s[j:]
open(t+'/kernel/src/tests.rs','w').write(s)
