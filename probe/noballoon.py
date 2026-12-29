# noballoon.py TREE: no VM gets a balloon, so no kernel reports memory.
import sys,re
p=sys.argv[1]+'/xtask/src/vmm.rs'; s=open(p).read()
def one(a,b):
    global s
    assert s.count(a)==1,(s.count(a),a); s=s.replace(a,b)
one('fn qemu_balloon(cmd: &mut Command, vmm: Vmm, opts: &RunOptions) {\n','fn qemu_balloon(cmd: &mut Command, vmm: Vmm, opts: &RunOptions) {\n    if std::hint::black_box(true) {\n        return;\n    }\n')
one('let balloon = if opts.network && ','let balloon = if std::hint::black_box(false) && opts.network && ')
one('                cmd.args(["--balloon", "size=0,free_page_reporting=on"]);\n','')
open(p,'w').write(s)
