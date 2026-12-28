# Probe: what the control loop did in the longest time between two runs of
# cells, said at each kill. Of the builds whose transfers are `Work`.
import sys
p='kernel/src/control.rs'; s=open(p).read()
if 'enum Work' not in s: sys.exit(0)
def r(a,b,n=1):
    global s
    assert s.count(a)==n,(s.count(a),a); s=s.replace(a,b)
r('''    let mut fast_until = 0;
    loop {
''','''    let mut fast_until = 0;
    let mut held = Held::default();
    loop {
        held.start();
''')
r('''        server.reap();
        server
            .host
''','''        held.at(0);
        server.reap();
        server
            .host
''')
r('''        let transfer = server.part() | server.go_on();
''','''        held.at(1);
        let was = server.moving.as_ref().map_or(0, Moving::probe);
        let transfer = server.part() | server.go_on();
        held.at(2);
''')
r('''        let now = now_ns();
        if busy || transfer {
''','''        held.at(3);
        let now = now_ns();
        if busy || transfer {
''')
r('''        let mut end = None;
        let (on, stores)''','''        held.at(4);
        held.over(was);
        let mut end = None;
        let (on, stores)''')
r('''        let outcome = request.and_then(|request| self.execute(id, request));
''','''        if matches!(request, Ok(Request::Kill(_))) {
            SAY.store(true, core::sync::atomic::Ordering::Relaxed);
        }
        let outcome = request.and_then(|request| self.execute(id, request));
''')
s+='''
static SAY: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

/// Probe: the three longest passes of the loop, in ns: requests, reaping,
/// the transfer, output, the rest; and what moved.
#[derive(Default)]
struct Held {
    from: u64,
    now: [u64; 5],
    top: [([u64; 5], u32, u64); 3],
    passes: u32,
}

impl Held {
    fn start(&mut self) {
        if SAY.swap(false, core::sync::atomic::Ordering::Relaxed) {
            for (p, work, all) in self.top {
                use core::fmt::Write;
                let _ = writeln!(
                    rhizo_hal::ConsoleWriter(&mut crate::arch::console::BootConsole),
                    "PROBE-K held {} us: asked {} reaped {} moved {} sent {} rest {}; work {work}, passes {}",
                    all / 1000, p[0] / 1000, p[1] / 1000, p[2] / 1000, p[3] / 1000, p[4] / 1000, self.passes
                );
            }
            (self.top, self.passes) = Default::default();
        }
        self.from = now_ns();
    }
    fn at(&mut self, k: usize) {
        let now = now_ns();
        self.now[k] = now - self.from;
        self.from = now;
    }
    fn over(&mut self, work: u32) {
        self.passes += 1;
        let all = self.now.iter().sum();
        if all > self.top[2].2 {
            self.top[2] = (self.now, work, all);
            self.top.sort_unstable_by_key(|t| core::cmp::Reverse(t.2));
        }
    }
}

impl Moving {
    /// 1: a save, 2: another, 3: a load, 4: one refused.
    fn probe(&self) -> u32 {
        match &self.work {
            Work::Save(save) => 10 + save.probe(),
            Work::Whole(..) => 2,
            Work::Load(..) => 3,
            #[allow(unreachable_patterns)]
            _ => 4,
        }
    }
}
'''
open(p,'w').write(s)
p='kernel/src/control/saves.rs'; s=open(p).read()
r('''impl Save {
''','''impl Save {
    pub(super) fn probe(&self) -> u32 {
        match self.stage {
            Stage::Sum => 0,
            Stage::Record(..) => 1,
            Stage::Bytes(_) => 2,
            Stage::Over(_) => 3,
        }
    }

''')
open(p,'w').write(s)
