//! The Rhizo kernel.
//!
//! Boot flow: the hypervisor enters the architecture's entry code in
//! `arch::boot` (PVH on x86_64, the arm64 Image header on AArch64), which
//! switches to the higher half and calls [`kernel_main`].

#![no_std]
#![no_main]

extern crate alloc;

mod arch;
#[cfg(feature = "cells")]
mod audit;
#[cfg(feature = "cells")]
mod balloon;
#[cfg(feature = "cells")]
mod cell;
#[cfg(feature = "control")]
mod control;
#[cfg(feature = "cells")]
mod cost;
#[cfg(feature = "cells")]
mod disk;
mod heap;
mod memory;
#[cfg(feature = "cells")]
mod prof;
#[cfg(feature = "cells")]
mod smp;
#[cfg(feature = "control")]
mod stack;
mod sync;
#[cfg(feature = "ktest")]
mod tests;
#[cfg(feature = "control")]
mod vsock;
#[cfg(feature = "cells")]
mod wire;
#[cfg(any(feature = "ktest", feature = "bench-cell"))]
mod workloads;

use arch::console::BootConsole;
use arch::power::Machine;
use rhizo_core::options::BootOptions;
use rhizo_core::panic::SourceLocation;
use rhizo_hal::{ExitStatus, Power};

/// First Rust code to run, called by the boot trampoline on the kernel stack.
///
/// `boot_arg` is what the boot protocol passes (PVH `hvm_start_info` on
/// x86_64, the device tree on AArch64, both physical addresses), and
/// `entry_cycles` the cycle counter read at the first kernel instruction.
#[unsafe(no_mangle)]
pub extern "C" fn kernel_main(boot_arg: u64, entry_cycles: u64) -> ! {
    #[cfg(feature = "control")]
    stack::paint();
    arch::boot::record(boot_arg, entry_cycles);
    // Stage-1 tables map physical memory below 4 GiB at the direct map, so the
    // command line can be read before memory setup.
    let mut cmdline = [0u8; 256];
    let options = BootOptions::parse(arch::platform::cmdline(&mut cmdline));
    arch::console::init(options.console);
    arch::power::init(options.exit);
    let mut console = BootConsole;
    rhizo_core::boot::print_banner(&mut console);

    arch::cpu::init();
    let summary = memory::init();
    rhizo_core::boot::report_memory(
        &mut console,
        summary.usable,
        summary.free,
        summary.page_table_frames,
    );

    #[cfg(feature = "cells")]
    memory::leave_free(options.leave_free);

    let ready = {
        use rhizo_hal::CycleCounter;
        arch::timer::Counter.cycles()
    };
    rhizo_core::boot::report_ready(&mut console, entry_cycles, ready);

    // Builds that run cells set up preemption and the other CPUs.
    #[cfg(feature = "cells")]
    rhizo_core::boot::report_cpus(
        &mut console,
        cell::init(options.smp, options.clear_buffers, options.tags),
    );

    #[cfg(all(feature = "ktest", target_arch = "x86_64"))]
    cell::shout(format_args!("turn={}", arch::user::turn()));
    #[cfg(feature = "ktest")]
    let status = rhizo_core::ktest::run(
        &mut console,
        &[tests::chosen(&cmdline), arch::tests::ALL],
        options.shard,
        || {
            cell::check_kept_images("after a test");
            cell::take_unannounced()
        },
    );

    #[cfg(feature = "bench-cell")]
    cell::bench(&mut console);

    #[cfg(not(feature = "ktest"))]
    let status = {
        let elapsed = ready.saturating_sub(entry_cycles);
        rhizo_core::boot::report_boot_complete(
            &mut console,
            elapsed,
            arch::timer::cycles_to_ns(elapsed),
        );
        ExitStatus::Success
    };

    // A control kernel serves the host until it asks for the power off.
    #[cfg(feature = "control")]
    control::serve();

    Machine.exit(status)
}

#[panic_handler]
fn panic(info: &core::panic::PanicInfo<'_>) -> ! {
    // A fresh handle is safe here: the console is stateless after init (on
    // several CPUs, lines may interleave).
    let mut console = BootConsole;
    let location = info.location().map(|loc| SourceLocation {
        file: loc.file(),
        line: loc.line(),
        column: loc.column(),
    });
    rhizo_core::panic::report_panic(&mut console, info.message(), location);
    Machine.exit(ExitStatus::Failure)
}
