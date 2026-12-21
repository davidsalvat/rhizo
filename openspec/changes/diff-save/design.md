# Design: save a suspended cell as a diff of its last save

## Context

- **Suspend.** Since `incremental-suspend`, suspend moves a cell's frames
  into its snapshot as kind-1 references, and resume gives them back
  mapped as they were.
- **Save.** `save` exports the snapshot: `laid_out` writes every
  referenced frame's bytes, so a file is always whole.
- **Deltas.**
  - The host can already diff two whole files by bytes:
    `rhizo_snapshot::delta`, used by `rhizo module`.
  - The kernel resolves a delta only against a published module template
    (`Host::read_snapshot`).
- **Decided by the coordinator** on the proposal (#303):
  - D1 (a), the software clean bit: the fastest option, with no frames
    kept for the base. The first-write fault after `--track` is gated
    by `cell.track_fault_insns`, and nothing changes for cells that
    never ask for `--track`.
  - D3 (a), rebuild on the host: the kernel's load path stays as it is.
  - D5: control protocol version 7 goes to this change (volumes, W10,
    move to 8).

## D1. Knowing a page is unchanged since a save

**Decided by the coordinator: (a).**

After a save, the kernel no longer holds the bytes that went out. It must
know, without comparing, which pages the cell has not written since.

- **(a) A software clean mark, write-protected (recommended).**
  - **What happens.**
    - At a tracked save, every private page of the snapshot is flagged
      clean in its record.
    - Restoring a clean page maps it read-only, with a software bit:
      `CLEAN`, bit 11 on x86_64 and bit 57 on AArch64. Both are free
      today: `COW` and `WX` use bits 9 and 10, and 55 and 56.
    - A write fault on a `CLEAN` entry makes it writable in place and
      clears the bit. A `CLEAN` and `COW` entry copies as today, and the
      copy is not clean.
    - Capture copies the bit into the record's flag.
  - **Cost.**
    - One fault per page first written after a tracked save, with no
      copy and no frame.
    - Nothing for untracked cells.
  - **Hardware boundary (rule 2).** The bits stay behind `EntryFormat`.
    The fault decision is plain data in `rhizo-mm` and is tested on the
    host.
- **(b) Frame identity against a kept base.** This is the sketch in
  `incremental-suspend` D7.
  - The kernel keeps the saved snapshot's frames, and resume maps them
    copy-on-write.
  - A page whose frame is still the kept one is unchanged.
  - **Cost.** A 4 KiB copy and a frame for each page written, held until
    the next save: up to the cell's whole memory twice.
- **(c) Hardware dirty bits.**
  - x86_64 sets D on every write.
  - AArch64 sets it only with FEAT_HAFDBS, which is optional and not
    always exposed by QEMU TCG. AArch64 would need (a) anyway.
  - Two mechanisms, for one architecture's gain.
- **(d) Host byte comparison** (`rhizo_snapshot::delta` on two whole
  files).
  - No kernel change.
  - Every save still sends the whole memory over the network. The file
    is small, but the save takes as long as a whole one.

## D2. The diff save

`save` with the diff flag and a base id:

- **Which pages are copied.**
  - The kernel refuses with `NotTracked` if the cell's last tracked save
    did not have that id. A cell's tracking state is the id of its last
    tracked save, kept with its suspended snapshot.
  - `laid_out` writes a clean page as a BASE record and copies every
    other page.
  - Shared frames that are not clean are copied whole, as today.
- **Ids.**
  - A tracked save, whole or diff, draws a new export id from the
    kernel's ChaCha20 generator.
  - It writes the id in the tree section, then marks every page clean,
    so the next diff is relative to it.
  - A chain therefore always diffs against the previous save, never
    against the first one.
- **What the host does.**
  - It reads `BASE`'s export id from its tree section.
  - It sends that id.
  - On reply, it replaces the id with `BASE`'s digest
    (`tree::add_base`, as `delta` does) and writes the checksum again.

## D3. Loading a diff

**Decided by the coordinator: (a).**

- **(a) On the host (recommended).**
  - `rhizo load` finds each base by digest among the `.snap` files of
    `--base DIR`, or of the diff's directory.
  - It rebuilds the whole file with `Snapshot::resolve` against the
    decoded base (`impl Base for &Snapshot` already copies the pages),
    following the chain.
  - The kernel loads a whole file as today. A load sends the whole
    memory, which is the cost of a load today.
- **(b) In the kernel.**
  - The kernel would resolve bases among its suspended cells' snapshots
    as well as among its modules.
  - That saves the transfer, but only while the base is still in the VM,
    and it needs a digest the kernel cannot compute (no BLAKE2b in the
    kernel).

## D4. Format version 19

- **Tree section.** It gains `export_id: u64` (0 if the save was not
  tracked) and `since: u64` (0 for a whole file). In a file the host
  wrote, `since` is replaced by the base's digest (the v16 field).
- **Page records.** The clean flag is bit 0 of byte 19. It holds only in
  the kernel's snapshots, and `laid_out` writes 0 there.
- **Upgrade.** The step from 18 to 19 adds two zero ids. Upgrades stay
  one step each.

## D5. Control protocol

- `save`'s payload gains `flags: u8` (bit 0 track, bit 1 diff) and
  `since: u64`.
- Its reply `Bytes(len)` gains the export id.
- Version 7, decided by the coordinator. The fields are optional and
  trailing. `encode_as(6)` returns `Error::Version` when any of them is
  set, and the host still speaks version 6 without them.

As built (task 1.3):

- The flags follow `save`'s existing tree flag as a 0 byte, then
  `flags`, then `since` only with the diff bit: a plain `save` keeps its
  bytes, and each request has one encoding (`Request::Save` gains
  `track` and `since: Option<u64>`).
- The reply is a new `Body::Saved { bytes, export_id }` under tag 3:
  version 7 writes the id after the bytes, version 6 drops it.
- `Error::NotTracked` (code 14) refuses a diff whose base is not the
  last tracked save.
- The host speaks 6 and 7 only, as it spoke 5 and 6 (`cef977a`'s
  precedent, decided by the coordinator): version 5 frames are refused
  with `Error::Version`, and the code for it is gone. The cells that
  write kernel-endpoint frames take version 7.
- Until task 2.1 the kernel refuses tracked saves (`Invalid`) and diff
  saves (`NotTracked`: no cell has a tracked save).

## D6. Metrics

**`cargo xtask bench`, both architectures:**
- `cell.save_diff_bytes` (deterministic) and `cell.save_diff_us`
  (timing). `agent_state` with 8 MiB is suspended, saved with tracking,
  resumed, sent one request, suspended and saved as a diff. The figures
  are that diff's file bytes and its kernel time.
- `cell.track_fault_insns` (icount): a first write to a clean page.
- Existing metrics must not move:
  - `cell.resume_*` and `cell.suspend_*` take no tracked cell;
  - the `agent_state` request and `laptop.memory_bytes` are untouched,
    as nothing is tracked by default.

**`cargo xtask compare`.** The "Diff snapshot" rows gain Rhizo's
diff-on-disk size and time, beside the in-kernel diff of
`incremental-suspend`.

**Expected movement** (estimates, to confirm when implemented):
- **Diff file at 128 MiB.** The `agent_state` request reads a word of
  every page and writes a few. The file should be tens of KiB, against
  Firecracker's 1.2 MiB.
- **Diff save time.** It follows the pages written: microseconds, not
  the 128 MiB export.

## As built

Task 1.1:

- **`EntryFormat::is_clean`, not a bit of `flags`.** `flags` is read by
  every walk and every translation, and only the write fault and capture
  need the mark. `leaf` sets it from `PageFlags::CLEAN`, and `with_clean`
  sets or clears it.
- **Every path that rewrites an entry from its flags drops the mark:**
  `protect`, the copies of a 2 MiB page, the private part of a split
  one. A page that is not clean is saved whole, so dropping the mark is
  always safe; it only costs diff size.
- **A clean page shared without the copy-on-write mark** (a fork or a
  clone shares a read-only entry as it is) is copied by its first write,
  as a shared copy-on-write page is: the decision looks at the frame's
  references, not only at the mark.
- **A clean write-or-execute page** is refused by `resolve_write` and
  left to `resolve_write_wx`, so a running page is never made writable
  while executable.

Task 1.2:

- **Version 19, not 20.** The coordinator swapped the two: `diff-save`
  takes 19, its step from 18 (main's version then), and `add-signals`
  takes 20, its step from 19.
- **The tree section's `ids` part** (export id, since; 16 bytes) goes
  between the base digest and the `cpu` part, so the `cpu` part stays the
  section's last 40 bytes. A section names a diff's base by id or by
  digest, never both: `add_base` zeroes `since` as it adds the digest.
- **The cell carries its export id** (`Cell::tracked`), as it carries its
  copy generation: capture writes it, `Snapshot::cell` reads it back, so
  the id survives any number of resumes and suspends, and a fork keeps
  it with the pages it shares.
- **`for_each_lower_leaf` shows a clean page as its cell sees it**,
  writable and `CLEAN`, so capture keeps both, and suspend still passes
  its frame to the snapshot as a writable page's.
- **`Snapshot::export_tracked`** writes the ids, lays the snapshot out
  (with `since`, clean pages as base records), then marks every writable
  page that is not write-or-execute clean. Read-only pages are never
  marked: a clean entry becomes writable on its first write, so a diff
  copies read-only pages (the code) every time.
- **No file holds a clean mark.** Every export clears byte 19, and a
  file with one is refused as before (`BadPage`). A move to another
  domain keeps the marks: it stays in the kernel.
- **The mark is read apart from `Snapshot::page`** (`Snapshot::clean`),
  which every lookup of a lazy resume calls: read there, it cost an
  eager resume 4% more instructions on x86_64; read only for writable
  pages as they are restored, 1.4%.
