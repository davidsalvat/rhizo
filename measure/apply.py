# Throwaway: shows the SEEN lines of steps that pass; with `area`, runs the collusion tests only.
import sys
exec(open(sys.argv[1]).read())
def ed(p,a,b):
    s=open(p).read(); assert s.count(a)==1,(p,s.count(a)); open(p,'w').write(s.replace(a,b))
ed('xtask/src/lib.rs','                if verdict.is_err() && quiet {\n','''                for l in run.output.lines().filter(|l| l.starts_with("SEEN ")) {
                    report::text(&format!("{} {l}", self.name));
                }
                if verdict.is_err() && quiet {
''')
if 'area' in sys.argv:
    p='kernel/src/tests.rs'; s=open(p).read(); i=s.index('const AREAS: &[&[TestCase]] = &['); j=s.index('];',i)
    open(p,'w').write('#![allow(dead_code)]\n'*0+s[:i]+'const AREAS: &[&[TestCase]] = &[\n    collusion::ALL,\n'+s[j:])
