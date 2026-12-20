# Tasks

## 0. Design

- [x] 0.1 Measure where an idle cell's memory goes on both architectures (D1) and survey the levers (D2); proposal, design and delta specs; verify `openspec validate park-idle-cells --strict`

## 1. Page list (library, no hotspot)

- [x] 1.1 `rhizo-mm`: take a cell's own half into a sorted list of leaf entries (freeing its own tables, dropping shared ones) and install a list back, sharing a frozen template's tables (D3); verify `cargo test -p rhizo-mm park` (properties: a page table parked and unparked maps the same frames with the same flags; every frame's references are unchanged; no table leaks)

## 2. Kernel (hotspots `Live`, `Host`, scheduler: after W3, D6)

- [ ] 2.1 `Host::park`, unpark on pick, suspend from the parked form (D3, D4); verify the in-kernel `a_parked_cell_wakes_on_its_deadline`, `a_parked_cell_wakes_on_its_socket` and `a_parked_cell_suspends_and_resumes` on both architectures
- [ ] 2.2 Parking under memory pressure, furthest deadline first (D4); verify the in-kernel `pressure_parks_waiting_cells_before_refusing` on both architectures

## 3. Benchmarks

- [ ] 3.1 `cell.parked_bytes`, `cell.unpark_us` and `density.oom_parked_cells` (D7), with their baselines; verify `cargo xtask bench --check` on both architectures meets the targets
