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
