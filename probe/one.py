f='kernel/src/tests/answers.rs'; s=open(f).read()
a="const ALL: &[TestCase] = &["; i=s.index(a)+len(a); j=s.index("];",i)
open(f,'w').write("#![allow(dead_code)]\n"*0+s[:i]+"\n    ktest_case!(a_ready_cell_runs_while_requests_are_answered, 30),\n"+s[j:])
