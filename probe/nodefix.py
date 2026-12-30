# nodefix.py ROOT VARIANT: the bench of Node's turn changed alike, and a kernel's variant
import sys,re
R,v=sys.argv[1:]
def sub(p,a,b):
    s=open(R+'/'+p).read(); assert s.count(a)==1,(p,a,s.count(a)); open(R+'/'+p,'w').write(s.replace(a,b))
W='kernel/src/cell/bench/workloads.rs'; C='kernel/src/cell/snapshot/copy.rs'
busy='    let end = now_ns() + 50_000_000;\n    while now_ns() < end {}\n'
runs='    let end = now_ns() + 50_000_000;\n    host.run_until(end, |_| false);\n    while now_ns() < end {}\n'
if v=='bench': sub(W,busy,runs)
if v in('busy','probebusy'): sub(W,runs,busy)
if v=='nomark': sub('crates/rhizo-mm/src/cow.rs','        if F::ZERO == 0 {','        if F::ZERO == 0 || from == 0 {')
if v.startswith('probe'):
    # rhizo-node: longest step, all steps; jit: the freeze, steps by the first copy, steps in all
    sub(C,'        let Some(&(id, from)) = self.unmarked.first() else {\n            return;\n        };\n','        let Some(&(id, from)) = self.unmarked.first() else {\n            return;\n        };\n        let t0 = now_ns();\n')
    sub(C,'            None => drop(self.unmarked.remove(0)), // done, or it is gone\n        }\n','            None => drop(self.unmarked.remove(0)), // done, or it is gone\n        }\n        let took = now_ns() - t0;\n        crate::prof::STEPS[0].fetch_add(1, Ordering::Relaxed);\n        crate::prof::STEPS[1].fetch_max(took, Ordering::Relaxed);\n        crate::prof::STEPS[2].fetch_add(took, Ordering::Relaxed);\n')
    P='kernel/src/prof.rs'; s=open(R+'/'+P).read(); s+='\n/// Steps, the longest, all.\npub static STEPS: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];\n'; open(R+'/'+P,'w').write(s)
    s=open(R+'/'+W).read(); i=s.index('pub(super) fn node(jit: bool)'); a,f=s[:i],s[i:]
    assert f.count('    assert!(host.freeze(template));\n')>=1
    f=f.replace('    assert!(host.freeze(template));\n','    use crate::prof::STEPS;\n    STEPS.iter().for_each(|s| s.store(0, Ordering::Relaxed));\n    let t = now_ns();\n    assert!(host.freeze(template));\n    let froze = now_ns() - t;\n',1)
    f=f.replace('    for _ in 0..ROUNDS {\n        host.finished.clear();\n        let t0 = bench_clock();\n        let id = host\n            .spawn_from_template(template','    let first = STEPS[0].load(Ordering::Relaxed);\n    for _ in 0..ROUNDS {\n        host.finished.clear();\n        let t0 = bench_clock();\n        let id = host\n            .spawn_from_template(template',1)
    k='    Some((cold[ROUNDS / 2], warm[ROUNDS / 2], flips, looked))\n'; assert f.count(k)==1
    f=f.replace(k,'    let _ = (cold[0], warm[0], flips, looked);\n    let [n, longest, all] = [0, 1, 2].map(|i| STEPS[i].load(Ordering::Relaxed));\n    Some(if jit { (froze, first + 1, n, 0) } else { (longest + 1, all + 1, 0, 0) })\n')
    open(R+'/'+W,'w').write(a+f)
if v=='big':
    # 100 MiB written, pages with bytes (first line) or zeros (jit line): the freeze, the time until marked, the longest step
    sub('cells/src/bin/ballast.rs','write_volatile(page as u64 + 1) };\n    }\n    print(b"filled','write_volatile(if arg(3) == Some(b"zero") { 0 } else { page as u64 + 1 }) };\n    }\n    print(b"filled')
    s=open(R+'/'+W).read(); i=s.index('pub(super) fn node(jit: bool)'); j=s.index('\n}\n',i)
    f='''pub(super) fn node(jit: bool) -> Option<(u64, u64, u64, u64)> {
    let mut host = Host::new();
    let argv: &[&[u8]] = &[b"ballast", b"write", b"100", if jit { b"zero" } else { b"hold" }];
    let id = host.spawn(test_image("ballast"), argv, true, false).expect("spawn");
    while host.output(id) != Some(b"filled\\n") {
        host.step();
    }
    let t0 = now_ns();
    assert!(host.freeze(id));
    let t1 = now_ns();
    let mut longest = 0;
    while !host.zeros_marked() {
        let t = now_ns();
        host.step();
        longest = longest.max(now_ns() - t);
    }
    let all = now_ns() - t1;
    Some((t1 - t0, all, longest, longest))'''
    open(R+'/'+W,'w').write(s[:i]+f+s[j:])
