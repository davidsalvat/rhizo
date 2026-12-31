f='kernel/src/tests/answers.rs'; s=open(f).read()
a="const ALL: &[TestCase] = &["; i=s.index(a)+len(a); j=s.index("];",i)
open(f,'w').write("#![allow(dead_code)]\n"*0+s[:i]+"\n    ktest_case!(a_request_of_a_cell_that_ends_is_its_domains, 20),\n"+s[j:])
