# <tree> <fixed|noopen|noundo>: only the tests of cut memory calls
import sys
r,v=sys.argv[1:]
def sub(p,a,b):
    s=open(r+p).read(); assert s.count(a)==1,(p,a,s.count(a)); open(r+p,'w').write(s.replace(a,b))
p=r+'/kernel/src/tests/smp.rs'; s=open(p).read(); i=s.index('pub(super) const ALL'); j=s.index('];',i)
n=[x for x,l in enumerate([l for l in s[i:j].split('\n') if 'ktest_case!' in l]) if 'a_cut_unmapping' in l][0]
p=r+'/kernel/src/tests.rs'; s=open(p).read(); i=s.index("    boot::ALL,\n"); j=s.index("    prof::ALL,\n")+len("    prof::ALL,\n")
open(p,'w').write(s[:i]+"    smp::ALL.split_at(%d).1.split_at(4).0,\n"%n+s[j:])
if v=='noopen': sub('/crates/rhizo-cell/src/threads.rs',"self.open != 0 && self.open != tid","false && self.open != tid")
if v=='noundo': sub('/kernel/src/cell/snapshot.rs',"    if live.cell.threads.open == 0 {","    if true {")
if v=='nogoon':
    sub('/kernel/src/cell/slice.rs',"        if live.cell.threads.open != 0 {","        if false {")
    sub('/kernel/src/cell/gang.rs',"        if self.live.cell.threads.open == tid {","        if false {")

p=r+'/kernel/src/tests.rs'; t=open(p).read()
a="    smp::ALL.split_at(%d).1.split_at(4).0,\n"%n; assert t.count(a)==1
open(p,'w').write(t.replace(a,"    smp::ALL.split_at(%d).1.split_at(1).0,\n    signals::ALL.split_at(signals::ALL.len() - 1).1,\n"%(n+3)))
if v=='second': sub('/kernel/src/cell/gang.rs',"            gang.clean.store(0, Ordering::SeqCst);\n","            if gang.clean.load(Ordering::SeqCst) & 1 << cpu != 0 { MISSED.fetch_add(1, Ordering::Relaxed); }\n")
else: sub('/kernel/src/cell/gang.rs',"            gang.clean.store(0, Ordering::SeqCst);\n","            if gang.clean.load(Ordering::SeqCst) & 1 << cpu != 0 { MISSED.fetch_add(1, Ordering::Relaxed); }\n            gang.clean.store(0, Ordering::SeqCst);\n")
sub('/kernel/src/cell/gang.rs',"/// What a CPU does after a section","pub static MISSED: AtomicU32 = AtomicU32::new(0);\n\n/// What a CPU does after a section")
sub('/kernel/src/tests/smp.rs','    assert!(host.kill(id), "it ended: {}", ended(&host, id).1);\n}\n\n/// Runs `longcall fill`','    { use core::fmt::Write; let _ = writeln!(rhizo_hal::ConsoleWriter(&mut crate::arch::console::BootConsole), "\nCOUNTS asks {asks} cut {cut} missed {}", crate::cell::missed()); }\n    assert!(host.kill(id), "it ended: {}", ended(&host, id).1);\n}\n\n/// Runs `longcall fill`')
open(r+'/kernel/src/cell.rs','a').write("\npub fn missed() -> u32 { gang::MISSED.load(core::sync::atomic::Ordering::Relaxed) }\n")
if v=='control': sub('/kernel/src/cell/signals.rs',"Some((gang, _)) => gang.clean.store(0, Ordering::SeqCst),\n            None => live.clean = 0,","Some(_) => {}\n            None => {}")

sub('/kernel/src/cell/gang.rs',"pub static MISSED: AtomicU32 = AtomicU32::new(0);","pub static MISSED: AtomicU32 = AtomicU32::new(0);\npub static SAME: AtomicU32 = AtomicU32::new(0);\nstatic LAST: AtomicU32 = AtomicU32::new(0);")
sub('/kernel/src/cell/gang.rs',"match gang.locked(shared, ptr, |cell| cell.syscall(gang, cpu, tid, &mut regs)) {","LAST.store(cpu as u32, Ordering::Relaxed);\n                    match gang.locked(shared, ptr, |cell| cell.syscall(gang, cpu, tid, &mut regs)) {")
sub('/kernel/src/cell/gang.rs',"{ MISSED.fetch_add(1, Ordering::Relaxed); }","{ MISSED.fetch_add(1, Ordering::Relaxed); if matches!(after, After::Resume) { SAME.fetch_add(if LAST.load(Ordering::Relaxed) == cpu as u32 { 1000 } else { 1 }, Ordering::Relaxed); } }")
s=open(r+'/kernel/src/cell.rs').read().replace("pub fn missed() -> u32 { gang::MISSED.load(core::sync::atomic::Ordering::Relaxed) }","pub fn missed() -> (u32, u32) { (gang::MISSED.load(core::sync::atomic::Ordering::Relaxed), gang::SAME.load(core::sync::atomic::Ordering::Relaxed)) }"); open(r+'/kernel/src/cell.rs','w').write(s)
s=open(r+'/kernel/src/tests/smp.rs').read().replace("missed {}\", crate","missed {:?}\", crate"); open(r+'/kernel/src/tests/smp.rs','w').write(s)

g=r+'/kernel/src/cell/gang.rs'; t=open(g).read()
a="if matches!(after, After::Resume) {"; assert t.count(a)==1
t=t.replace(a,"if matches!(after, After::Resume) { crate::arch::user::peek(self.live.cell.root, self.live.tag, regs.gpr[0] + (2 << 20) + 7 * 4096, LAST.load(Ordering::Relaxed) == cpu as u32);")
b='            let after = self.syscall(gang, cpu, tid, regs);\n            '; assert t.count(b)==1
t=t.replace(b,'            crate::arch::user::before(self.live.cell.root, self.live.tag, cpu);\n'+b)
open(g,'w').write(t)
p=r+'/kernel/src/arch/x86_64/user.rs'
open(p,'a').write('''
pub static PEEKS: [AtomicU64; 6] = [const { AtomicU64::new(0) }; 6];
static AT: AtomicU64 = AtomicU64::new(0);
fn read_cr3() -> u64 { let v: u64; unsafe { asm!("mov {}, cr3", out(reg) v) }; v }
static HELD: AtomicU64 = AtomicU64::new(0);
/// Whether this CPU still holds the last page's translation (4: yes, 5: no).
pub fn before(root: u64, tag: u16, _cpu: usize) {
    use rhizo_hal::PhysicalMemory;
    let virt = AT.load(Ordering::Relaxed) & !0xfff;
    HELD.store(0, Ordering::Relaxed);
    if virt == 0 || tag == 0 || kpti() { return; }
    let mut mem = crate::memory::DirectMap;
    let pt = rhizo_mm::paging::PageTable::<super::platform::Format>::from_root(root);
    match pt.translate(&mem, virt) { Some(t) if t.size == rhizo_mm::paging::PageSize::Small => {} _ => return }
    let mut table = root;
    for shift in [39, 30, 21] { table = mem.read_u64(table + (virt >> shift & 511) * 8) & 0x000f_ffff_ffff_f000; }
    let slot = table + (virt >> 12 & 511) * 8;
    let entry = mem.read_u64(slot);
    let real = mem.read_u64(entry & 0x000f_ffff_ffff_f000);
    let new = mem.read_u64(root);
    mem.write_u64(slot, entry & !0x000f_ffff_ffff_f000 | root);
    let cell = root | tag as u64 | NO_FLUSH;
    let kernel = read_cr3() | NO_FLUSH;
    let seen: u64;
    // SAFETY: probe only.
    unsafe { asm!("mov cr3, {c}", "stac", "mov {b}, [{v}]", "clac", "mov cr3, {k}", c = in(reg) cell, b = out(reg) seen, v = in(reg) virt, k = in(reg) kernel) };
    mem.write_u64(slot, entry);
    if seen == real && real != new { HELD.store(entry & 0x000f_ffff_ffff_f000, Ordering::Relaxed);  return; }
    PEEKS[5].fetch_add(1, Ordering::Relaxed);
    unsafe { asm!("mov cr3, {c}", "invlpg [{v}]", "mov cr3, {k}", c = in(reg) cell, v = in(reg) virt, k = in(reg) kernel) };
}
/// What the cell's tag still translates `virt` to, against its tables.
pub fn peek(root: u64, tag: u16, virt: u64, same: bool) {
    use rhizo_hal::PhysicalMemory;
    let pt = rhizo_mm::paging::PageTable::<super::platform::Format>::from_root(root);
    let Some(t) = pt.translate(&crate::memory::DirectMap, virt) else {
        PEEKS[4].fetch_add(1, Ordering::Relaxed);
        return;
    };
    if t.size != rhizo_mm::paging::PageSize::Small || tag == 0 || crate::arch::user::kpti() { return; }
    let _ = same;
    AT.store(virt, Ordering::Relaxed);
    let real = crate::memory::DirectMap.read_u64(t.phys & !0xfff);
    let cell = root | tag as u64 | NO_FLUSH;
    let was = read_cr3();
    let seen: u64;
    // SAFETY: probe only.
    unsafe { asm!("mov cr3, {c}", "stac", "mov {b}, [{v}]", "clac", "mov cr3, {k}", c = in(reg) cell, b = out(reg) seen, v = in(reg) virt & !0xfff, k = in(reg) was | NO_FLUSH) };
    let held = HELD.swap(0, Ordering::Relaxed);
    let i = if held == 0 { usize::from(seen != real) } else if held == t.phys & !0xfff { 4 } else { 2 + usize::from(seen != real) };
    PEEKS[i].fetch_add(1, Ordering::Relaxed);
}
''')
q=r+'/kernel/src/tests/smp.rs'; t=open(q).read()
t=t.replace("missed {:?}\", crate::cell::missed()","missed {:?} not held then fresh/stale, held then fresh/stale, held and the same frame, not held {:?}\", crate::cell::missed(), crate::arch::user::PEEKS.each_ref().map(|n| n.load(core::sync::atomic::Ordering::Relaxed))"); assert "PEEKS" in t
open(q,'w').write(t)
