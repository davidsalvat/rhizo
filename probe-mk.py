import sys
r,v=sys.argv[1:]
s=open(r+'/kernel/src/tests/smp.rs').read(); t=s[s.index("ALL: &"):]; t=t[:t.index("];")]
names=[l.strip() for l in t.split('\n') if 'ktest_case!' in l]
n=[i for i,l in enumerate(names) if 'a_cut_unmapping' in l or 'long_calls_and' in l]
q=r+'/kernel/src/tests/smp.rs'; z=open(q).read(); a='    assert!(host.kill(id), "it ended'
if a in z: open(q,'w').write(z.replace(a,'    arch::console::BootConsole.write_bytes(alloc::format!("{asks} requests, {cut} between two parts\\n").as_bytes());\n'+a))
p=r+'/kernel/src/tests.rs'; s=open(p).read(); i=s.index("    boot::ALL,\n"); j=s.index("    prof::ALL,\n")+len("    prof::ALL,\n")
open(p,'w').write(s[:i]+''.join("    smp::ALL.split_at(%d).0.split_at(%d).1,\n"%(k+1,k) for k in n[::-1])+s[j:])
if v=='trace':
    p=r+'/kernel/src/tests/smp.rs'; s=open(p).read(); a='        cut += u32::from(h.in_a_cut_call(id));\n'; assert s.count(a)==1
    open(p,'w').write(s.replace(a,a+'''        if asks.is_multiple_of(200) {
            let line = alloc::format!("trace {asks} requests {cut} between two, {} ms\\n", now_ns() / 1_000_000);
            arch::console::BootConsole.write_bytes(line.as_bytes());
        }
'''))
    p=r+'/cells/src/bin/torn.rs'; s=open(p).read(); a='        whole += u32::from(parts != 0);\n'; assert s.count(a)==1
    open(p,'w').write(s.replace(a,a+'        print(b"round "); print_number(round);\n'))
if v=='noopen':
    p=r+'/crates/rhizo-abi/src/lib.rs'; s=open(p).read(); a="            cell.threads.open = cell.threads.current().tid;\n"; assert s.count(a)==1
    open(p,'w').write(s.replace(a,""))
    pass
if v in('green','base'):
    p=r+'/kernel/src/tests/smp.rs'; s=open(p).read(); i=s.index("        \"getrandom\",\n        \"mmap\""); j=s.index("    ];\n",i)
    open(p,'w').write(s[:i]+"        \"munmap-small\",\n"*3+s[j:])
