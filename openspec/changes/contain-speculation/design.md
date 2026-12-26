# Design

## Context

The adversary is a cell that runs its own code, alone or with others of
its domain. What it must not read: the kernel's memory, and any cell of
another domain. A domain is a tenant; leaks inside one are accepted.

Two routes, which need different answers:

- **Cell to kernel.** The kernel speculates while it serves the cell, and
  its direct map holds every domain's memory. Exclusive CPU sets and a
  barrier at the switch do not help. D1, D3, D5 and D6 do.
- **Cell to cell of another domain**, on one CPU (D4) or on two threads
  of one core (D7).

## What our guest sees

What counts is what a hypervisor shows Rhizo, not what the CPU has nor what
the host's Linux says of itself. Read on the CI runners, which are VMs, by
the runner's own `CPUID`, by what its KVM offers, and by our kernel under
each VMM:

| CPU | Runner's own `CPUID` | Our guest | Kernel predictions kept from cells |
|---|---|---|---|
| Xeon 6975P-C | Enhanced IBRS, IBPB, STIBP, `BHI_DIS_S` | The same, but no `BHI_DIS_S` under QEMU 8.2.2 (`-cpu max` and `host`); shown under QEMU 10.2.1, Firecracker and Cloud Hypervisor | Yes |
| Xeon 8573C | No IBRS, no IBPB | The same | **No** |
| EPYC 7763, 9V74, 9V45 | No IBRS, no IBPB, no AutoIBRS | The same | **No** |
| Xeon 6973P-C, 8370C | Not read; no IBRS reached our guest, and on the first the runner's KVM offers none | No IBRS, no IBPB | **No** |

**Who hides it: the cloud's hypervisor, not `rhizo up`.** The bits are
missing from the runner's own `CPUID` before any VMM of ours runs (its
Linux says `Hypervisor detected: Microsoft Hyper-V`, and falls back to
retpolines). `rhizo up` passes no template to Firecracker or Cloud
Hypervisor, and `-cpu max` to QEMU (`host` on AArch64 with KVM), which is
all that KVM offers and that QEMU knows by name. The one bit a VMM of ours
hid is `BHI_DIS_S`, by an old QEMU. Not seen, since no runner has it: whether
each VMM passes AutoIBRS on an AMD host that shows it.

**Can the host protect a cell's kernel from the cell?** In principle, and
we cannot rely on it. Intel keeps four predictor modes apart, guest user and
guest supervisor among them; with enhanced IBRS and the bit at 1 a less
privileged mode does not choose the targets of a more privileged one. On
AMD, most guests run under the OR of the host's `SPEC_CTRL` and their own.
So a host that leaves the bit set while the guest runs protects the guest's
kernel too. But a guest from which the feature is hidden can neither read
nor set it, and nothing says that hypervisors leave it set. The kernel
therefore says "not visible to this kernel", never "protected" nor "open".

## Decisions

### D1. Mode bits once per CPU (P1)

At bring-up, each x86_64 CPU turns on, where CPUID and
`IA32_ARCH_CAPABILITIES` offer it: enhanced IBRS (`SPEC_CTRL` bit 0),
`BHI_DIS_S` (bit 10), STIBP (bit 1), and on AMD AutoIBRS (`EFER` bit 21).
None is written again. Which bits a CPU gets is a pure function of the
values read, in `rhizo-core`, tested on the host with the values of real
CPUs; the kernel only reads registers and writes the answer.

AArch64 needs no bit: CSV2 keeps predictions apart by exception level and
address-space tag by itself. Each CPU writes `PMUSERENR_EL0 = 0`, whose
reset value is unknown (KVM's happens to be 0).

- *Legacy IBRS*, without the enhanced form, has to be written on every
  entry: lost, a register write per system call on CPUs of 2018 and
  before. They are reported.
- *Retpolines*, where the CPU offers none of the above: lost, with the
  figures in D8.

### D2. What is missing is said, twice (P1, P2)

**The kernel** prints one line at start when a protection it wants is
missing, naming each, as it does for Meltdown. A CPU that has them all
prints nothing, so boot pays nothing.

**What it says when predictions are not kept apart**: that no such
protection is *visible to this kernel*, that a cell may then steer what the
kernel speculates on, and that tenants who do not trust each other need a VM
each. Nothing in software closes it (D8). What stays in place there:

- The barrier between domains (D4), *if* IBPB is visible. On the runners
  above that lack IBRS it is not, so nothing flushes predictions there.
- KPTI where Meltdown needs it. It does not help here: the kernel's own
  speculation runs on the kernel's tables.
- Masked indices (D3) and, where the CPU has it, supervisor execution
  prevention. They make a leak harder, not impossible.

A leak would need all of: predictor entries trained in the cell that a
kernel indirect branch then uses; code already in the kernel that, entered
there, reads through a register the cell influences; and a trace in a cache
that the cell can time. No exploit is written, so how hard that is here is
**not known**.

**`rhizo up` repeats the kernel's line.** Today it reaches only the VM's
console, in a file nobody opens. `rhizo up` prints it as a warning with what
to do: another VMM, a newer QEMU (10.2.1 is the one tested, not a minimum)
or a CPU model that shows the bit.

*No cell can forge it.* The background server takes the line only from the
console bytes that came before the kernel's hello, on the same serial line,
when no cell exists. It never looks at later text nor reads the console file
again, and hands the line to `rhizo up` in the state file. On the terminal
it goes through the same filter as any text of the VM.

*`--production` warns and does not refuse*, and the warning goes to the
audit log both ways. The host's findings are things its owner can change;
most cloud machines hide these bits and their owner cannot change that. A
refusal would teach people to leave `--production` out, and lose its other
checks. An option that refuses comes when somebody asks for one.

- *A request of the control protocol for it*: lost. A version for one line
  that the console holds already.

**The host** knows more: microcode, SMT, page merging, swap. `rhizo up`
reads these from `/sys` and `/proc` before it starts the VM, in a file of
its own (`cli/src/hostcheck.rs`), a function from a root directory to a
list of findings, so tests give it a made-up tree.

| Check | Read | With `--production` |
|---|---|---|
| A line that says `Vulnerable` | `cpu/vulnerabilities/*` (old microcode and VMScape among them) | Refuse |
| SMT on, vCPUs not pinned one per core | `cpu/smt/active` | Refuse |
| Pages merged | `/sys/kernel/mm/ksm/run` is 1 | Refuse |
| Swap in use | `/proc/swaps` | Refuse |
| No ECC memory reported | `/sys/devices/system/edac/mc` | Warn |
| A file that cannot be read | any but ECC's | Refuse: unknown is not safe |

Without `--production` every finding is a warning and the VM starts. Both
ways the findings go to the audit log, as a record the host makes.

- *Refusing by default*: lost. A laptop would need a flag to try Rhizo,
  and people learn to type it.
- *An override inside `--production`*: lost. Leaving the flag out is the
  override, and the log says so.
- *Checking from the guest*: lost. A VMM may hide bits, and the guest sees
  neither SMT nor page merging.

QEMU offers guest memory for merging unless told otherwise, so it gets
`mem-merge=off` always. Firecracker does not offer it, and Cloud
Hypervisor only on request (`mergeable=on`).

### D3. One type for numbers a cell chooses (P4)

`rhizo-hal` gets `masked(index, len)`: the index if it is below `len`, 0
otherwise, computed without a branch, so a mispredicted check reads entry
0 of the cell's own table and never past it. On x86_64 a compare and a
subtract with borrow; on AArch64 the same followed by `CSDB`. It is written
in assembly: the compiler may turn plain Rust back into a branch.

The tables that take a cell's number (descriptors, and any other the task
finds) get it through one lookup function each, so there is no second path.

An address a cell gives is a number too: its bits index the page tables
the kernel walks for it, and on x86_64 the upper half of the top table is
the kernel's. Where the kernel copies to or from a cell, `lower_half`
clears the bits above the cell's half after the check, in the same way.

- *`lfence` after the check*: 4 to 48 cycles. Lost to 3 or 4 instructions.
- *Masking every index in the kernel*: lost. Only indices a cell chooses,
  that can reach past a table, are the attack.

### D4. A barrier when a CPU changes domain (P3)

Each CPU remembers the domain whose cell ran there last. Where the
scheduler hands a CPU its next cell, and at no other place, one compare
decides. Same domain: nothing. Another: a cold function issues IBPB, fills
the return stack, and runs `VERW` where the CPU needs it (D5), then
remembers the new domain.

- The compare is at the start of `run_slice` and of `join_gang`, the only
  two ways a CPU starts to run a cell, before anything of the cell is
  mapped. It reads `cell.domain`, which the tree already keeps current: at
  spawn, resume, re-parenting and promotion, and a fork copies it. So
  `cell.fork_insns` does not move.
- The domain compared is the cell's as it enters. A host operation that
  moves a cell takes it off its CPUs first, so no CPU runs it on under its
  old number; a CPU that remembers the old one sees another when the cell
  comes back.
- Domain identifiers come from the counter cells get theirs from and are
  not used again, so a new domain cannot pass for the last one.
- Idling does not forget the domain: coming back to it costs nothing.
- A CPU without a barrier does not compare: it reads one flag. Without
  that, every change of domain there would pay 12 instructions more for
  nothing. The tests always compare, so the rule is checked on any CPU.
- The kernel's own work between two cells needs no barrier. No cell
  chooses what the kernel trains, so it cannot use it to steer another
  cell. What a cell trained is kept from the kernel by D1 and D6, not by
  this barrier. So host work between two cells of one domain is no change
  of domain either.
- Threads of one cell that join on another CPU go through the same
  compare.
- The return stack is filled after IBPB because not every CPU's IBPB
  empties it. 32 entries is what [mainline Linux](https://github.com/torvalds/linux/blob/master/arch/x86/include/asm/nospec-branch.h)
  counts as all of them; no vendor figure per CPU was found. Where IBPB is
  not offered there is no fill either: it would close returns alone.

**AArch64** has no barrier to issue from EL1. With CSV2, predictions are
separated by address-space tag, which each cell has of its own. What is
left: a tag given to a new cell after its last holder ended, and cells
without a tag when all are taken. Without CSV2 the boot says so (D2).

- *At every switch*: lost, cells of one domain are one tenant.
- *On every system call*: 29 to 239 % in the published measurements. Lost.
- *Only when the next cell asks for it*, as Linux's default: lost. A
  tenant should not have to know.

**Cost**, published: IBPB 340 cycles (Cascade Lake), 836 to 2,455 (Ice
Lake), 738 to 1,306 (Zen 2 to 4), 4,500 to 8,800 (older). A slice is
10 ms, so a CPU shared by busy domains loses at most 0.05 %. A pair of
domains that wake each other all the time pays it every time.

### D5. Buffers cleared on the way back (P5)

`VERW` with a memory operand, before every return to a cell and before
`HLT`, on CPUs that leak their buffers.

**Which.** Intel with MDS (no `MDS_NO`), TAA (TSX without `TAA_NO`) or
register file sampling (`RFDS_CLEAR`, or a model of Intel's table without
`RFDS_NO`); not for MMIO stale data alone, as no cell reaches device memory
(below). AMD's list for TSA:
family 19h, and family 1Ah models 00h to 4Fh and 60h to 7Fh, unless the CPU
reports the `_NO` bits. The EPYC 9V45 (family 1Ah, model 02h) is in it; the
runner's Linux says `Not affected`. We follow AMD.

**Where.** A cell is entered at one place, `rhizo_enter_cell`, which ends in
`SYSRETQ` or `IRETQ`, with KPTI and without:

| Back to a cell after | Through |
|---|---|
| A system call | `SYSRETQ` |
| A fault, an interrupt, a switch, the first start | `IRETQ` |
| An NMI or a machine check taken in a cell | Neither: they come to the kernel's loop as faults do and end the cell |
| Any of them taken in the kernel | Neither: the kernel stops, or the interrupt ends an idle `HLT` |

`VERW` runs after the cell's registers are loaded, on a selector in the
per-CPU data, which KPTI maps, right before `SWAPGS`. It changes only `ZF`,
and both returns load the flags after it. The two idle loops run it before
`HLT`, under the same flag.

**How it is chosen.** One word of flags is read where KPTI's was. When it
is 0 the way back to a cell is the one from before, to the instruction. CPUs
that need more have entries of their own: KPTI, clearing, or both. An idle
CPU tests the same word before it halts: the only instructions this costs a
CPU that needs none.

**Affected, but clearing hidden.** On every AMD runner the bit that says the
microcode clears is not shown. The kernel says
so and does not clear. `rhizo up` repeats it as in D2, in plain words: which
problem the CPU has, that the hypervisor does not show the clearing, that a
cell could read what another cell or the kernel left in the CPU's buffers,
and the option. `rhizo up --clear-buffers` forces it: the host's choice, at
boot (`clear-buffers` on the kernel's command line), for the whole VM, which
no cell sees or changes. The kernel then says that it clears, not that the
clearing is missing. Its help says that
its effect cannot be confirmed there, and the cost per call below.

**Cost** of a bare system call, ns, forced on under nested KVM:

| CPU | Today | With `VERW` |
|---|---|---|
| Xeon 6975P-C, 6973P-C | 69 | 77 |
| Xeon 8573C | 89 | 98 |
| EPYC 7763 | 61 | 280 |
| EPYC 9V45 | 50 | 254 |
| EPYC 9V74 | 52 | 247 |
| Xeon 8370C (not affected, below) | Per call not timed; `VERW` alone 450 to 464 ticks | |

No affected Intel CPU is timed: no runner has been one, and `VERW` may cost
more there. No Xeon here is affected as far as cells go, and none needs it.
The 8370C's Linux reports MMIO stale data, but it shows `MDS_NO` and
`TAA_NO`, and there Intel asks for `VERW` "only for MMIO-capable attackers"
([Processor MMIO Stale Data](https://www.intel.com/content/www/us/en/developer/articles/technical/software-security-guidance/technical-documentation/processor-mmio-stale-data-vulnerabilities.html)),
so the kernel does not report it. *This rests on a condition: no cell
reaches device memory.* A cell given a device of its own breaks it (D10).
On the EPYCs `VERW` adds 20 to 30 times what it adds on those Xeons, so
their microcode *probably* clears: an inference, not a statement of AMD's.

- *Clearing only after a list of calls that touch secrets*: **dropped**, not
  postponed. A call off the list may still load another cell's data
  speculatively, so the list would be our argument against AMD's plain
  advice, and that takes a need somebody measured.
- *Forcing it by default when hidden*: lost. It costs four to five times the
  bare call and, main against forced on three machines (one EPYC 9V74, two
  9V45), 7 to 12% on CPython's warm run, 1 to 5% on MicroPython's and 13 to
  25% on `agent_fork`, for an effect nothing in the VM can confirm. That is
  the operator's choice, as long as `rhizo up` says in clear words what stays
  open, names the option and says what it costs.

CI cannot show that the instruction clears anything on real hardware. The
tests force the word and count clearings on each kind of return.

### D6. Branch history cleared on entry (P6)

- **x86_64: not written now.** Intel asks for the software sequence where
  IBRS is in use and `BHI_DIS_S` is not there; where IBRS is not enumerated
  it expects no further action. No runner is such a machine but the 6975P-C
  under an old QEMU, whose answer is a newer one: `BHI_DIS_S` cost nothing
  measurable there. **It stays an open task**, for a person's own Ice Lake or
  Cascade Lake, which offers its guest IBRS without the mode bit. What it
  would cost, ns per bare system call:

  | CPU | Today | Short sequence | Long sequence |
  |---|---|---|---|
  | Xeon 6975P-C, 6973P-C | 69 | 87 | 132 |
  | Xeon 8573C | 89 | 113 | 169 |
  | EPYC 7763 | 61 | 89 | 135 |
  | EPYC 9V45 | 50 | 62 | 89 |

  The short one is for CPUs before Alder Lake, the long one from Alder Lake
  and Sapphire Rapids on. The EPYCs are timed for scale only.
- **AArch64**, on cores without ECBHB: `CLRBHB` where the CPU has it, else
  Arm's loop, whose length is by core: 24 on Neoverse N1, 32 on N2 and V1,
  132 on V2. Cortex-A73 and A75 need a firmware call and are reported.
  Separate vectors, chosen at boot. An unknown core gets the longest loop.
  *As built:* each CPU chooses for itself (cores of one machine may differ),
  the loop's length is read from its per-CPU data, and the clearing runs
  before the first branch that a cell's history could steer. Cortex-A65,
  A65AE and Neoverse E1 need the firmware too, and are reported with the
  other two. QEMU's emulated `max` is told by its identifier (implementer
  0, which no hardware has) and gets no loop: it runs nothing
  speculatively, and the instruction counts stay as they are.
  The loop ends in `SB` where the CPU has it (`ID_AA64ISAR1_EL1.SB`), else in
  `DSB` and `ISB`, as Arm's paper says. The difference is the cell's: `DSB`
  waits for every store it left pending, and `DSB NSH` as long as `DSB SY`.
  **CI cannot time the kernel's entry**: its AArch64 runners have no KVM.
  The loop runs in user space too, and there, on four of their Neoverse N2
  machines, 32 turns added this (medians, ns; the stores miss the cache):

  | Stores pending | Ended with `SB` | With `DSB SY`, `ISB` | With `DSB NSH`, `ISB` |
  |---|---|---|---|
  | 0 | 15 | 25 | 25 |
  | 8 | 48 | 187 | 186 |
  | 24 | 120 | 260 | 261 |
  | 48 | 219 | 374 | 375 |

  **On a machine of unlike cores, pin the VM's CPUs to cores of one kind.**
  Each virtual CPU chooses once, from the core it starts on; one that the
  host moves to a core of another kind later keeps the first one's sequence,
  which may be too short there, or missing. Taking the strictest choice of
  all the VM's CPUs would not cover it: the host may move one to a core none
  of them started on, and the sequences have no single strictest one.

### D7. CPU sets on whole cores (P7)

An exclusive CPU set separates hardware only if each vCPU has a core of
its own. The state `rhizo up` writes says whether vCPUs are pinned.
`run --cpus` and `reparent --cpus` warn when they are not, and refuse
under `--production`. `--pin` learns Firecracker's thread names
(`fc_vcpu <n>`), has QEMU name its own (`debug-threads=on`: without it
they have no name to find, and `--pin` failed there), and starts Cloud Hypervisor with `core_scheduling=vcpu`:
the host's scheduler then never puts two of its vCPUs on one core, whatever
their affinity, if its kernel has core scheduling. The check is at the one
place where `rhizo` sends a request, so no command can miss it.

- *Refusing always*: lost. The set still removes the scheduler's channel,
  and the CI machines have fewer cores than vCPUs.

### D8. Fewer indirect branches (P8)

Without IBRS every indirect branch of the kernel is one a cell may train.
Counted in the release control kernel:

| | x86_64 | AArch64 |
|---|---|---|
| In the image | 2,816 | 799 |
| Reached while serving a cell, by direct calls only | 1,123 | 464 |
| The same, and functions whose address that code takes | 2,456 | 487 |

System calls, faults and interrupts reach nearly the same ones (910, 996 and
1,099 by direct calls on x86_64): there is no small entry to protect alone.
On x86_64 the 1,123 are 754 calls to five library functions (`memcpy` and
its like) by way of the global offset table, 273 calls through `dyn`, and 96
jump tables.

**Kept: generics for `Sockets`, `Pager` and `FilePages`** in `rhizo-abi`.
The kernel's calls use one implementation of each, and most of the 273 look
like theirs. A pull request of its own, with gated counts, image size and
reachable branches before and after, once `rhizo-abi` is quiet. It makes
fewer targets; it does **not** close the gap.
*As built:* one trait, `Kernel`, names the types of the four things the
kernel lends a call, so the signatures of the system calls keep their six
parameters. Reached from a cell by direct calls only, in the release control
kernel: 1,128 before and 981 after on x86_64 (of these, pointers in a
register or in memory: 445 and 239), 452 and 70 on AArch64. The code grows
by 8 KiB on each.

**Lost, with what was measured** so that nobody has to again:

- *Retpolines* (`-C target-feature=+retpoline`, Rust 1.97.0). They leave 4
  to 8 reachable branches, all in the prebuilt `core` and `alloc`. Against
  today's kernel, with jump tables off as well, 3 rounds on each machine
  (jobs in brackets):

  | | EPYC 9V45 (3) | EPYC 9V74 (1) | Xeon 8573C (1) | Xeon 6975P-C (3) |
  |---|---|---|---|---|
  | `loopback_rtt` | +26 to +35 % | +15 % | +29 % | +30 to +34 % |
  | `spawn` | +3 to +10 % | +9 % | +24 % | +22 to +23 % |
  | `tcp_resume` | +9 to +15 % | +10 % | +6 % | +11 to +12 % |
  | `pipe_rtt` | -1 to +5 % | +1 % | +9 % | +7 % |
  | Bare system call, `switch` | -4 to +2 % | 0 to +1 % | -6 to -1 % | -1 to 0 % |

  `rustc` calls the flag unknown, unstable and possibly unsound, and
  announces that the form with a thunk of our own, which a kernel could
  choose at boot, becomes a hard error. Returns are not covered, and there
  are over 2,000: on Skylake-generation CPUs and AMD's Zen to Zen 2 they can
  be steered too. Intel advises enhanced IBRS wherever it exists.
  **Looked at again if `rustc` gives a stable form.**
- *`-C jump-tables=no`*: stable, takes 92 of the 96, and no timing moved.
  But `switch_insns` rises 3.5 % on x86_64 (847 to 877), over its gate, for
  a part of the problem. Lost.
- *Direct calls to the library functions*: no supported way. `lld` turns
  `call *f@GOTPCREL(%rip)` into a direct call only for the relocation
  `R_X86_64_GOTPCRELX`; stable `rustc` emits the older
  `R_X86_64_GOTPCREL`, and the switch, `-Z relax-elf-relocations`, is
  nightly only. LLVM's own switch, `-C llvm-args=-x86-relax-relocations`, is
  accepted and changes nothing. The prebuilt `core`, `alloc` and
  `compiler_builtins` carry only the older form too (749, 264 and 1,619
  relocations). `-C relro-level=off` changes nothing under fat LTO, where
  the prebuilt `core` decides. Rewriting the linked binary works and was
  timed at no gain; lost, a patched kernel is not what the compiler checked.

### D9. How it is measured

- **Instruction counts** gate the compare of D4 and the mask of D3. They
  see a barrier as one instruction, so they say nothing of its price.
- **`cell.switch_ns`** is not redefined. Its two cells are two roots,
  hence two domains, and its rise is the barrier. It is reported in the
  pull request and the baseline moves only as an explicit decision.
- **`cell.switch_same_domain_ns`**, new: the same two cells in one domain.
- **`cell.switch_barrier_ns`**, new: the first with the barrier forced on
  minus forced off, so the price shows on every machine.
- **The rule itself** is tested by counting barriers, not by timing:
  the count is the same with and without the hardware's support.

- **A change to the entry, exit or switch path brings its time on real
  machines before it merges**, beside its instruction count.

What CI can say, with no machine of our own:

| | Figure |
|---|---|
| Instruction counts, both architectures | Yes, exact |
| x86_64 timings on the CPU models the runners have (*What our guest sees*) | Yes, one model per run, under nested KVM: a barrier that exits to the outer hypervisor reads too high |
| x86_64 on bare-metal KVM; older Intel (`VERW`, software history clearing); SMT siblings | **Unknown** |
| AArch64 cycles (the runners have no KVM) | **Unknown**; counts only |
| Whether an attack works before and fails after | **Not tested**: no exploit is written |

### D10. What stays open

| | Why | Advice |
|---|---|---|
| The direct map holds every domain (P9) | Taking other domains' pages out costs page-table work on every frame given and freed, on the paths `cell.fork_insns` and `cell.resume_insns` gate | Noted, not planned |
| Speculation bugs not published yet, and those the kernel trains against itself | Nothing to turn on | One VM per tenant (P10) |
| A cell training the kernel's indirect branches where IBRS is not visible (D2, D8) | No software answer worth its cost on a stable compiler | A VMM or CPU model that shows it; else one VM per tenant (P10) |
| MMIO stale data, once a cell reaches device memory (D5): a device given to a cell, or accelerator memory mapped into one | Today no cell does, so CPUs with only this problem are neither cleared nor reported | Whoever adds it counts these CPUs as leaking first (`leaks_buffers`) |
| Tenants hostile to each other | One kernel is shared | One `rhizo up` per tenant (P10); a host each for the highest value |
| Rowhammer | It is the memory. An unprivileged program can do it, DDR5 and ECC included | ECC with tested modules, faster refresh, no page merging, no neighbours |
| Last-level cache, memory bus | Shared by design | Pinned sets, or a machine each |

## Risks / Trade-offs

- **A hypervisor may trap the register writes of D1.** They happen once
  per CPU. A guest that uses `SPEC_CTRL` also makes each VM exit save and
  restore it: `cell.*` timings before and after are part of that task.
- **STIBP slows CPUs whose cores run two threads.** The guest cannot see
  whether they do. Measured where a runner has it; if it costs, only the
  CPUs that ask for it always on keep it.
- **IBPB is incomplete on some CPUs without recent microcode** (ITS,
  Branch Privilege Injection, Inception). The host check of D2 is what
  catches this; the guest cannot.
- **The index mask hides a bug as entry 0.** The architectural check stays
  in front of it, so an index out of range still answers `EBADF`.

## Sources

[Linux, Spectre](https://www.kernel.org/doc/html/latest/admin-guide/hw-vuln/spectre.html) ·
[Linux, MDS](https://www.kernel.org/doc/html/latest/admin-guide/hw-vuln/mds.html) ·
[AMD, TSA](https://www.amd.com/content/dam/amd/en/documents/resources/bulletin/technical-guidance-for-mitigating-transient-scheduler-attacks.pdf) ·
[AMD, branch type confusion](https://www.amd.com/content/dam/amd/en/documents/resources/technical-guidance-for-mitigating-branch-type-confusion.pdf) (returns on Zen to Zen 2) ·
AMD64 Architecture Programmer's Manual, volume 2 (`SPEC_CTRL` in guests) ·
[Intel, IBRS](https://www.intel.com/content/www/us/en/developer/articles/technical/software-security-guidance/technical-documentation/indirect-branch-restricted-speculation.html) ·
[Intel, predictor modes](https://www.intel.com/content/www/us/en/developer/articles/technical/software-security-guidance/technical-documentation/speculative-execution-side-channel-mitigations.html) ·
[Intel, BHI](https://www.intel.com/content/www/us/en/developer/articles/technical/software-security-guidance/technical-documentation/branch-history-injection.html) ·
[Intel, retpoline](https://www.intel.com/content/www/us/en/developer/articles/technical/software-security-guidance/technical-documentation/retpoline-branch-target-injection-mitigation.html) ·
[Intel, return stack underflow](https://www.intel.com/content/www/us/en/developer/articles/technical/software-security-guidance/advisory-guidance/return-stack-buffer-underflow.html) ·
[Intel, IBPB](https://www.intel.com/content/www/us/en/developer/articles/technical/software-security-guidance/technical-documentation/indirect-branch-predictor-barrier.html) ·
[Arm, Spectre-BHB](https://documentation-service.arm.com/static/6582fe1db52744113be61756) ·
[native BHI](https://www.vusec.net/projects/native-bhi/) ·
[Inception](https://comsec.ethz.ch/research/microarch/inception/) (IBPB on Zen) ·
[mitigation costs by CPU](https://vm-web.pdos.csail.mit.edu/papers/behrensj-phd-thesis.pdf) (tables 2.4 to 2.8) ·
[Phoenix](https://comsec.ethz.ch/research/dram/phoenix/) (Rowhammer on DDR5) ·
[Firecracker, production host](https://github.com/firecracker-microvm/firecracker/blob/main/docs/prod-host-setup.md).
Read for facts; no code is copied from any of them.
