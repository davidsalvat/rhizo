# `push` asks for the CPU sets first, then how entries share, as 48de1cb does.
f = "crates/rhizo-sched/src/lib.rs"
s = open(f).read()
a = '''        if self.share.by_weight() {
            return self.push_by_weight(cpu, key, entry);
        }
        let cpu = match self.sets {
            Some(_) => self.fit(cpu, key),
            None => cpu,
        };
        self.queue(cpu, key, entry);
'''
assert s.count(a) == 1
s = s.replace(a, '''        let cpu = match self.sets {
            Some(_) if !self.share.by_weight() => self.fit(cpu, key),
            _ => cpu,
        };
        if self.share.by_weight() {
            return self.push_by_weight(cpu, key, entry);
        }
        self.queue(cpu, key, entry);
''')
open(f, "w").write(s)
