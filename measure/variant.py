# variant.py TREE VARIANT: base|head[S|F][+PAD]; measuring only
import sys,subprocess
t,v=sys.argv[1:]; v,_,pad=v.partition('+')
def git(*a): subprocess.run(['git','-C',t,*a],check=True)
git('checkout','-q','-f','c5a8ec9' if v=='base' else '69ab783')
p=t+'/kernel/src/cell/slice.rs'; s=open(p).read()
def r(a,b):
    global s
    assert s.count(a)==1,(v,a); s=s.replace(a,b)
C="""    if counted {
        live.cpu_ticks = live.cpu_ticks.wrapping_sub(Counter.cycles());
    }
"""
P1="        let start = Counter.cycles();\n        match park"
P2="""        if live.cell.quota.cpu_ns != u64::MAX {
            let ticks = Counter.cycles().wrapping_sub(start);
            live.cpu_ticks = live.cpu_ticks.wrapping_add(ticks);
        }
"""
N="""        let back = match live.cell.quota.cpu_ns {
            u64::MAX => Back::File,
            _ => check_cpu_quota(&mut live, Back::File),
        };
        give_back(shared, cpu, live, back);
        return;
"""
B="    barrier::before(cpu, live.cell.domain);\n"
o=v[4:]
if 'S' in o:
    r(C,''); a='    live.cpus |= 1 << cpu;\n    live.cell.ran = true;\n'; r(a,a+C)
if 'P' in o: r(P1,"        match park"); r(P2,'')
if 'N' in o: r(N,"        give_back(shared, cpu, live, Back::File);\n        return;\n")
if 'C' in o: # both rare paths out of line
    r(P1,"        let start = Counter.cycles();\n        match park")
    r(P2,"        parked_time(&mut live, start);\n"); r(N,"        nothing_due(shared, cpu, live);\n        return;\n")
    s+="""
#[cold]
#[inline(never)]
fn parked_time(live: &mut Live, start: u64) {
"""+P2+"""}

#[cold]
#[inline(never)]
fn nothing_due(shared: &Global<Shared>, cpu: usize, mut live: Box<Live>) {
"""+N.replace("        return;\n","")+"""}
"""
if 'K' in o: r(B,B+"    let mut frame = [0u64; 2];\n    core::hint::black_box(&mut frame);\n")
open(p,'w').write(s)
