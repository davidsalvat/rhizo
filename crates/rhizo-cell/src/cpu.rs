//! CPU profiles (change `add-cpu-profile`): what a cell may learn of the
//! CPU, kept with the cell so that its snapshots load only where the CPU
//! has everything the cell may have seen.
//!
//! A profile is a name and the eight feature words a cell sees (design
//! D1), whose meaning depends on the architecture:
//!
//! | Word | x86_64 | AArch64 |
//! |---|---|---|
//! | 0 | `CPUID.1:ECX` | `AT_HWCAP` bits 0-31 |
//! | 1 | `CPUID.1:EDX` | `AT_HWCAP` bits 32-63 |
//! | 2 | `CPUID.7.0:EBX` | `AT_HWCAP2` bits 0-31 |
//! | 3 | `CPUID.7.0:ECX` | `AT_HWCAP2` bits 32-63 |
//! | 4 | `CPUID.7.0:EDX` | zero |
//! | 5 | `CPUID.7.1:EAX` | zero |
//! | 6 | `CPUID.8000_0001:ECX` | zero |
//! | 7 | `CPUID.8000_0001:EDX` | zero |
//!
//! Only the instruction-set bits each architecture's table names count;
//! every other bit (`OSXSAVE`, the hypervisor bit...) is the CPU's.

use crate::elf::Machine;
use core::fmt;

/// Feature words of a profile.
pub const WORDS: usize = 8;

/// Feature words, one bit per capability (see the module's table).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Features(pub [u32; WORDS]);

impl Features {
    pub const NONE: Self = Self([0; WORDS]);

    /// The bits of both.
    pub fn and(self, other: Self) -> Self {
        Self(core::array::from_fn(|i| self.0[i] & other.0[i]))
    }

    /// The bits of `self` that `other` lacks.
    pub fn without(self, other: Self) -> Self {
        Self(core::array::from_fn(|i| self.0[i] & !other.0[i]))
    }

    pub fn is_empty(self) -> bool {
        self == Self::NONE
    }

    /// The features of an `AT_HWCAP` and `AT_HWCAP2` pair (AArch64).
    pub fn of_hwcap(hwcap: u64, hwcap2: u64) -> Self {
        let mut w = [0; WORDS];
        w[0] = hwcap as u32;
        w[1] = (hwcap >> 32) as u32;
        w[2] = hwcap2 as u32;
        w[3] = (hwcap2 >> 32) as u32;
        Self(w)
    }

    /// The instruction-set features of an x86_64 CPU whose `CPUID`
    /// `cpuid(leaf, subleaf)` answers (`[EAX, EBX, ECX, EDX]`): leaves 7
    /// and `0x8000_0001` and subleaf 1 of leaf 7 only where the CPU
    /// reports them.
    pub fn of_cpuid(mut cpuid: impl FnMut(u32, u32) -> [u32; 4]) -> Self {
        let max = cpuid(0, 0)[0];
        let ext = cpuid(0x8000_0000, 0)[0];
        let mut w = [0; WORDS];
        for (i, &(leaf, sub, reg)) in X86_WORDS.iter().enumerate() {
            let present = match leaf {
                7 if sub == 1 => max >= 7 && cpuid(7, 0)[0] >= 1,
                0x8000_0001 => ext >= leaf,
                _ => max >= leaf,
            };
            if present {
                w[i] = cpuid(leaf, sub)[reg];
            }
        }
        Self(w).and(isa(Machine::X86_64))
    }

    /// The names of its bits, as Linux prints them in `/proc/cpuinfo`
    /// (`word<N>.<bit>` for a bit no table names).
    pub fn names(self, machine: Machine) -> Names {
        Names(self, machine)
    }
}

/// [`Features::names`], comma separated.
#[derive(Debug)]
pub struct Names(Features, Machine);

impl fmt::Display for Names {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let table = table(self.1);
        let mut first = true;
        for (w, &word) in self.0.0.iter().enumerate() {
            for bit in (0..32).filter(|b| word & (1 << b) != 0) {
                if !first {
                    f.write_str(", ")?;
                }
                first = false;
                match table.iter().find(|e| e.0 as usize == w && e.1 == bit) {
                    Some(e) => f.write_str(e.2)?,
                    None => write!(f, "word{w}.{bit}")?,
                }
            }
        }
        Ok(())
    }
}

/// A profile's name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[repr(u8)]
pub enum Name {
    /// Everything the host has (the default).
    #[default]
    Host = 0,
    /// The host's features within the architecture's fixed baseline.
    Baseline = 1,
}

impl Name {
    pub fn as_str(self) -> &'static str {
        match self {
            Name::Host => "host",
            Name::Baseline => "baseline",
        }
    }

    pub fn parse(s: &[u8]) -> Option<Self> {
        match s {
            b"host" => Some(Name::Host),
            b"baseline" => Some(Name::Baseline),
            _ => None,
        }
    }

    pub fn from_u8(b: u8) -> Option<Self> {
        match b {
            0 => Some(Name::Host),
            1 => Some(Name::Baseline),
            _ => None,
        }
    }

    /// The most a profile of this name shows on `machine`.
    pub fn bound(self, machine: Machine) -> Features {
        match self {
            Name::Host => isa(machine),
            Name::Baseline => baseline(machine),
        }
    }
}

/// A cell's CPU profile as the cell keeps it (design D1 and D2): two
/// bytes, its name and which of the kernel's feature sets ([`Views`]) it
/// sees, so that copying a cell copies no feature words.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Profile {
    pub name: Name,
    /// Its feature set's place in [`Views`], from 1; 0: everything the
    /// host has.
    pub view: u8,
}

impl Profile {
    /// A fresh cell's: everything the host has.
    pub const HOST: Self = Self {
        name: Name::Host,
        view: 0,
    };

    /// Whether it hides features the host has: on x86_64, its `CPUID`
    /// must fault.
    pub fn hides(&self) -> bool {
        self.view != 0
    }

    /// Whether the CPU's identity is hidden (`MIDR_EL1` and `REVIDR_EL1`
    /// read as zero on AArch64).
    pub fn hides_identity(&self) -> bool {
        self.name == Name::Baseline
    }
}

/// What a profile shows a cell: its name and features, `None` for
/// everything the host has.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Seen {
    pub name: Name,
    pub features: Option<Features>,
}

impl Seen {
    /// The profile `name` on a host with features `host` (instruction-set
    /// bits only) of `machine`: `None` for its features when it hides
    /// nothing there.
    pub fn resolve(name: Name, machine: Machine, host: Features) -> Self {
        Self {
            name,
            features: hidden(name.bound(machine).and(host), host),
        }
    }

    /// The features a snapshot records: what the cell may have seen on a
    /// host with features `host`.
    pub fn recorded(&self, host: Features) -> Features {
        self.features.unwrap_or(host)
    }

    /// What a cell loaded on a host with features `host` sees, from a
    /// snapshot recording `name` and `recorded` (`None`: unrecorded, a
    /// file upgraded from version 17, which loads as a fresh cell), or the
    /// features the host lacks (design D5). A `host` cell then sees all
    /// this host has, as it would have had it started here; any other
    /// profile, no more than it saw.
    pub fn loaded(
        name: Name,
        recorded: Option<Features>,
        host: Features,
    ) -> Result<Self, Features> {
        let Some(seen) = recorded else {
            return Ok(Self {
                name,
                features: None,
            });
        };
        let missing = seen.without(host);
        match missing.is_empty() {
            true => Ok(Self {
                name,
                features: match name {
                    Name::Host => None,
                    Name::Baseline => hidden(seen, host),
                },
            }),
            false => Err(missing),
        }
    }

    /// Whether the CPU's identity is hidden.
    pub fn hides_identity(&self) -> bool {
        self.name == Name::Baseline
    }
}

/// The most feature sets [`Views`] holds.
pub const MAX_VIEWS: usize = 255;

/// The feature sets cells see, each kept once (design D2): a [`Profile`]
/// names one by its place. Few ever exist: the baseline on this host, and
/// one per distinct set loaded snapshots recorded.
#[derive(Debug, Default)]
pub struct Views(alloc::vec::Vec<Features>);

impl Views {
    pub const fn new() -> Self {
        Self(alloc::vec::Vec::new())
    }

    /// The profile that shows `seen`, its feature set added if new;
    /// `None` when the table is full.
    pub fn profile(&mut self, seen: Seen) -> Option<Profile> {
        let Some(f) = seen.features else {
            return Some(Profile {
                name: seen.name,
                view: 0,
            });
        };
        let at = match self.0.iter().position(|&v| v == f) {
            Some(at) => at,
            None if self.0.len() < MAX_VIEWS => {
                self.0.push(f);
                self.0.len() - 1
            }
            None => return None,
        };
        Some(Profile {
            name: seen.name,
            view: at as u8 + 1,
        })
    }

    /// What `profile` shows.
    pub fn seen(&self, profile: Profile) -> Seen {
        Seen {
            name: profile.name,
            features: match profile.view {
                0 => None,
                v => self.0.get(v as usize - 1).copied(),
            },
        }
    }
}

/// `seen`, or `None` when it is everything the host has.
fn hidden(seen: Features, host: Features) -> Option<Features> {
    (!host.without(seen).is_empty()).then_some(seen)
}

/// Why a profile cannot be kept on a host lacking `missing`.
#[derive(Debug)]
pub struct Needs {
    pub name: Name,
    pub missing: Features,
    pub machine: Machine,
}

impl fmt::Display for Needs {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "cpu profile {} needs {}, which this CPU lacks",
            self.name.as_str(),
            self.missing.names(self.machine)
        )
    }
}

/// Why a profile that hides features cannot run on a CPU without CPUID
/// faulting.
pub const CANNOT_HIDE: &str = "this CPU cannot hide CPUID features from cells";

/// The `CPUID` leaves of the x86_64 words: leaf, subleaf, register
/// (0 `EAX`, 1 `EBX`, 2 `ECX`, 3 `EDX`).
const X86_WORDS: [(u32, u32, usize); WORDS] = [
    (1, 0, 2),
    (1, 0, 3),
    (7, 0, 1),
    (7, 0, 2),
    (7, 0, 3),
    (7, 1, 0),
    (0x8000_0001, 0, 2),
    (0x8000_0001, 0, 3),
];

/// What a cell whose profile shows `seen` reads from `CPUID` leaf `leaf`
/// and subleaf `sub`, where the CPU answers `out` (`[EAX, EBX, ECX,
/// EDX]`): the instruction-set bits of the profile's words masked to
/// `seen`, every other bit and leaf as the CPU has it.
pub fn cpuid(leaf: u32, sub: u32, mut out: [u32; 4], seen: Features) -> [u32; 4] {
    let isa = isa(Machine::X86_64);
    for (i, &(l, s, reg)) in X86_WORDS.iter().enumerate() {
        // Leaves 1 and 0x8000_0001 have no subleaves.
        if l == leaf && (l != 7 || s == sub) {
            out[reg] &= !isa.0[i] | seen.0[i];
        }
    }
    out
}

/// One named feature: word, bit, the name Linux prints.
type Entry = (u8, u8, &'static str);

/// The instruction-set features of x86_64 that count (design D1).
const X86_64: &[Entry] = &[
    (0, 0, "pni"),
    (0, 1, "pclmulqdq"),
    (0, 9, "ssse3"),
    (0, 12, "fma"),
    (0, 13, "cx16"),
    (0, 19, "sse4_1"),
    (0, 20, "sse4_2"),
    (0, 22, "movbe"),
    (0, 23, "popcnt"),
    (0, 25, "aes"),
    (0, 26, "xsave"),
    (0, 28, "avx"),
    (0, 29, "f16c"),
    (0, 30, "rdrand"),
    (1, 0, "fpu"),
    (1, 4, "tsc"),
    (1, 8, "cx8"),
    (1, 15, "cmov"),
    (1, 23, "mmx"),
    (1, 24, "fxsr"),
    (1, 25, "sse"),
    (1, 26, "sse2"),
    (2, 0, "fsgsbase"),
    (2, 3, "bmi1"),
    (2, 5, "avx2"),
    (2, 8, "bmi2"),
    (2, 9, "erms"),
    (2, 16, "avx512f"),
    (2, 17, "avx512dq"),
    (2, 18, "rdseed"),
    (2, 19, "adx"),
    (2, 21, "avx512ifma"),
    (2, 23, "clflushopt"),
    (2, 24, "clwb"),
    (2, 28, "avx512cd"),
    (2, 29, "sha_ni"),
    (2, 30, "avx512bw"),
    (2, 31, "avx512vl"),
    (3, 1, "avx512vbmi"),
    (3, 6, "avx512_vbmi2"),
    (3, 8, "gfni"),
    (3, 9, "vaes"),
    (3, 10, "vpclmulqdq"),
    (3, 11, "avx512_vnni"),
    (3, 12, "avx512_bitalg"),
    (3, 14, "avx512_vpopcntdq"),
    (3, 22, "rdpid"),
    (3, 27, "movdiri"),
    (3, 28, "movdir64b"),
    (4, 4, "fsrm"),
    (4, 8, "avx512_vp2intersect"),
    (4, 14, "serialize"),
    (4, 22, "amx_bf16"),
    (4, 23, "avx512_fp16"),
    (4, 24, "amx_tile"),
    (4, 25, "amx_int8"),
    (5, 4, "avx_vnni"),
    (5, 5, "avx512_bf16"),
    (5, 10, "fzrm"),
    (5, 11, "fsrs"),
    (5, 12, "fsrc"),
    (6, 0, "lahf_lm"),
    (6, 5, "abm"),
    (6, 6, "sse4a"),
    (6, 8, "3dnowprefetch"),
    (6, 11, "xop"),
    (6, 16, "fma4"),
    (6, 21, "tbm"),
    (7, 11, "syscall"),
    (7, 27, "rdtscp"),
    (7, 29, "lm"),
];

/// The x86-64-v2 level of the psABI (design D1).
const X86_64_BASELINE: &[&str] = &[
    "fpu", "tsc", "cx8", "cmov", "mmx", "fxsr", "sse", "sse2", "syscall", "lm", "pni", "ssse3",
    "cx16", "sse4_1", "sse4_2", "popcnt", "lahf_lm",
];

/// The instruction-set features of AArch64 that count: `AT_HWCAP` bits.
const AARCH64: &[Entry] = &[
    (0, 0, "fp"),
    (0, 1, "asimd"),
    (0, 3, "aes"),
    (0, 4, "pmull"),
    (0, 5, "sha1"),
    (0, 6, "sha2"),
    (0, 7, "crc32"),
    (0, 8, "atomics"),
    (0, 9, "fphp"),
    (0, 10, "asimdhp"),
    (0, 11, "cpuid"),
    (0, 12, "asimdrdm"),
    (0, 13, "jscvt"),
    (0, 14, "fcma"),
    (0, 15, "lrcpc"),
    (0, 16, "dcpop"),
    (0, 17, "sha3"),
    (0, 18, "sm3"),
    (0, 19, "sm4"),
    (0, 20, "asimddp"),
    (0, 21, "sha512"),
    (0, 22, "sve"),
];

/// Armv8.0-A with the ID registers readable (design D1).
const AARCH64_BASELINE: &[&str] = &["fp", "asimd", "cpuid"];

fn table(machine: Machine) -> &'static [Entry] {
    match machine {
        Machine::X86_64 => X86_64,
        Machine::Aarch64 => AARCH64,
    }
}

fn of_entries<'a>(entries: impl Iterator<Item = &'a Entry>) -> Features {
    let mut w = [0; WORDS];
    for &(word, bit, _) in entries {
        w[word as usize] |= 1 << bit;
    }
    Features(w)
}

/// Every instruction-set bit `machine`'s table names.
pub fn isa(machine: Machine) -> Features {
    of_entries(table(machine).iter())
}

/// The fixed baseline of `machine`.
pub fn baseline(machine: Machine) -> Features {
    let names = match machine {
        Machine::X86_64 => X86_64_BASELINE,
        Machine::Aarch64 => AARCH64_BASELINE,
    };
    of_entries(table(machine).iter().filter(|e| names.contains(&e.2)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::string::ToString;

    const BOTH: [Machine; 2] = [Machine::X86_64, Machine::Aarch64];

    fn named(machine: Machine, names: &[&str]) -> Features {
        of_entries(table(machine).iter().filter(|e| names.contains(&e.2)))
    }

    /// Each table names a bit once, each baseline is within its table and
    /// names only bits it has (design D1).
    #[test]
    fn tables_and_baselines_agree() {
        for m in BOTH {
            let t = table(m);
            for (i, a) in t.iter().enumerate() {
                assert!((a.0 as usize) < WORDS && a.1 < 32, "{a:?}");
                assert!(
                    t[i + 1..]
                        .iter()
                        .all(|b| (a.0, a.1) != (b.0, b.1) && a.2 != b.2),
                    "{a:?} twice"
                );
            }
            assert_eq!(baseline(m).without(isa(m)), Features::NONE);
        }
        assert_eq!(
            baseline(Machine::X86_64)
                .names(Machine::X86_64)
                .to_string()
                .matches(", ")
                .count(),
            16
        );
        assert_eq!(
            baseline(Machine::Aarch64)
                .names(Machine::Aarch64)
                .to_string(),
            "fp, asimd, cpuid"
        );
    }

    /// What the kernel gives AArch64 cells today (`AT_HWCAP`) is the
    /// AArch64 baseline: both profiles show the same capabilities, and
    /// the auxiliary vector needs no profile (design D3).
    #[test]
    fn aarch64_hwcap_is_the_baseline() {
        let hwcap = Features::of_hwcap(Machine::Aarch64.hwcap(), 0);
        assert_eq!(hwcap, baseline(Machine::Aarch64));
        for name in [Name::Host, Name::Baseline] {
            let p = Seen::resolve(name, Machine::Aarch64, hwcap);
            assert_eq!(p.features, None, "{name:?} hides nothing");
            assert_eq!(p.recorded(hwcap), hwcap);
        }
        assert!(!Seen::resolve(Name::Host, Machine::Aarch64, hwcap).hides_identity());
        assert!(Seen::resolve(Name::Baseline, Machine::Aarch64, hwcap).hides_identity());
    }

    /// A fake x86_64 CPU: leaves 0, 1, 7 (two subleaves) and the extended
    /// ones, with status bits besides the instruction-set ones.
    fn fake_cpu(leaf: u32, sub: u32) -> [u32; 4] {
        match (leaf, sub) {
            (0, _) => [7, 0, 0, 0],
            (1, _) => [0x906ea, 0x0800, 0xffff_ffff, 0xffff_ffff],
            (7, 0) => [1, 0xffff_ffff, 0xffff_ffff, 0xffff_ffff],
            (7, 1) => [0xffff_ffff, 0, 0, 0],
            (0x8000_0000, _) => [0x8000_0008, 0, 0, 0],
            (0x8000_0001, _) => [0, 0, 0xffff_ffff, 0xffff_ffff],
            _ => [0xdead, 0xbeef, 0xcafe, 0xf00d],
        }
    }

    /// The host's words keep only instruction-set bits, and only leaves
    /// the CPU reports.
    #[test]
    fn x86_features_from_cpuid() {
        let all = Features::of_cpuid(fake_cpu);
        assert_eq!(all, isa(Machine::X86_64));
        let old = Features::of_cpuid(|l, s| match l {
            0 => [1, 0, 0, 0],
            0x8000_0000 => [0x8000_0000, 0, 0, 0],
            _ => fake_cpu(l, s),
        });
        assert_eq!(old.0[2..6], [0; 4], "no leaf 7");
        assert_eq!(old.0[6..], [0; 2], "no leaf 0x8000_0001");
        assert_eq!(old.0[0], isa(Machine::X86_64).0[0]);
        let no_sub = Features::of_cpuid(|l, s| match (l, s) {
            (7, 0) => [0, u32::MAX, u32::MAX, u32::MAX],
            _ => fake_cpu(l, s),
        });
        assert_eq!(no_sub.0[5], 0, "no subleaf 1 of leaf 7");
    }

    /// A baseline cell reads the instruction-set bits of the baseline
    /// only; every status bit, other register and leaf as the CPU has it.
    #[test]
    fn cpuid_masks_instruction_set_bits_only() {
        let host = Features::of_cpuid(fake_cpu);
        let p = Seen::resolve(Name::Baseline, Machine::X86_64, host);
        let seen = p.features.expect("hides AVX and more");
        let ask = |l, s| cpuid(l, s, fake_cpu(l, s), seen);
        let leaf1 = ask(1, 0);
        assert_eq!(leaf1[0..2], fake_cpu(1, 0)[0..2], "EAX and EBX untouched");
        let isa1 = isa(Machine::X86_64).0[0];
        assert_eq!(
            leaf1[2] & !isa1,
            !isa1,
            "status bits (OSXSAVE, hypervisor) pass"
        );
        assert_eq!(leaf1[2] & isa1, seen.0[0]);
        assert_eq!(leaf1[2] & (1 << 28), 0, "no AVX");
        assert_eq!(ask(7, 0)[0], 1, "subleaf count untouched");
        let leaf7 = named(Machine::X86_64, &["avx2", "bmi2", "sha_ni", "avx512f"]);
        assert_eq!(ask(7, 0)[1] & leaf7.0[2], 0);
        assert_eq!(ask(7, 1)[0] & isa(Machine::X86_64).0[5], 0);
        assert_eq!(ask(7, 2), fake_cpu(7, 2), "other subleaves untouched");
        assert_eq!(ask(0x8000_0001, 0)[2] & 1, 1, "lahf_lm in v2");
        assert_eq!(ask(0x8000_0001, 0)[3] & (1 << 27), 0, "no rdtscp");
        assert_eq!(ask(0xd, 0), fake_cpu(0xd, 0), "other leaves untouched");
        // A host profile with nothing hidden reads the CPU.
        let everything = Seen::resolve(Name::Host, Machine::X86_64, host);
        assert_eq!(everything.features, None);
    }

    /// Resolving gives `None` exactly when nothing the host has is hidden.
    #[test]
    fn resolving_against_a_host() {
        let m = Machine::X86_64;
        let small = baseline(m);
        assert_eq!(Seen::resolve(Name::Baseline, m, small).features, None);
        let more = isa(m);
        let p = Seen::resolve(Name::Baseline, m, more);
        assert_eq!(p.features, Some(small));
        assert_eq!(p.recorded(more), small);
        assert_eq!(Seen::default().recorded(more), more);
    }

    /// A loaded profile: unrecorded loads as a fresh cell; recorded words
    /// the host has load, resolved; otherwise the missing ones, named
    /// (design D5).
    #[test]
    fn loading_a_recorded_profile() {
        let m = Machine::X86_64;
        let host = named(m, &["sse2", "sse4_2", "avx2"]);
        let fresh = Seen::default();
        assert_eq!(Seen::loaded(Name::Host, None, host), Ok(fresh));
        let same = Seen::loaded(Name::Host, Some(host), host).unwrap();
        assert_eq!(same, fresh, "nothing to hide");
        let fewer = named(m, &["sse2"]);
        let p = Seen::loaded(Name::Baseline, Some(fewer), host).unwrap();
        assert_eq!(p.features, Some(fewer));
        let grown = Seen::loaded(Name::Host, Some(fewer), host);
        assert_eq!(
            grown,
            Ok(fresh),
            "a host cell from a smaller CPU sees this one"
        );
        let needs = named(m, &["sse2", "sha_ni", "bmi2"]);
        let missing = Seen::loaded(Name::Host, Some(needs), host).unwrap_err();
        assert_eq!(missing, named(m, &["sha_ni", "bmi2"]));
        let why = Needs {
            name: Name::Host,
            missing,
            machine: m,
        };
        assert_eq!(
            why.to_string(),
            "cpu profile host needs bmi2, sha_ni, which this CPU lacks"
        );
        let odd = Features([0, 0, 0, 0, 0, 0, 0, 1 << 3]);
        assert_eq!(odd.names(m).to_string(), "word7.3", "a bit no table names");
    }

    /// A profile is two bytes, and names each feature set once (design
    /// D2): copying a cell copies no feature words.
    #[test]
    fn views_keep_each_set_once() {
        assert_eq!(core::mem::size_of::<Profile>(), 2);
        let mut views = Views::default();
        let host = Seen::default();
        assert_eq!(views.profile(host), Some(Profile::HOST));
        assert!(!Profile::HOST.hides());
        let a = Seen {
            name: Name::Baseline,
            features: Some(baseline(Machine::X86_64)),
        };
        let b = Seen {
            name: Name::Host,
            features: Some(Features::NONE),
        };
        let pa = views.profile(a).unwrap();
        assert_eq!(
            pa,
            Profile {
                name: Name::Baseline,
                view: 1
            }
        );
        assert!(pa.hides() && pa.hides_identity());
        assert_eq!(views.profile(a), Some(pa), "kept once");
        let pb = views.profile(b).unwrap();
        assert_eq!(pb.view, 2);
        assert_eq!(views.seen(pa), a);
        assert_eq!(views.seen(pb), b);
        assert_eq!(views.seen(Profile::HOST), host);
        for i in 2..MAX_VIEWS {
            let mut w = [0; WORDS];
            w[0] = i as u32;
            assert!(
                views
                    .profile(Seen {
                        name: Name::Host,
                        features: Some(Features(w))
                    })
                    .is_some()
            );
        }
        let full = Seen {
            name: Name::Host,
            features: Some(Features([9; WORDS])),
        };
        assert_eq!(views.profile(full), None, "full");
        assert_eq!(views.profile(a), Some(pa), "a kept set still found");
    }

    #[test]
    fn names_round_trip() {
        for n in [Name::Host, Name::Baseline] {
            assert_eq!(Name::parse(n.as_str().as_bytes()), Some(n));
            assert_eq!(Name::from_u8(n as u8), Some(n));
        }
        assert_eq!(Name::parse(b"skylake"), None);
        assert_eq!(Name::from_u8(2), None);
        assert_eq!(Name::default(), Name::Host);
    }
}
