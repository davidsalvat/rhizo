import sys
p=sys.argv[1]+'/kernel/src/tests/snapshots.rs'; s=open(p).read()
i=s.index("fn a_file_read_in_parts_leaves_nothing_behind() {"); j=s.index("\n}\n",i)+3
s=s[:i]+r'''fn a_file_read_in_parts_leaves_nothing_behind() {
    use crate::cell::{File, Read, now_ns};
    fn say(text: &str) {
        arch::console::BootConsole.write_bytes(text.as_bytes());
    }
    let mut host = Host::new();
    // Small pages: 1 MiB mappings; then files.
    for kind in ["pages", "files"] {
        let id = match kind {
            "pages" => {
                let id = spawn(&mut host, "ballast", &[b"all", b"40"]);
                while host.output(id) != Some(b"filled\n") {
                    host.step();
                }
                id
            }
            _ => idle_with_large_file(&mut host).0,
        };
        let snapshot = host.suspend(id).expect("live");
        let t = now_ns();
        let file = snapshot.export(&DirectMap, arch::mem::crc32c);
        say(&alloc::format!("LOAD {kind} {} MiB export {} us\n", file.len() >> 20, (now_ns() - t) / 1000));
        drop(snapshot);
        for round in 0..3 {
            for moves in [true, false] {
                let bytes = file.clone();
                let sum = arch::mem::crc32c(&bytes[..bytes.len() - 4]);
                let t0 = now_ns();
                let mut reading = host.start_reading(bytes, sum).expect("whole");
                let start = now_ns() - t0;
                let (mut longest, mut last, mut n) = (0, 0, 0);
                let file = loop {
                    let t = now_ns();
                    if !moves {
                        let crate::cell::Reading::Cell(s, _) = reading else { panic!() };
                        break File::Cell(s);
                    }
                    match reading.on(0) {
                        Ok(Read::Part(r)) => reading = r,
                        Ok(Read::Whole(f)) => { last = now_ns() - t; break f; }
                        Err(e) => panic!("{e:?}"),
                    }
                    longest = longest.max(now_ns() - t);
                    n += 1;
                };
                let read = now_ns() - t0;
                let File::Cell(s) = file else { panic!() };
                let t = now_ns();
                let id = host.resume(s, Resume::Eager, true, true).unwrap_or_else(|_| panic!("resumed"));
                let resume = now_ns() - t;
                say(&alloc::format!("LOAD {kind} round {round} moves {moves}: start {} us, {n} steps, longest {} us, last {} us, read {} us, resume {} us\n",
                    start / 1000, longest / 1000, last / 1000, read / 1000, resume / 1000));
                assert!(host.kill(id));
            }
        }
    }
}
'''+s[j:]
open(p,'w').write(s)
