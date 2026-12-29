# place.sh TREE VARIANT
set -e; cd "$1"; v=$2; ld=kernel/linker.ld
one() { test "$(grep -cF "$1" "$2")" = 1 || { echo "anchor: $1"; exit 1; }; }
case $v in
  ?o*) one '*(.text .text.*)' $ld
    case $v in ?o1*) g='*se*';; ?o2*) g='*fr*';; ?o3*) g='*st*';; ?o4*) g='*4cell*';; ?o5*) g='*re*';; ?o6*) g='*ta*';; esac
    sed -i "s/\*(\.text \.text\.\*)/*(.text.$g) *(.text .text.*)/" $ld;;
esac
case $v in
  ?o?) ;;
  *page) one '__text_end = .;' $ld; sed -i 's/__text_end = \.;/. = . + 4096; __text_end = .;/' $ld;;
  *16|*32|*48) one '__text_start = .;' $ld; sed -i "s/__text_start = \.;/__text_start = .; . = . + ${v: -2};/" $ld;;
  *touch) python3 - <<'P'
p='kernel/src/cell/bench/profile.rs'; s=open(p).read()
a='''    use core::fmt::Write;
    cost::start(cost::ALL);
    #[cfg(feature = "sampling")]
'''
assert s.count(a)==1
s=s.replace(a,'''    use core::fmt::Write;
    let (start, end) = crate::arch::boot::layout::kernel_phys();
    for page in (start..end).step_by(4096) {
        core::hint::black_box(rhizo_hal::PhysicalMemory::read_u64(&crate::memory::DirectMap, page));
    }
    cost::start(cost::ALL);
    #[cfg(feature = "sampling")]
''')
open(p,'w').write(s)
P
  ;;
  *fun) python3 - <<'P'
p='.cargo/config.toml'; s=open(p).read(); a='[target.x86_64-unknown-none]\n# The kernel is loaded at a fixed physical address by the hypervisor.\nrustflags = ["-C", "relocation-model=static"'
assert s.count(a)==1; open(p,'w').write(s.replace(a,a+', "-C", "llvm-args=--align-all-functions=6"'))
P
  ;;
esac
python3 - <<'P'
p='xtask/src/bench.rs'; s=open(p).read()
a='''            let before = skipped.len();
            crate::workloads::dataset(opts, &mut metrics, &mut skipped)?;
'''
assert s.count(a)==1
open(p,'w').write(s.replace(a,'''            let before = skipped.len();
            if std::env::var_os("PLACE_BREAKDOWN").is_some() {
                crate::profile::measure(opts, &mut metrics, &mut skipped)?;
            }
'''))
P
