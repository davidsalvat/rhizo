//! Hardware-independent logic of the Rhizo kernel.
//!
//! Everything here is written against the interfaces in [`rhizo_hal`], so it
//! runs unchanged inside the kernel and in host tests.

#![cfg_attr(not(test), no_std)]

pub mod acpi;
pub mod agent;
pub mod boot;
pub mod clock;
pub mod exception;
pub mod fdt;
pub mod ktest;
pub mod line;
pub mod options;
pub mod panic;
pub mod random;
pub mod smp;
pub mod speculation;
pub mod stats;
pub mod sync;

/// The kernel version, taken from the workspace version.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
