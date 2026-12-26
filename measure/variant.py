# variant.py TREE VARIANT: base|head[S|F][+PAD]; measuring only
import sys,subprocess
t,v=sys.argv[1:]; v,_,pad=v.partition('+')
def git(*a): subprocess.run(['git','-C',t,*a],check=True)
git('checkout','-q','-f','c5a8ec9' if v=='base' else '69ab783')
if v=='headF': git('checkout','-q','c5a8ec9','--','kernel/src/cell/sched.rs')
if v=='headS':
    p=t+'/kernel/src/cell/slice.rs'; s=open(p).read()
    c='''    if counted {
        live.cpu_ticks = live.cpu_ticks.wrapping_sub(Counter.cycles());
    }
'''
    assert s.count(c)==1; s=s.replace(c,'')
    a='    live.cpus |= 1 << cpu;\n    live.cell.ran = true;\n'; assert s.count(a)==1
    open(p,'w').write(s.replace(a,a+c))
if pad:
    open(t+'/kernel/src/main.rs','a').write('\n#[cfg(target_arch = "x86_64")]\ncore::arch::global_asm!(".pushsection .text.a_pad,\\"ax\\",@progbits", ".skip %s, 0x90", ".popsection");\n'%pad)
