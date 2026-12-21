# Design

Reserved by the coordinator:

- snapshot format version 18. It was reserved for `incremental-suspend`'s
  on-disk diff before; the coordinator moved that one to version 20.
- no control protocol version: the profile is a trailing field of
  version 6.

## D1. What a profile is

A profile has a **name** and the **feature words** a cell may see. It
lives in `rhizo-cell` (`cpu.rs`), as plain data with host tests.

- **Name.** `host` or `baseline`.
- **Feature words.** Eight `u32` words, each with a fixed meaning per
  architecture:

  | Word | x86_64 | AArch64 |
  |---|---|---|
  | 0 | `CPUID.1:ECX` | `AT_HWCAP` bits 0-31 |
  | 1 | `CPUID.1:EDX` | `AT_HWCAP` bits 32-63 |
  | 2 | `CPUID.7.0:EBX` | `AT_HWCAP2` bits 0-31 |
  | 3 | `CPUID.7.0:ECX` | `AT_HWCAP2` bits 32-63 |
  | 4 | `CPUID.7.0:EDX` | zero |
  | 5 | `CPUID.7.1:EAX` | zero |
  | 6 | `CPUID.8000_0001:ECX` | zero |
  | 7 | `CPUID.8000_0001:EDX` | zero |

- **Instruction-set bits.** Only bits named in a table per
  architecture count. Each entry gives a word, a bit and the name Linux
  prints in `/proc/cpuinfo` (`sse4_2`, `avx512f`, `sha_ni`, `atomics`...).
  Status bits are left out: `OSXSAVE`, the hypervisor bit, x2APIC, and
  the TSC deadline timer. They pass through unchanged, and no check
  reads them. The table is the instruction-set mask and gives the error
  messages their names.
- **The features a cell sees.**
  - `None`: everything the host has. This is a fresh cell of the `host`
    profile.
  - `Some(words)`: those words and no more.
  - Resolving a profile against a host gives `None` whenever it hides
    nothing there. So the common case stays free (D3).
- **Baselines.**
  - x86_64: the x86-64-v2 level of the psABI. That is `fpu`, `tsc`,
    `cx8`, `cmov`, `mmx`, `fxsr`, `sse`, `sse2`, `syscall`, `lm`,
    `pni` (SSE3), `ssse3`, `cx16`, `sse4_1`, `sse4_2`, `popcnt` and
    `lahf_lm`.
    - v2 and not v3: cells cannot use AVX today, since the kernel does
      not set `CR4.OSXSAVE`.
    - v2 is what every x86_64 machine a VMM runs on has.
  - AArch64: `fp`, `asimd` and `cpuid` (Armv8.0-A with the ID
    registers readable). This is exactly what `AT_HWCAP` carries today.
    The baseline also hides the CPU's identity: `MIDR_EL1` and
    `REVIDR_EL1` read as zero ("implementer 0: reserved for software").
    glibc's string functions and OpenBLAS pick their code by `MIDR_EL1`.
    Under `baseline`, a template made on one machine therefore takes the
    same paths on every machine.
  - Why identity is hidden on AArch64 only: on x86_64 programs choose by
    feature bits, which the profile already masks.

## D2. Where it lives: per cell, inherited

- `Cell::cpu: Profile`, two bytes: the name and the place of its feature
  set in `Views`, a table the kernel keeps with each set once
  (`kernel/src/cell/cpu.rs`). Place 0 is "everything the host has". The
  default (`Cell::new`) is `host`, place 0.
  - Why not the words inline: every fork and spawn copies a `Cell`. 32
    more bytes cost the AArch64 `-icount` gate 2 to 4% on
    `cell.fork_insns` and `cell.spawn_from_template_insns` (#301). In two
    bytes `Cell` keeps its size.
  - What a profile shows (`Seen`: name and `Option<Features>`) is read
    from the table only where it is needed: at an ID register or `CPUID`
    trap, at capture and at resume.
- `run` sets a root's profile before it first runs. That is a new
  `Host::set_cpu_profile` in `kernel/src/cell/cpu.rs`, alongside
  `give_modules`.
- Every cell made from another gets that cell's profile. A fork and a
  template copy copy the whole `Cell` already. A child made from a
  program (`children.rs`) gets its parent's, in one line. So a root's
  profile reaches its whole domain, and a template carries its profile
  to every copy.
- A child cannot choose another profile. Nothing in the cell request
  names one, so there is no widening to check and `rhizo-cap` does not
  change.
- Moving a cell to another parent keeps its profile. The profile is
  what the program has already seen, not a policy.

## D3. Enforcement

### AArch64

- `AT_HWCAP` is the profile's, intersected with what the kernel gives.
  Today both profiles give FP, Advanced SIMD and `HWCAP_CPUID`, the
  fixed value `Machine::hwcap`. So `start_at` does not change, and the
  host features on AArch64 are that value.
  - If the kernel ever gives more, the auxiliary vector must come from
    the profile. A host test pins this: the AArch64 baseline equals
    `Machine::hwcap`, and the host's features are no more than it.
- `UserFault::emulate` takes what the profile shows, as a closure called
  only once the fault is an ID register read (or, on x86_64, a `CPUID`),
  so other faults (write-or-execute flips) never read the table. Under `baseline`, `MIDR_EL1`
  and `REVIDR_EL1` read as zero. Everything else is as before.
- Cost: nothing on the cell entry path. The profile is read only on an
  ID register trap.

### x86_64

- Cells run `CPUID` directly.
- A cell whose features are `Some` runs with CPUID faulting
  (`MSR_MISC_FEATURES_ENABLES` bit 0). Its `CPUID` raises `#GP(0)`. The
  kernel recognises `0F A2` at the faulting address and runs `CPUID`
  for the cell's leaf and subleaf. It masks the instruction-set bits of
  the words above with the cell's features (`rhizo_cell::cpu::cpuid`)
  and steps over the instruction.
- `user::cpu_view(hide)` turns faulting on for a cell that hides
  features, before its slice's entry loop (`slice.rs`, `gang.rs`). It
  writes the MSR only when the state changes (per-CPU flag, as
  `fp_trap` does for `CR0.TS`). For any other cell it is one compare of
  the cell's profile byte (`cmpb`, `je`): `cell.switch` pays 2
  instructions.
  - Faulting stays on after such a cell. When a later cell's `CPUID`
    faults (`#GP(0)` at `0F A2`, which only faulting left on gives a
    cell with a `None` profile), the kernel answers it in full and
    turns faulting off on that CPU. One trap, once, and only where a
    hiding cell ran.
  - A global flag tested on every slice cost 3 instructions, and a
    per-CPU compare 6 (`cell.switch` 868 to 874).
- Whether the CPU can fault on `CPUID` is read once at boot:
  `MSR_PLATFORM_INFO` bit 31.
  - KVM gives it to every guest, so Firecracker, Cloud Hypervisor and
    QEMU with KVM have it.
  - QEMU's emulation (TCG) does not: the MSR reads as 0.
  - The MSR exists under both, the only places Rhizo runs. Reading it
    on bare AMD hardware, where it does not exist, would fault. That is
    not a target.
- A cell that would need faulting on a CPU without it is refused, at
  `run` and at resume and load, with "this CPU cannot hide CPUID
  features from cells". It never runs seeing more than its profile.

## D4. The snapshot: format version 18

The tree section, which is always last, gains a fixed part at its end,
after the base digest:

```text
cpu      (version 18) profile u8 (0 host, 1 baseline), recorded u8 (0:
         unrecorded, the host's whatever it has; 1: the words below),
         6 zero bytes, feature words [u32; 8]                (40 bytes)
```

- **Capture.** Capture writes the cell's profile with its features
  resolved. `None` becomes this host's features, so a snapshot always
  says what its cell may have seen. The kernel resolves it right after
  `Snapshot::capture`, with `Snapshot::set_cpu`, in the two places that
  call `record_tree` (`kernel/src/cell/snapshot.rs`). It rewrites the
  last 40 bytes in place. `ROOM` grows by 40 bytes, so `set_tree` still
  rewrites in place.
- **Decoding** refuses:
  - a profile byte other than 0 or 1;
  - a recorded byte other than 0 or 1;
  - non-zero reserved bytes;
  - unrecorded with non-zero words.

  Each has one encoding.
- **Upgrade from 17 to 18.** One step, like the others. It appends the
  40 bytes "host, unrecorded" to the tree section and adds 40 to its
  length. The tree section is last, so nothing else moves.
  - "Unrecorded" is the safest value that keeps every saved file
    loadable. A version-17 cell saw the CPU of the host that took it,
    which no file says.
  - It loads as a fresh `host` cell: as before this change.
  - Its next capture records the features of the host it then runs on.
- **`cell.snapshot_bytes`** grows by 40 bytes, a deterministic change
  far below its 1% threshold.

## D5. The check at resume and load

`rhizo_cell::cpu::Profile::loaded(name, recorded, host)` gives:

- an unrecorded profile: `host`, unresolved;
- recorded words the host has: for `host`, everything this host has
  (`None`), as for a cell started here, so a `host` cell taken on a
  smaller CPU never needs CPUID faulting; for `baseline`, the recorded
  words (`None` when they hide nothing here);
- otherwise the missing words: `Err(missing)`.

The kernel's `Host::restore` refuses a snapshot whose profile cannot be
kept. That covers resume, load, template loads, transfers and bundles,
since they all restore through it. It also covers a profile that needs
CPUID faulting the CPU lacks. Nothing is made. The control kernel checks
first, to say why:

- `load` replies `BadSnapshot` with `cpu profile <name> needs <names>,
  which this CPU lacks`, or with the faulting message;
- `resume` replies `Failed` with the same text.

These are existing error codes with their message, so the protocol does
not change.

A cell resumed in the kernel that suspended it always passes: same host,
same features.

## D6. Control plane

`Run` gains `cpu_profile: CpuProfile` (`Host`, the default, or
`Baseline`). It shares the trailing byte that today is the builder flag
(written only when set, value 1). That byte becomes a flags byte:

- bit 0: builder;
- bits 1-2: profile (0 host, 1 baseline; 2 and 3 are malformed);
- the other bits: zero.

It is written only when non-zero, so:

- a builder `run` keeps its exact bytes;
- a `run` without either keeps its bytes;
- a version-5 `run` is unchanged.

`encode_as(5)` returns `Error::Version` when the profile is not `host`,
as it does for the builder flag. A zero byte stays malformed, so the
encoding stays unique.

- `rhizo run --cpu-profile host|baseline` (default `host`).
- `rhizo ps` does not change. The profile shows in `rhizo save`'s file
  and in a refusal.

## D7. Tests

- **Host** (`rhizo-cell`):
  - every baseline is within the instruction-set table;
  - resolving, `loaded` and the missing names;
  - `cpuid` masks only instruction-set bits of the eight words and
    passes every other leaf and bit through.
- **Host** (`rhizo-snapshot`):
  - round trip of the `cpu` part;
  - each refused encoding;
  - the 17 to 18 upgrade, on a captured file and a file with a base;
  - `set_cpu` in place.
- **Host** (`rhizo-control`): the flags byte in version 6 for every
  combination, `Version` in version 5, malformed values.
- **In-kernel**, on both architectures (`kernel/src/tests/cpu.rs`), with
  the `cpuview` cell, which prints what it sees of the CPU:
  - AArch64: under `host` it reads its CPU's `MIDR_EL1`; under
    `baseline`, zero. `AT_HWCAP` is the same under both.
  - x86_64: under `baseline`, where the CPU has CPUID faulting, the
    words are the host's masked to x86-64-v2, and status bits pass
    through. Where it has none (QEMU TCG), `run` is refused with the
    message. The test says which branch ran.
  - A snapshot whose recorded words name a feature this host lacks is
    refused at load with the missing names, and nothing is left behind.
  - A `baseline` cell keeps its profile across suspend, resume, fork
    and a template copy, and in a child it spawns.
- **Control** step: `rhizo run --cpu-profile baseline` works where it
  applies and is refused clearly where it does not.

## D8. What this does not do

- No named CPU models (Skylake, Neoverse-N1). Two profiles cover the
  need, "this host" and "any host". More names can be added later as
  more baselines in the table.
- No masking of `CPUID` leaves other than the four above. Leaf 0xD (the
  XSAVE sizes) is left alone, as cells cannot use XSAVE state beyond
  SSE.
- No change to what `host` cells see. Today's cells, benchmarks and
  instruction counts are unchanged.
