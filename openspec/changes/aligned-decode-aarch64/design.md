# Design

## Context

Both kernel targets are little endian; the AArch64 one
(`aarch64-unknown-none-softfloat`) also enables `+strict-align`, so LLVM
splits every load whose alignment it cannot prove into byte loads. The
hardware would not mind: the kernel runs with `SCTLR_EL1.A` clear and only
on normal memory with the MMU on, which is why the kernel's own `memcpy`
(change `fast-thread-switch-aarch64`) uses unaligned `LDP`/`LDR`. Rust
code cannot ask for an unaligned word load there, though: `read_unaligned`
compiles to bytes too.

The decoders read fields with `u64::from_le_bytes` on eight bytes of a
`&[u8]` (`rhizo_snapshot::u64_at`, `rhizo_cell::elf::u64_at`). On AArch64
each is a bounds check, 8 `LDRB`, 7 `LSL`/`ORR`: about 22 instructions.
A lazy resume decodes the cell's state (8 words), every thread's 107 words
(`Snapshot::threads`), and the first words of each thread again
(`Snapshot::deadlines`); every spawn parses the executable's program
headers (`Image::parse_with`, six fields each).

Measured before the change, in retired instructions under `-icount`
(`cargo xtask bench --icount-only`, x86_64 `qemu-microvm`, AArch64
`qemu-virt`, on `a5cf587`):

| Figure | x86_64 | AArch64 |
|---|---:|---:|
| `cell.resume_insns` | 3,726 | 5,305 |
| `cell.tcp_resume_insns` | 50,392 | 51,707 |
| `cell.spawn_insns` | 9,384 | 7,010 |
| `cell.run_insns` | 60,026 | 73,255 |
| `cell.resume_eager_insns` | 1,070,812 | 1,332,604 |
| `cell.resume_touch_insns` | 1,106,751 | 1,367,716 |

## Decisions

### D1. Copy the record, then read aligned words (safe code)

Tried first, on the toolchain pinned (1.97.0), compiling small functions
for `aarch64-unknown-none-softfloat` at `-O3` and reading the assembly:

- `u64::from_le_bytes` on a `[u8; 8]` from `try_into`, from
  `chunks_exact(8)`, or behind a test that the address is a multiple of 8:
  byte loads in every case. LLVM does not carry the alignment a branch
  proves into the load.
- A loop that writes `from_le_bytes` of each 8-byte chunk into a `[u64]`:
  LLVM recognises a copy and calls `memcpy`. Fast, but it depends on loop
  idiom recognition, and it only fits a run of words with nothing else.
- Copying the record into a `#[repr(align(8))]` buffer, then reading
  fields at constant offsets: one aligned `LDR` per field, since the type
  proves the alignment. But for small records LLVM forwards the copy's
  bytes to the readers and reads the source again, byte by byte (a 56-byte
  header gave the same byte loads as before).

So `rhizo_cell::words::Words<N>` is that buffer, and its constructor
(`Words::new(&[u8; N])`) is `#[inline(never)]` on AArch64: the copy stays a
call the compiler cannot see through, which compiles to a tail call of
`memcpy` (two instructions, then `memcpy`'s unaligned word moves); each
field is then one load. On every other architecture (x86_64, and the host
running the tests) it is `#[inline(always)]`: x86_64 loads unaligned words
natively, and the inlined copy lets LLVM read fields from the source as
before, so x86_64 pays no call. The Rust code is the same on both; only
inlining differs, which cannot change a value.

Every reader is `from_le_bytes` on the same bytes it replaces, so the
values are identical for every input by construction, and the property
tests check it (D3).

No `unsafe`: an aligned reinterpretation (`align_to::<u64>` behind an
alignment check) would save the copy, but safe code already removes about
nine tenths of the cost on AArch64 (below), and the rest is a copy the
kernel's `memcpy` does in word pairs. The stricter reading of the rules
(`unsafe` only where safe code cannot get the gain, and kept out of
library crates where possible) keeps it out. Miri has nothing new to
check.

### D2. Where `Words` lives, and which records go through it

`Words` lives in `rhizo-cell`: both users depend on it (`rhizo-snapshot`
already does), it needs no new crate edge, and it is tested on the host.
A crate of its own for one type would be a speculative abstraction.

Records go through it where a decode reads several fields of one record
on a measured path, and only there:

| Record | Where | Bytes | Fields read |
|---|---|---:|---|
| A thread | `Snapshot::threads` | 856 | all 107 words |
| A thread's head | `Snapshot::deadlines` | 48 | 3 of the first 6 words |
| The state | `Snapshot::state` | 64 | 8 words |
| A page record | `Snapshot::page` (`find`, restores) | 24 | 2 words, 3 bytes |
| A program header | `Image::parse_with` | 48 | 2 `u32`, 4 `u64` |

The program header copies the 48 bytes every entry is read for, not 56:
`p_align` (bytes 48-55) is read only for `PT_LOAD`, so a last header cut
after 48 bytes keeps parsing exactly as before (a 56-byte copy would turn
it into `Truncated`). A header shorter than 48 bytes is `Truncated`, as
the first failing read made it before (all six reads came before any
check). The ELF file header stays as it was: its reads are interleaved
with checks whose errors depend on how much of the file is there, and it
is read once per spawn (two `u64` fields).

Snapshot records keep the slicing that bounds-checked them before: their
size is validated by `from_bytes` or written by `capture`, so a record out
of range is a bug, not an input (the hostile-input tests feed random,
tampered and truncated bytes through `from_bytes`, and they still pass).

### D3. Tests

- `rhizo-cell` `words`: property tests that every `u64` and `u32` field
  of a 48-byte record copied from any offset (0-169) of a random buffer
  (0-159 bytes) equals the byte path at that offset, and that a record not
  wholly in the buffer is refused; the same for an 856-byte record at
  offsets 0-23 (every alignment); a record at the very end read, one byte
  past refused.
- `rhizo-cell` `elf`: `parsing_does_not_depend_on_alignment`: a sample
  executable with random `e_phoff`, `e_phnum`, truncation and trailing
  bytes parses to the same image or error from all eight alignments in
  memory.
- `rhizo-snapshot`: `decodes_as_bytes` compares the state, each thread
  (identifier, clear-tid word, `pc`, `sp`, `tls`, flags, every general and
  FP/SIMD word), the deadlines and every page record with the bytes read
  one at a time; it runs on a rich snapshot and inside the random-bytes
  and tampered-snapshot property tests, next to `restore_safely`.
- In-kernel tests (`cargo xtask test` on both architectures) run the
  AArch64 out-of-line copy through every suspend, resume, load and spawn.

### D4. Left out

- `rhizo-fs`' codec (`Tables::decode_with`) and `rhizo-net`'s socket
  records: neither crate depends on `rhizo-cell`; a resume with the
  default files shares them without decoding, and a `cell.tcp_resume`
  decodes two socket records. A new dependency edge for that is not worth
  it; a later change can move `Words` lower if a measured path needs it.
- `check_threads` (import only, `cell.snapshot_import_insns` is the
  checksum) and the tree section (a few fields, read once).

### D5. Benchmarks

No new metric. After the change (same commands, same machine):

| Figure | x86_64 before | x86_64 after | change | AArch64 before | AArch64 after | change |
|---|---:|---:|---:|---:|---:|---:|
| `cell.resume_insns` | 3,726 | 2,741 | -26.4 % | 5,305 | 2,671 | -49.7 % |
| `cell.tcp_resume_insns` | 50,392 | 47,027 | -6.7 % | 51,707 | 45,481 | -12.0 % |
| `cell.spawn_insns` | 9,384 | 8,289 | -11.7 % | 7,010 | 6,019 | -14.1 % |
| `cell.run_insns` | 60,026 | 58,931 | -1.8 % | 73,255 | 72,264 | -1.4 % |
| `cell.resume_eager_insns` | 1,070,812 | 1,067,842 | -0.3 % | 1,332,604 | 1,328,324 | -0.3 % |
| `cell.resume_touch_insns` | 1,106,751 | 1,104,476 | -0.2 % | 1,367,716 | 1,363,867 | -0.3 % |

Every other figure is within a few instructions of its value before, none
higher. Per step on AArch64: the thread record took `cell.resume_insns`
from 5,305 to 2,896 and the ELF headers `cell.spawn_insns` from 7,010 to
6,019; the state and deadlines took resume to 2,671; the page records
took `cell.tcp_resume_insns` from 46,641 to 45,481. x86_64 gains too: one
bounds check per record instead of one per field.

`bench/baseline.json` takes CI's figures (the instruction-count jobs of
this change's pull request) for the metrics that improve with it, in `ci`
and `ci-arm`; none is raised. The AArch64 CI job does not measure the
resume figures (its `ci-arm` results hold the spawn, run, fork, switch and
workload counts only), so `cell.resume_insns` and
`cell.tcp_resume_insns` on AArch64 are measured locally, as above, and
held by the scenario of spec `snapshots`; gating them in CI is a change to
that job, not to the decoders.
