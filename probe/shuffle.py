# shuffle.py TREE SEED: the kernel's functions in another order.
import sys
p=sys.argv[1]+'/kernel/build.rs'; s=open(p).read(); assert s.count('fn main() {')==1
open(p,'w').write(s.replace('fn main() {','fn main() {\n    println!("cargo:rustc-link-arg-bins=--shuffle-sections=.text.*='+sys.argv[2]+'");'))
