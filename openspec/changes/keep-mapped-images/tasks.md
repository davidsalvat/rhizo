# Tasks

The in-kernel tests of 1.2 are first run without the change, and fail with
`NoMemory`; the pull request shows both results.

## 1. Kernel

- [x] 1.1 `rhizo-mm`: `PageTable::shared_and_own`; `rhizo-cell`: `Images::pop_spare`, and `insert` with it (D1, D2); verify `cargo test -p rhizo-mm fork_` and `cargo test -p rhizo-cell images`, the case of cells that unmap all but one page among them
- [ ] 1.2 `kernel/src/cell/image.rs`: `spare` decides what is dropped and replaced (D1, D2); verify the in-kernel `a_mapped_image_stays_public_short_of_memory`, `a_mapped_image_stays_public_as_others_load` and `kept_images_give_way_to_cells` with `cargo xtask test --only ktest` on both architectures
- [ ] 1.3 Failed allocations look again only once an executable may go (D3): `Images::take_spare`, `Refs::dropped`; verify `cargo test -p rhizo-cell images` and that the in-kernel tests of 1.2 find the executable dropped once its cells ended
- [ ] 1.4 No gated instruction count beyond its threshold on either architecture (CI)
