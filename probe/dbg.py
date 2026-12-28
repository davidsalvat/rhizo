import sys
v=sys.argv[1]; p='kernel/src/arch/x86_64/cpu.rs'; s=open(p).read()
D='        asm!("mov dr7, {}", in(reg) 0u64, options(nomem, nostack, preserves_flags));\n'; M='        wrmsr(DEBUGCTL, 0);\n'
assert s.count(D)==1 and s.count(M)==1
if v=='nodr7': s=s.replace(D,'')
if v=='nodbg': s=s.replace(M,'').replace('const DEBUGCTL: u32 = 0x1d9;\n','')
if v=='cond':
    s=s.replace(D,'''        let dr7: u64;
        asm!("mov {}, dr7", out(reg) dr7, options(nomem, nostack, preserves_flags));
        if dr7 & 0xff != 0 {
            asm!("mov dr7, {}", in(reg) 0u64, options(nomem, nostack, preserves_flags));
        }
''').replace(M,'        if rdmsr(DEBUGCTL) != 0 {\n            wrmsr(DEBUGCTL, 0);\n        }\n')
open(p,'w').write(s)
