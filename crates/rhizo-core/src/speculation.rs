//! What a CPU offers against speculative leaks from cells, and what it
//! lacks (change `contain-speculation`, designs D1 and D2). Plain values in
//! and out: the kernel reads the registers and writes the answer.

use core::fmt;

/// `IA32_SPEC_CTRL`: indirect branches of the kernel do not follow what
/// cells trained (IBRS; the enhanced form is written once).
pub const IBRS: u64 = 1 << 0;
/// `IA32_SPEC_CTRL`: nor what the core's other thread trained (STIBP).
pub const STIBP: u64 = 1 << 1;
/// `IA32_SPEC_CTRL`: nor targets a cell's branch history picks.
pub const BHI_DIS_S: u64 = 1 << 10;

/// What an x86_64 CPU says of itself. A leaf it does not have reads 0.
#[derive(Debug, Clone, Copy, Default)]
pub struct X86 {
    /// AMD or Hygon.
    pub amd: bool,
    /// `CPUID.7.0:EDX`.
    pub leaf7_edx: u32,
    /// `CPUID.7.2:EDX`.
    pub leaf7_2_edx: u32,
    /// `CPUID.8000_0008:EBX`.
    pub ext8_ebx: u32,
    /// `CPUID.8000_0021:EAX`.
    pub ext21_eax: u32,
    /// `IA32_ARCH_CAPABILITIES`, which exists if `leaf7_edx` has
    /// [`X86::HAS_CAPABILITIES`].
    pub capabilities: u64,
}

impl X86 {
    /// The bit of `leaf7_edx` that says `IA32_ARCH_CAPABILITIES` exists.
    pub const HAS_CAPABILITIES: u32 = 1 << 29;

    /// What to turn on, once, on this CPU.
    pub fn plan(self) -> Plan {
        let capable = |bit: u32| self.capabilities & (1 << bit) != 0;
        let ibrs = !self.amd && capable(1);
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
            missing: Missing {
                separation: !ibrs && !auto_ibrs,
                history: !self.amd && !bhi_dis_s && !capable(20), // BHI_NO
                barrier: ibpb == 0,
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
    /// What it lacks.
    pub missing: Missing,
}

/// The protections a CPU lacks.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Missing {
    /// Nothing written once keeps the kernel's predictions apart from
    /// those cells train.
    pub separation: bool,
    /// A cell's branch history steers the kernel's predictions.
    pub history: bool,
    /// The predictors cannot be flushed.
    pub barrier: bool,
}

impl Missing {
    /// What an AArch64 CPU lacks, or does not disclose. `csv2` is
    /// `ID_AA64PFR0_EL1.CSV2`: from 1 on, branch targets are kept apart by
    /// context, from 3 on (FEAT_CSV2_3) branch history too. `ecbhb` is
    /// `ID_AA64MMFR1_EL1.ECBHB`: from 1 on, history from before an
    /// exception does not steer the code after it.
    pub fn aarch64(csv2: u64, ecbhb: u64) -> Self {
        Self {
            separation: csv2 == 0,
            history: csv2 < 3 && ecbhb == 0,
            ..Self::default()
        }
    }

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
    };

    /// Intel's SPEC_CTRL (26), STIBP (27) and ARCH_CAPABILITIES (29) bits.
    const INTEL: u32 = 1 << 26 | 1 << 27 | X86::HAS_CAPABILITIES;

    /// Sapphire Rapids, Granite Rapids.
    #[test]
    fn intel_with_every_mode_bit() {
        let plan = X86 {
            leaf7_edx: INTEL,
            leaf7_2_edx: 1 << 4,
            capabilities: 1 << 1,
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
            capabilities: 1 << 1,
            ..X86::default()
        };
        assert_eq!(cpu.plan().spec_ctrl, IBRS);
        let history = Missing {
            history: true,
            ..NONE
        };
        assert_eq!(cpu.plan().missing, history);
        let immune = X86 {
            capabilities: 1 << 1 | 1 << 20,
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
    fn arm_separates_by_context_or_is_reported() {
        let history = Missing {
            history: true,
            ..NONE
        };
        // The values are those of Arm's Spectre-BHB white paper, table 1.
        assert_eq!(Missing::aarch64(1, 0), history); // Neoverse N1, V1
        assert_eq!(Missing::aarch64(2, 0), history); // N2, V2 before r0p1
        assert_eq!(Missing::aarch64(2, 1), NONE); // V2 from r0p1
        assert_eq!(Missing::aarch64(3, 0), NONE); // FEAT_CSV2_3
        let nothing = Missing::aarch64(0, 0); // Cortex-A57, A72 before r1p0
        assert!(nothing.separation && nothing.history);
    }

    #[test]
    fn names_are_listed() {
        let all = Missing {
            separation: true,
            history: true,
            barrier: true,
        };
        assert_eq!(
            all.to_string(),
            "separate kernel predictions, separate branch history, a predictor barrier"
        );
        assert_eq!(NONE.to_string(), "");
        assert!(all.remedy().contains("a VM each"));
        assert_eq!(NONE.remedy(), "");
    }
}
