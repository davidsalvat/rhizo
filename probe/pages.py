# Probe: `save_in_parts` many times in one VM, the free bytes after each and the heap's counts beside them, in fields
# of `stats` this check does not read: live allocations and pages, and the pages of each class (mod 256).
import sys
def ed(p,rs):
    s=open(p).read()
    for a,b in rs:
        assert s.count(a)==1,(p,s.count(a),a); s=s.replace(a,b)
    open(p,'w').write(s)
ed('crates/rhizo-mm/src/heap.rs',[
 ('    pub live: usize,\n}','    pub live: usize,\n    pub of: [u8; 16],\n}'),
 ('stats: HeapStats { pages: 0, live: 0 },\n            class_pages','stats: HeapStats { pages: 0, live: 0, of: [0; 16] },\n            class_pages'),
 ('trimmed: HeapStats { pages: 0, live: 0 },','trimmed: HeapStats { pages: 0, live: 0, of: [0; 16] },'),
 ('            live: self.stats.live,\n        };','            live: self.stats.live,\n            of: [0; 16],\n        };'),
 ('                self.class_pages -= 1;\n','                self.class_pages -= 1;\n                self.stats.of[class] = self.stats.of[class].wrapping_sub(1);\n'),
 ('        self.class_pages += 1;\n','        self.class_pages += 1;\n        self.stats.of[class] = self.stats.of[class].wrapping_add(1);\n')])
ed('kernel/src/control.rs',[('        stats.memory_total = total * FRAME_SIZE;\n','''        let _ = total;
        let heap = crate::heap::stats();
        stats.memory_total = (heap.pages as u64) << 32 | heap.live as u64;
        let of = |i: usize| u32::from_be_bytes(heap.of[i..i + 4].try_into().expect("4"));
        (stats.running, stats.suspended, stats.ended, stats.templates) = (of(0), of(4), of(8), of(12));
''')])
P='xtask/src/control/parts.rs'
s=open(P).read()
i=s.index('pub(super) fn transfers_go_in_parts'); j=s.index('/// A cell of `ballast` that filled')
s=s[:i]+'''pub(super) fn transfers_go_in_parts(vmm: Vmm, accel: Accel, kernel: &Path) -> Result {
    let n = |k: &str, d: usize| std::env::var(k).map_or(d, |v| v.parse().expect("a number"));
    for boot in 0..n("PROBE_VMS", 2) {
        for cpus in [1, 4] {
            let opts = run_options(accel, cpus, MEMORY_MIB);
            let vm = &mut Vm::start(vmm, kernel, opts, Stdio::null())?;
            for round in 0..n("PROBE_ROUNDS", 30) {
                save_in_parts(vm, vmm)?;
                let free = settled(vm)?;
                let (Body::Stats(s), _) = done(vm, &Request::Stats)? else {
                    return Err("no stats".into());
                };
                let of: Vec<u8> = [s.running, s.suspended, s.ended, s.templates]
                    .iter()
                    .flat_map(|n| n.to_be_bytes())
                    .collect();
                println!(
                    "PROBE vm {boot} cpus {cpus} round {round} free {free} pages {} live {} of {of:?}",
                    s.memory_total >> 32,
                    s.memory_total as u32,
                );
            }
        }
    }
    Err("the probe ends here".into())
}

'''+s[j:]
open(P,'w').write(s)
# This check first: nothing else is asked.
s=open('xtask/src/control.rs').read()
a='    strangers_are_refused(vmm, accel, kernel, reproduce)?;\n    output_stays'
assert s.count(a)==1
open('xtask/src/control.rs','w').write(s.replace(a,'    parts::transfers_go_in_parts(vmm, accel, kernel)?;\n'+a))
