import re
p='kernel/src/cell/bench/cells.rs'; s=open(p).read()
a=s.index('pub(super) fn suspend_resume()'); k='    let mut out = [0u64; 8];\n'; i=s.index(k,a)
line='''    {
        use core::fmt::Write;
        let mut console = crate::arch::console::BootConsole;
        let mut w = rhizo_hal::ConsoleWriter(&mut console);
        let _ = write!(w, "rhizo-sus");
        for (i, ns) in samples[0].iter().enumerate() {
            let _ = write!(w, " s{i}={ns}");
        }
        let _ = writeln!(w);
    }
'''
open(p,'w').write(s[:i]+line+s[i:])
