p='kernel/src/cell/tree/admit.rs'; s=open(p).read()
a='    pub(in crate::cell) fn enter_copies('; assert s.count(a)==1
open(p,'w').write(s.replace(a,'    #[inline(always)]\n'+a))
