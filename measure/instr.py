# Throwaway: count what the senders do while the receiver probes, on the test as it is on main.
p='kernel/src/tests/collusion.rs'
s=open(p).read()
def r(x,y):
    global s
    assert s.count(x)==1,x
    s=s.replace(x,y)
r('''    assert!(host.wake(receiver));
    host.run(|h| {
        h.finished(receiver).is_some() && children.iter().all(|&c| h.finished(c).is_some())
    });
''','''    // [cpu_ns at the last look, cpu_ns and slices inside the probe], the
    // receiver last.
    let watched: Vec<u32> = senders.iter().copied().chain([receiver]).collect();
    let mut seen: Vec<(u64, u64, u32)> = watched
        .iter()
        .map(|&c| (host.cpu_ns(c).unwrap_or(0), 0, 0))
        .collect();
    let (mut began, mut looks) = (0, 0);
    assert!(host.wake(receiver));
    let woken = crate::cell::now_ns();
    host.run(|h| {
        looks += 1;
        for (i, &c) in watched.iter().enumerate() {
            let at = h.cpu_ns(c).unwrap_or(0);
            if at > seen[i].0 {
                seen[i].1 += at - seen[i].0;
                seen[i].2 += 1;
                seen[i].0 = at;
            }
        }
        if began == 0 && h.output(receiver).is_some_and(|o| o.len() > 6) {
            began = crate::cell::now_ns();
        }
        h.finished(receiver).is_some() && children.iter().all(|&c| h.finished(c).is_some())
    });
    if beside {
        let now = crate::cell::now_ns();
        let mut line = alloc::format!(
            "\\nSEEN probe {} ms after the wake {} ms, {looks} looks, dots {}; receiver ended cpu {} us;",
            (now - began.max(woken)) / 1_000_000,
            (began.max(woken) - woken) / 1_000_000,
            said(host, &senders) - dots,
            host.finished(receiver).map_or(0, |f| f.cpu_ns) / 1000,
        );
        for (c, s) in watched.iter().zip(&seen) {
            line += &alloc::format!(" cell {c}: {} us in {} slices;", s.1 / 1000, s.2);
        }
        line += "\\n";
        rhizo_hal::Console::write_bytes(&mut arch::console::BootConsole, line.as_bytes());
    }
''')
a=s.index("        // The senders went on working while the receiver probed.")
b=s.index("        for id in senders.into_iter().rev() {")
s=s[:a]+s[b:]
r("    for _ in 0..2 {\n        let mut host = Host::new();\n        let beside","    for _ in 0..6 {\n        let mut host = Host::new();\n        let beside")
open(p,'w').write(s)
s=open(p).read()
s=s.replace("        ..Quota::DEFAULT\n","        cpu_ns: 1 << 52,\n        ..Quota::DEFAULT\n",1).replace("cpu_ns: u64::MAX","cpu_ns: 1 << 50",1)
open(p,'w').write(s)
