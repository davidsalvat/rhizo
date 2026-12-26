//! The kernel's audit records (design D18 of `add-cell-hierarchy`): one
//! ring of 64 KiB for all CPUs (`rhizo_control::audit::Ring`), which the
//! control kernel empties into `audit` frames for the host. Only a denial
//! or an administrative action records anything, so the hot paths pay
//! nothing; recording never waits for the host (a full ring drops and
//! counts). Cells are named by kernel identifier here; the control kernel
//! gives the host its own when the record leaves.

use crate::sync::Global;
pub use rhizo_control::audit::Kind;
use rhizo_control::audit::{Record, Ring};

static RING: Global<Ring> = Global::new(Ring::new());

/// Records `kind`, which the host caused, about kernel cell `cell` of the
/// domain whose root is kernel cell `domain` (0: none), with `detail` for
/// people (cut at `DETAIL_MAX` bytes). Repeated denials fold.
pub fn record(kind: Kind, cell: u32, domain: u32, detail: &[u8]) {
    let _ = recorded(kind, cell, domain, detail);
}

/// [`record`]; `false` if the ring dropped it.
pub fn recorded(kind: Kind, cell: u32, domain: u32, detail: &[u8]) -> bool {
    let now = crate::cell::now_ns();
    RING.with(|r| r.record(now, kind, cell, domain, detail))
}

/// [`record`] or [`caused`].
pub type Recorder = fn(Kind, u32, u32, &[u8]);

/// As [`record`], but for all a cell can bring about, by itself or by what
/// it makes others do, and for every refusal: such records fill at most
/// half of the ring.
pub fn caused(kind: Kind, cell: u32, domain: u32, detail: &[u8]) {
    let now = crate::cell::now_ns();
    RING.with(|r| r.caused(now, kind, cell, domain, detail));
}

/// Whether a record waits to leave.
#[cfg_attr(not(feature = "control"), allow(dead_code, reason = "control kernel"))]
pub fn pending() -> bool {
    let now = crate::cell::now_ns();
    RING.with(|r| r.pending(now))
}

/// The oldest record waiting to leave.
#[cfg_attr(
    not(any(feature = "control", feature = "ktest")),
    allow(dead_code, reason = "control kernel and in-kernel tests")
)]
pub fn take() -> Option<Record> {
    let now = crate::cell::now_ns();
    RING.with(|r| r.take(now))
}

/// Drops every record, those of the current second held back in a fold too,
/// which [`take`] would only give once that second is over: for a test that
/// then counts what it caused, as nothing else empties the ring in a test
/// build.
#[cfg(feature = "ktest")]
pub fn forget() {
    RING.with(|r| while r.take(u64::MAX).is_some() {});
}
