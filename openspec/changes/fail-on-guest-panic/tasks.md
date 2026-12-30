# Tasks

- [x] 1.1 A panic or exception in a skipped step's console fails `bench`; verify `a_panic_of_the_guest_is_a_failure`
- [x] 1.2 With a kernel made to panic in its cell benchmarks, `cargo xtask bench --icount-only` exits with a code other than 0, with and without `--check`, and writes its results; with main's `xtask` it exits with 0 both times
