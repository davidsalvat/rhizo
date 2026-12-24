//! Platform-specific code. Everything that depends on the instruction set
//! lives here; the rest of the kernel uses only this interface:
//!
//! - `boot`: `record`, `entry_cycles`, `boot_arg`, `layout::{kernel_phys,
//!   text, rodata, data, stack_guard, virt_to_phys}`
//! - `platform`: `Format` (page-table entry format), `cmdline`,
//!   `for_each_ram`, `for_each_reserved`, `map_devices`; in builds that run
//!   cells, `for_each_virtio_mmio`, `pci_ecam`, `pci_window`, `map_device`,
//!   `late_device` and `Mmio` (a device's registers)
//! - `console`: `init`, `BootConsole`; in control builds, `control::{read_byte,
//!   write}` (the UART both ways); `power`: `init`, `Machine`
//! - `cpu`: `init`, `supports_1gib_pages`, `activate`, `CpuTlb`, `flush_all`
//! - `timer`: `Counter`, `cycles_to_ns`
//! - `mem`: `zero_page`, `copy_pages` (4 KiB, behind `memory::DirectMap`);
//!   in cell builds, `crc32c` (snapshot files' checksum, the CPU's
//!   instructions where it has them) and `has_crc32`; on AArch64 it also
//!   defines the kernel's `memcpy`, `memmove`, `memset` and `memcmp`
//! - `user` (cell builds only): `enter_user`, `Trap`, `release_user`,
//!   `sync_code`; `platform::{MACHINE, ABI, CELL_ROOT_HAS_KERNEL_HALF}`
//! - `speculation` (cell builds only): `init_cpu`, which says what the CPU
//!   does not show (`rhizo_core::speculation::Missing`); `has_barrier` and
//!   `barrier`, which keeps what ran before from steering what runs next
//! - `random` (cell builds only): `HardwareEntropy` (`rhizo_hal::Entropy`)
//! - `pmu` (cell builds only): `init`, `read`, `Counts` (retired
//!   instructions and core cycles, where the CPU or hypervisor has counters)
//! - `tests::ALL` (in-kernel tests specific to the architecture)

#[cfg(target_arch = "aarch64")]
mod aarch64;
#[cfg(target_arch = "aarch64")]
pub use aarch64::*;

#[cfg(target_arch = "x86_64")]
mod x86_64;
#[cfg(target_arch = "x86_64")]
pub use x86_64::*;
