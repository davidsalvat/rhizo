import sys
r=sys.argv[1]; ARM=sys.argv[2]
sys.argv=[sys.argv[0],r,'smp:a_cell_beside_long_calls']
exec(open(r+'/probe-pick.py').read())
m=r+'/kernel/src/tests/smp.rs'
s=open(m).read(); i=s.index("fn a_cell_beside_long_calls"); j=s.index("\n}\n",i)
s=s[:i]+'''fn a_cell_beside_long_calls_gets_its_turns() {
    let say = |t: &str| arch::console::BootConsole.write_bytes(t.as_bytes());
    let l = core::arch::x86_64::__cpuid_count(7, 0);
    if l.ecx >> 24 & 1 == 0 {
        say("\\nPROBE report: no, reader not checked\\n");
        return;
    }
    say("\\nPROBE report: yes\\n");
    for (many, name) in [(0, "reader"), (7, "many")] {
    let mut within = 0;
    for _ in 0..10 {
        let mut p99 = [0, 0];
        for beside in 0..2 {
            let mut host = Host::new();
            host.look_every(Some(1_000_000));
            let other = (beside == 1)
                .then(|| spawn(&mut host, "faults", &[b"bus_locks", b"1000000000"]));
            if let Some(o) = other.filter(|_| many > 0) {
                let quota = rhizo_cell::quota::Quota { memory: 64 << 20, ..rhizo_cell::quota::Quota::DEFAULT };
                assert!(host.set_limits(o, quota, 16));
                for _ in 0..many {
                    let c = spawn(&mut host, "faults", &[b"bus_locks", b"1000000000"]);
                    let limits = rhizo_cap::Limits { memory: 4 << 20, cpu_ns: u64::MAX, sockets: 1, cells: 0 };
                    host.place(c, o, rhizo_cap::Spec { limits, ..Default::default() }, 0).expect("placed");
                    assert_eq!(host.domain(c), host.domain(o));
                }
            }
            let id = spawn(&mut host, "longcall", &[b"reader"]);
            host.run(|h| h.finished(id).is_some());
            p99[beside] = ended(&host, id).1.trim().parse::<u64>().expect("a number");
            if let Some(o) = other { assert!(host.finished(o).is_none()); let _ = host.kill_tree(o, rhizo_cap::Actor::Host); }
        }
        within += u32::from(p99[1] <= 3 * p99[0]);
    }
    say("PROBE "); say(name); say(if within >= 9 { ": pass\\n" } else { ": FAIL\\n" });
    }
}'''+s[j+2:]
open(m,'w').write(s)
p=r+'/cells/src/bin/longcall.rs'; s=open(p).read()
i=s.index("fn once(kind"); s=s[:i]+'''
struct Out;
impl core::fmt::Write for Out {
    fn write_str(&mut self, s: &str) -> core::fmt::Result { print(s.as_bytes()); Ok(()) }
}

fn reader() {
    const N: usize = 20_000;
    const MEM: usize = 64 << 20;
    let mem = map(0, MEM, READ_WRITE, 0);
    // SAFETY: fresh memory of this program.
    let mem = unsafe { core::slice::from_raw_parts_mut(mem as *mut u8, MEM) };
    mem.iter_mut().step_by(64).for_each(|b| *b = 1);
    let times = map(0, N * 8, READ_WRITE, 0);
    // SAFETY: as above.
    let times = unsafe { core::slice::from_raw_parts_mut(times as *mut u64, N) };
    let mut x = 12345u64;
    let (start, mut n) = (now_ns(), 0);
    while n < N && now_ns() - start < 1_000_000_000 {
        let t = now_ns();
        for _ in 0..64 {
            x = x.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            x = x.wrapping_add(core::hint::black_box(mem[(x >> 33) as usize % MEM]) as u64);
        }
        times[n] = now_ns() - t;
        n += 1;
    }
    let t = &mut times[..n];
    t.sort_unstable();
    let mut o = Out;
    use core::fmt::Write;
    let _ = writeln!(o, "{}", t[n * 99 / 100]);
}

'''+s[i:]
a="fn main() -> i32 {\n"; assert s.count(a)==1
s=s.replace(a,a+'    if arg(1) == Some(&b"reader"[..]) { reader(); return 0; }\n')
open(p,'w').write(s)
if ARM == '3':
    for q in ('slice','gang'):
        q=r+'/kernel/src/cell/'+q+'.rs'; s=open(q).read(); a='if fault.ends_slice()'
        assert s.count(a)==1; open(q,'w').write(s.replace(a,'if false && fault.ends_slice()'))
if ARM == '2':
    q=r+'/kernel/src/arch/x86_64/cpu.rs'; s=open(q).read(); a='u64::from(traps) << 2'
    assert s.count(a)==1; open(q,'w').write(s.replace(a,'u64::from(traps) & 0'))
