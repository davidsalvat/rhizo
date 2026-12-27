"""Edits the kernel to one part of a change: a, b or c (run in the checkout)."""
import re, subprocess, sys
part = sys.argv[1]
LIVE, HOST = 'kernel/src/cell/live.rs', 'kernel/src/cell/host.rs'
TAIL = 'cpu_ticks clean cpus last peak tag shares echo random io_woken host_wake hold'
PARENT = ('cell demand fs frames ready deadlines output parked abi ' + TAIL).split()
CHANGED = ('cell output pad demand fs frames ready deadlines parked abi ' + TAIL).split()

def edit(path, old, new, count=1):
    s = open(path).read()
    assert s.count(old) == count, (path, old, s.count(old))
    open(path, 'w').write(s.replace(old, new))

def order(names):
    s = open(LIVE).read()
    head = 'pub(super) struct Live {\n'
    i = s.index(head); j = s.index('\n}\n', i)
    fields, cur = {}, ''
    for l in s[i + len(head):j + 1].splitlines(True):
        cur += l
        m = re.match(r'    pub\(super\) (\w+):', l)
        if m:
            fields[m[1]], cur = cur, ''
    assert not cur.strip() and sorted(fields) == sorted(names), set(fields) ^ set(names)
    k = s.rindex('\n', 0, i) + 1
    open(LIVE, 'w').write(s[:k] + '#[repr(C)]\n' + head + ''.join(fields[n] for n in names) + s[j + 1:])

if part == 'a':
    edit(LIVE, '    pub(super) output: Option<Vec<u8>>,\n',
         '    pub(super) output: Option<Vec<u8>>,\n    #[allow(dead_code)]\n    pub(super) pad: u64,\n')
    edit(HOST, 'output: output.then(Vec::new),', 'output: output.then(Vec::new), pad: 0,')
    order(CHANGED)
elif part == 'b':
    order(PARENT)
elif part == 'c':
    edit(HOST, '    pub output: Vec<u8>,\n', '    pub output: Vec<u8>,\n    #[allow(dead_code)]\n    pub lost: u64,\n')
    edit('kernel/src/cell/sched.rs', '            output: live.output.unwrap_or_default(),\n',
         '            output: live.output.unwrap_or_default(),\n            lost: 0,\n')
    edit('kernel/src/cell/tree.rs', 'output: Vec::new(),\n', 'output: Vec::new(),\n lost: 0,\n', 2)
