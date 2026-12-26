//! What a CPU offers against speculative leaks from cells, and what it does
//! not show (change `contain-speculation`, designs D1 and D2). Plain values in
//! and out: the kernel reads the registers and writes the answer.

use core::fmt;

/// `IA32_SPEC_CTRL`: indirect branches of the kernel do not follow what
/// cells trained (IBRS; the enhanced form is written once).
pub const IBRS: u64 = 1 << 0;
/// `IA32_SPEC_CTRL`: nor what the core's other thread trained (STIBP).
pub const STIBP: u64 = 1 << 1;
/// `IA32_SPEC_CTRL`: nor targets a cell's branch history picks.
pub const BHI_DIS_S: u64 = 1 << 10;

/// How the kernel's line about [`Missing`] protections starts; their names
/// follow, separated by commas, up to a semicolon or the line's end.
/// `rhizo up` looks for it.
pub const REPORT: &str = "rhizo: speculation: not visible to this kernel: ";
/// The name of [`Missing::clearing`].
pub const CLEARING: &str = "a clearing of the buffers this CPU leaks";

/// The kernel's line when the host has it clear buffers all the same.
pub const FORCED: &str = "rhizo: speculation: clearing this CPU's buffers, as the host asks; \
                          the CPU does not show that it does";

/// What an x86_64 CPU says of itself. A leaf it does not have reads 0.
#[derive(Debug, Clone, Copy, Default)]
pub struct X86 {
    /// AMD or Hygon.
    pub amd: bool,
    /// `CPUID.1:EAX`: family, model and stepping.
    pub signature: u32,
    /// `CPUID.7.0:EBX`.
    pub leaf7_ebx: u32,
    /// `CPUID.7.0:EDX`.
    pub leaf7_edx: u32,
    /// `CPUID.7.2:EDX`.
    pub leaf7_2_edx: u32,
    /// `CPUID.8000_0008:EBX`.
    pub ext8_ebx: u32,
    /// `CPUID.8000_0021:EAX`.
    pub ext21_eax: u32,
    /// `CPUID.8000_0021:ECX`.
    pub ext21_ecx: u32,
    /// `IA32_ARCH_CAPABILITIES`, which exists if `leaf7_edx` has
    /// [`X86::HAS_CAPABILITIES`].
    pub capabilities: u64,
}

impl X86 {
    /// The bit of `leaf7_edx` that says `IA32_ARCH_CAPABILITIES` exists.
    pub const HAS_CAPABILITIES: u32 = 1 << 29;

    /// Family and model, as both vendors have them decoded.
    fn family_model(self) -> (u32, u32) {
        let field = |shift: u32, mask: u32| self.signature >> shift & mask;
        let (base, low) = (field(8, 0xf), field(4, 0xf));
        let family = if base == 0xf {
            base + field(20, 0xff)
        } else {
            base
        };
        let model = if matches!(base, 6 | 0xf) {
            field(16, 0xf) << 4 | low
        } else {
            low
        };
        (family, model)
    }

    /// Whether cells run with address-space tags on this CPU, where it has
    /// them: not on AMD's family 1Ah under a hypervisor (change
    /// `tags-off-on-family-1ah`), where every table load flushes instead.
    pub fn takes_tags(self, hypervisor: bool) -> bool {
        !(self.amd && hypervisor && self.family_model().0 == 0x1a)
    }

    fn capable(self, bit: u32) -> bool {
        self.capabilities & (1 << bit) != 0
    }

    /// Whether what the kernel or another cell left in this CPU's internal
    /// buffers can leak to a cell (design D5). A CPU that may be affected
    /// and does not say otherwise is.
    ///
    /// Intel's MMIO stale data does not count: where neither MDS nor TAA is
    /// there, only software that reaches device memory reads it, and no
    /// cell does. A cell given a device ends that: count it here then.
    pub fn leaks_buffers(self) -> bool {
        if self.amd {
            // Transient scheduler attacks, by AMD's guidance, revision 3.0.
            let no = |bits: u32| self.ext21_ecx & bits == bits;
            let (sq_no, l1_no, fill_no) = (1 << 1, 1 << 2, 1 << 7);
            return match self.family_model() {
                (0x19, _) => !no(sq_no | l1_no),
                (0x1a, 0x00..=0x4f | 0x60..=0x7f) => !no(sq_no | l1_no | fill_no),
                _ => false,
            };
        }
        self.samples() || self.leaks_registers()
    }

    /// Intel's data sampling: MDS (`MDS_NO`), or TAA (`TAA_NO`) with TSX.
    fn samples(self) -> bool {
        !self.capable(5) || (self.leaf7_ebx & (1 << 11) != 0 && !self.capable(8))
    }

    /// Intel's register file data sampling: `RFDS_CLEAR` says so; without
    /// it, the models of Intel's table, as a CPU that is not affected need
    /// not set `RFDS_NO`.
    fn leaks_registers(self) -> bool {
        let affected = matches!(
            self.family_model(),
            (
                6,
                0x5c | 0x5f | 0x7a | 0x86 | 0x96 | 0x97 | 0x9a | 0x9c | 0xb7 | 0xba | 0xbe | 0xbf
            )
        );
        self.capable(28) || (affected && !self.capable(27))
    }

    /// Whether the CPU shows that `VERW` clears the buffers it leaks.
    pub fn shows_clearing(self) -> bool {
        if self.amd {
            return self.ext21_eax & (1 << 5) != 0; // VERW_CLEAR
        }
        (!self.samples() || self.leaf7_edx & (1 << 10) != 0) // MD_CLEAR
            && (!self.leaks_registers() || self.capable(28)) // RFDS_CLEAR
    }

    /// What to turn on, once, on this CPU.
    pub fn plan(self) -> Plan {
        let ibrs = !self.amd && self.capable(1);
        let auto_ibrs = self.amd && self.ext21_eax & (1 << 8) != 0;
        let bhi_dis_s = self.leaf7_2_edx & (1 << 4) != 0;
        let (stibp, ibpb) = if self.amd {
            (self.ext8_ebx & (1 << 15), self.ext8_ebx & (1 << 12))
        } else {
            (self.leaf7_edx & (1 << 27), self.leaf7_edx & (1 << 26))
        };
        let bit = |on: bool, bit: u64| if on { bit } else { 0 };
        Plan {
            // Enhanced IBRS does what STIBP does.
            spec_ctrl: bit(ibrs, IBRS)
                | bit(stibp != 0 && !ibrs, STIBP)
                | bit(bhi_dis_s, BHI_DIS_S),
            auto_ibrs,
            clearing: self.leaks_buffers() && self.shows_clearing(),
            missing: Missing {
                separation: !ibrs && !auto_ibrs,
                history: !self.amd && !bhi_dis_s && !self.capable(20), // BHI_NO
                barrier: ibpb == 0,
                clearing: self.leaks_buffers() && !self.shows_clearing(),
            },
        }
    }
}

/// What one CPU turns on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Plan {
    /// Bits to set in `IA32_SPEC_CTRL`; the register exists if any is set.
    pub spec_ctrl: u64,
    /// Whether to set `EFER.AIBRSE`.
    pub auto_ibrs: bool,
    /// Whether to clear the CPU's buffers before every return to a cell
    /// and before a halt.
    pub clearing: bool,
    /// What it does not show.
    pub missing: Missing,
}

/// The protections a CPU does not show: it may lack them, or a hypervisor
/// hides them.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Missing {
    /// Nothing written once keeps the kernel's predictions apart from
    /// those cells train.
    pub separation: bool,
    /// A cell's branch history steers the kernel's predictions.
    pub history: bool,
    /// The predictors cannot be flushed.
    pub barrier: bool,
    /// The CPU leaks its internal buffers and nothing says that they can be
    /// cleared.
    pub clearing: bool,
}

/// What an AArch64 kernel does on entry from a cell so that the branch
/// history the cell left does not steer it (design D6).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum History {
    /// Nothing: the CPU keeps it apart.
    Apart,
    /// The instruction `CLRBHB`.
    Instruction,
    /// Arm's loop, this many times, ended with `SB` or else `DSB`, `ISB`.
    Loop { turns: u64, sb: bool },
    /// Only firmware can clear it.
    Firmware,
}

/// What an AArch64 CPU says of itself.
#[derive(Debug, Clone, Copy, Default)]
pub struct Aarch64 {
    /// `MIDR_EL1`: which core it is.
    pub midr: u64,
    /// `ID_AA64PFR0_EL1.CSV2`: from 1 on, branch targets are kept apart by
    /// context, from 3 on (FEAT_CSV2_3) branch history too.
    pub csv2: u64,
    /// `ID_AA64MMFR1_EL1.ECBHB`: from 1 on, history from before an
    /// exception does not steer the code after it.
    pub ecbhb: u64,
    /// `ID_AA64ISAR2_EL1.CLRBHB`: from 1 on, the instruction exists.
    pub clrbhb: u64,
    /// `ID_AA64ISAR1_EL1.SB`: from 1 on, that instruction exists.
    pub sb: u64,
}

impl Aarch64 {
    /// QEMU's emulated `max` CPU (`-accel tcg`; under KVM the guest sees
    /// the host's core): implementer 0, which no hardware has, and part
    /// `Q`. It runs nothing speculatively.
    const EMULATED: (u64, u64) = (0, b'Q' as u64);

    /// How to clear the history. The loop's length is the core's, from
    /// table 1 of Arm's Spectre-BHB white paper; a core it does not name
    /// gets the longest.
    pub fn history(self) -> History {
        // Implementer and part number.
        let core = (self.midr >> 24 & 0xff, self.midr >> 4 & 0xfff);
        if self.csv2 >= 3 || self.ecbhb >= 1 || core == Self::EMULATED {
            return History::Apart;
        }
        if self.clrbhb >= 1 {
            return History::Instruction;
        }
        let turns = match core {
            // Cortex-A73, A75; A65, A65AE, Neoverse E1.
            (0x41, 0xd09 | 0xd0a | 0xd06 | 0xd43 | 0xd4a) => return History::Firmware,
            // Cortex-A57, A72.
            (0x41, 0xd07 | 0xd08) => 8,
            // Cortex-A76, A76AE, A77, Neoverse N1.
            (0x41, 0xd0b..=0xd0e) => 24,
            // Cortex-A78, A78AE, A78C, X1, X1C, X2, A710, Neoverse N2, V1.
            (0x41, 0xd41 | 0xd42 | 0xd4b | 0xd44 | 0xd4c | 0xd48 | 0xd47 | 0xd49 | 0xd40) => 32,
            // Cortex-A715.
            (0x41, 0xd4d) => 38,
            // Cortex-X3 and Neoverse V2 among them.
            _ => 132,
        };
        let sb = self.sb >= 1;
        History::Loop { turns, sb }
    }

    /// What it does not show.
    pub fn missing(self) -> Missing {
        Missing {
            separation: self.csv2 == 0,
            history: self.history() == History::Firmware,
            ..Missing::default()
        }
    }
}

impl Missing {
    /// What the lack of a barrier means for whoever reads the boot line, to
    /// follow the names: the common case in a cloud's nested VMs.
    pub fn remedy(self) -> &'static str {
        if self.barrier {
            "; no predictor barrier keeps cells of different domains apart: \
             give domains that do not trust each other a VM each"
        } else {
            ""
        }
    }

    /// Whether anything is.
    pub fn any(self) -> bool {
        self != Self::default()
    }
}

impl fmt::Display for Missing {
    /// The names, separated by commas.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let names = [
            (self.separation, "separate kernel predictions"),
            (self.history, "separate branch history"),
            (self.barrier, "a predictor barrier"),
            (self.clearing, CLEARING),
        ];
        let mut comma = "";
        for (_, name) in names.into_iter().filter(|(missing, _)| *missing) {
            write!(f, "{comma}{name}")?;
            comma = ", ";
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NONE: Missing = Missing {
        separation: false,
        history: false,
        barrier: false,
        clearing: false,
    };

    /// `IA32_ARCH_CAPABILITIES.MDS_NO`.
    const MDS_NO: u64 = 1 << 5;

    /// Intel's SPEC_CTRL (26), STIBP (27) and ARCH_CAPABILITIES (29) bits.
    const INTEL: u32 = 1 << 26 | 1 << 27 | X86::HAS_CAPABILITIES;

    #[test]
    fn tags_stay_off_on_amd_family_1ah_under_a_hypervisor_only() {
        // Turin, its dense and desktop kin; Milan, Genoa; Granite Rapids.
        let cpus = [
            (true, 0x00b0_0f21, false),
            (true, 0x00b1_0f10, false),
            (true, 0x00b4_0f40, false),
            (true, 0x00a0_0f11, true),
            (true, 0x00a1_0f11, true),
            (false, 0x000a_06d1, true),
            (false, 0x00b0_0f21, true),
        ];
        for (amd, signature, virtualized) in cpus {
            let cpu = X86 {
                amd,
                signature,
                ..X86::default()
            };
            assert_eq!(cpu.takes_tags(true), virtualized, "{signature:#x}");
            assert!(cpu.takes_tags(false), "{signature:#x} on bare metal");
        }
    }

    /// Sapphire Rapids, Granite Rapids.
    #[test]
    fn intel_with_every_mode_bit() {
        let plan = X86 {
            leaf7_edx: INTEL,
            leaf7_2_edx: 1 << 4,
            capabilities: 1 << 1 | MDS_NO,
            ..X86::default()
        }
        .plan();
        assert_eq!(plan.spec_ctrl, IBRS | BHI_DIS_S);
        assert!(!plan.auto_ibrs);
        assert_eq!(plan.missing, NONE);
    }

    /// Cascade Lake, Ice Lake.
    #[test]
    fn intel_with_enhanced_ibrs_only_lacks_history() {
        let cpu = X86 {
            leaf7_edx: INTEL,
            capabilities: 1 << 1 | MDS_NO,
            ..X86::default()
        };
        assert_eq!(cpu.plan().spec_ctrl, IBRS);
        let history = Missing {
            history: true,
            ..NONE
        };
        assert_eq!(cpu.plan().missing, history);
        let immune = X86 {
            capabilities: 1 << 1 | MDS_NO | 1 << 20,
            ..cpu
        };
        assert_eq!(immune.plan().missing, NONE);
    }

    /// Skylake and before.
    #[test]
    fn intel_with_legacy_ibrs_gets_stibp_and_is_reported() {
        let plan = X86 {
            leaf7_edx: 1 << 26 | 1 << 27,
            ..X86::default()
        }
        .plan();
        assert_eq!(plan.spec_ctrl, STIBP);
        assert!(plan.missing.separation && plan.missing.history && !plan.missing.barrier);
    }

    #[test]
    fn amd_with_and_without_automatic_ibrs() {
        // IBPB, IBRS, STIBP, STIBP preferred always on: Zen 4 and Zen 5.
        let zen4 = X86 {
            amd: true,
            ext8_ebx: 1 << 12 | 1 << 14 | 1 << 15 | 1 << 17,
            ext21_eax: 1 << 8,
            ..X86::default()
        };
        let plan = zen4.plan();
        assert_eq!((plan.spec_ctrl, plan.auto_ibrs), (STIBP, true));
        assert_eq!(plan.missing, NONE);
        let zen3 = X86 {
            ext21_eax: 0,
            ..zen4
        };
        let plan = zen3.plan();
        assert_eq!((plan.spec_ctrl, plan.auto_ibrs), (STIBP, false));
        let separation = Missing {
            separation: true,
            ..NONE
        };
        assert_eq!(plan.missing, separation);
    }

    #[test]
    fn a_cpu_that_offers_nothing_gets_no_write() {
        for amd in [false, true] {
            let plan = X86 {
                amd,
                ..X86::default()
            }
            .plan();
            assert_eq!((plan.spec_ctrl, plan.auto_ibrs), (0, false));
            assert!(plan.missing.separation && plan.missing.barrier);
        }
    }

    #[test]
    fn arm_keeps_history_apart_or_has_it_cleared_or_is_reported() {
        let looped = |turns| History::Loop { turns, sb: false };
        let history = Missing {
            history: true,
            ..NONE
        };
        // The values are those of Arm's Spectre-BHB white paper, table 1.
        for (midr, csv2, ecbhb, expected, missing) in [
            (0x414f_d0c1, 1, 0, looped(24), NONE),     // Neoverse N1 r4p1
            (0x411f_d401, 1, 0, looped(32), NONE),     // V1 r1p1
            (0x410f_d490, 2, 0, looped(32), NONE),     // N2 r0p0
            (0x410f_d4f0, 2, 0, looped(132), NONE),    // V2 r0p0
            (0x410f_d4f1, 2, 1, History::Apart, NONE), // V2 r0p1
            (0x412f_d0a1, 1, 0, History::Firmware, history), // Cortex-A75
            (0xc00f_ac30, 1, 0, looped(132), NONE),    // not in the table
            (0x000f_0510, 2, 0, History::Apart, NONE), // QEMU 8.2's `max`
            (0x410f_d0c1, 3, 0, History::Apart, NONE), // FEAT_CSV2_3
        ] {
            let cpu = Aarch64 {
                midr,
                csv2,
                ecbhb,
                ..Aarch64::default()
            };
            assert_eq!(cpu.history(), expected, "{midr:#x}");
            assert_eq!(cpu.missing(), missing, "{midr:#x}");
            if let History::Loop { turns, .. } = expected {
                let with_sb = Aarch64 { sb: 1, ..cpu };
                assert_eq!(with_sb.history(), History::Loop { turns, sb: true });
            }
            if expected != History::Apart {
                let newer = Aarch64 { clrbhb: 1, ..cpu };
                assert_eq!(newer.history(), History::Instruction, "{midr:#x}");
            }
        }
        // Cortex-A72 before r1p0: the history can go, the targets cannot.
        let old = Aarch64 {
            midr: 0x410f_d083,
            ..Aarch64::default()
        };
        assert_eq!(old.history(), looped(8));
        assert!(old.missing().separation && !old.missing().history);
    }

    /// The CPUs of the CI runners, by what they show: (signature,
    /// `CPUID.7.0:EDX`, capabilities) on Intel.
    #[test]
    fn the_runners_intel_cpus_leak_no_buffers() {
        for (name, signature, leaf7_edx, capabilities) in [
            ("8370C", 0x606a6, 0x2000_0010, 0x400_016d),
            ("8573C", 0xc06f2, 0x2000_0010, 0xc00_006d),
            ("6973P-C", 0xa06d1, 0x23c1_4010, 0xc00_e16d),
            ("6975P-C", 0xa06d1, 0xbfc0_4400, 0x4000_0000_0d08_e06b),
        ] {
            let cpu = X86 {
                signature,
                leaf7_edx,
                capabilities,
                ..X86::default()
            };
            assert!(!cpu.leaks_buffers(), "{name}");
            assert!(
                !cpu.plan().missing.clearing && !cpu.plan().clearing,
                "{name}"
            );
        }
    }

    /// EPYC 7763, 9V74 and 9V45: affected, and nothing shown.
    #[test]
    fn the_runners_amd_cpus_leak_and_hide_the_clearing() {
        for signature in [0xa0_0f11, 0xa1_0f11, 0xb0_0f21] {
            let hidden = X86 {
                amd: true,
                signature,
                ..X86::default()
            };
            assert!(hidden.leaks_buffers(), "{signature:#x}");
            assert!(hidden.plan().missing.clearing, "{signature:#x}");
            assert!(!hidden.plan().clearing, "{signature:#x}");
            let shown = X86 {
                ext21_eax: 1 << 5,
                ..hidden
            };
            assert!(shown.leaks_buffers() && shown.shows_clearing());
            assert!(!shown.plan().missing.clearing, "{signature:#x}");
            assert!(shown.plan().clearing, "{signature:#x}");
        }
    }

    #[test]
    fn amd_says_which_cpus_are_not_affected() {
        let leaks = |signature, ext21_ecx| {
            X86 {
                amd: true,
                signature,
                ext21_ecx,
                ..X86::default()
            }
            .leaks_buffers()
        };
        // Only family 1Ah is open to TSA-FILL.
        let (sq_l1, all) = (1 << 1 | 1 << 2, 1 << 1 | 1 << 2 | 1 << 7);
        assert!(!leaks(0xa0_0f11, sq_l1) && leaks(0xa0_0f11, 1 << 2));
        assert!(leaks(0xb0_0f21, sq_l1) && !leaks(0xb0_0f21, all));
        // Family 1Ah, model 50h, and family 17h.
        assert!(!leaks(0xb5_0f00, 0) && !leaks(0x83_0f10, 0));
    }

    #[test]
    fn intel_data_sampling_needs_its_clearing_shown() {
        // Skylake: no MDS_NO.
        let old = X86 {
            signature: 0x50654,
            ..X86::default()
        };
        assert!(old.leaks_buffers() && !old.shows_clearing());
        let updated = X86 {
            leaf7_edx: 1 << 10,
            ..old
        };
        assert!(updated.leaks_buffers() && updated.shows_clearing());
        // Cascade Lake: TAA, if it has TSX.
        let taa = X86 {
            leaf7_ebx: 1 << 11,
            capabilities: MDS_NO,
            ..old
        };
        assert!(taa.leaks_buffers() && !taa.shows_clearing());
        for no in [
            X86 {
                leaf7_ebx: 0,
                ..taa
            },
            X86 {
                capabilities: MDS_NO | 1 << 8,
                ..taa
            },
        ] {
            assert!(!no.leaks_buffers());
        }
    }

    /// Alder Lake (06_97H).
    #[test]
    fn intel_register_sampling_has_a_clearing_of_its_own() {
        let cpu = |bit: u64| X86 {
            signature: 0x90672,
            leaf7_edx: 1 << 10,
            capabilities: MDS_NO | bit,
            ..X86::default()
        };
        assert!(cpu(0).leaks_buffers() && !cpu(0).shows_clearing());
        assert!(cpu(1 << 28).leaks_buffers() && cpu(1 << 28).shows_clearing());
        assert!(!cpu(1 << 27).leaks_buffers());
    }

    #[test]
    fn names_are_listed() {
        let all = Missing {
            separation: true,
            history: true,
            barrier: true,
            clearing: true,
        };
        assert_eq!(
            all.to_string(),
            "separate kernel predictions, separate branch history, a predictor barrier, \
             a clearing of the buffers this CPU leaks"
        );
        assert_eq!(NONE.to_string(), "");
        assert!(all.remedy().contains("a VM each"));
        assert_eq!(NONE.remedy(), "");
    }
}
