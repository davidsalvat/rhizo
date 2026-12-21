//! CPU profiles in the host (change `add-cpu-profile`): resolving a cell's
//! profile against this host's CPU, the feature sets profiles name, and
//! refusing what the CPU cannot keep.

use super::*;
use alloc::string::{String, ToString};
use rhizo_cell::cpu::{CANNOT_HIDE, Name, Needs, Profile, Seen, Views};
use rhizo_snapshot::Snapshot;

/// The feature sets cells see, each kept once: a cell's [`Profile`] names
/// one by its place, so a cell copies two bytes, not the words (design D2).
static VIEWS: Global<Views> = Global::new(Views::new());

/// What `profile` shows a cell.
pub(super) fn seen(profile: Profile) -> Seen {
    match profile.hides() {
        false => Seen {
            name: profile.name,
            features: None,
        },
        true => VIEWS.with(|v| v.seen(profile)),
    }
}

/// The profile that shows `seen`, if this CPU can keep it: one that hides
/// features needs a CPU that can hide them (design D3).
pub(super) fn profile(seen: Seen) -> Result<Profile, String> {
    if seen.features.is_none() {
        // No lock: what most cells, and every `host` one, take.
        return Ok(Profile {
            name: seen.name,
            view: 0,
        });
    }
    if !user::can_hide() {
        return Err(CANNOT_HIDE.to_string());
    }
    VIEWS
        .with(|v| v.profile(seen))
        .ok_or_else(|| "too many distinct CPU feature sets".to_string())
}

/// Records in `snapshot`, just captured, what `profile` let its cell see
/// on this CPU: everything it has, for a profile that hides nothing
/// (design D4).
pub(super) fn record(snapshot: &mut Snapshot, profile: Profile) {
    let seen = seen(profile);
    snapshot.set_cpu(Seen {
        name: seen.name,
        features: Some(seen.recorded(user::cpu_features())),
    });
}

/// The profile a cell restored from `snapshot` keeps on this CPU, or why
/// it cannot keep it: features the CPU lacks, or hiding features where
/// the CPU cannot (design D5). A `host` cell suspended here (`here`) saw
/// this CPU and hides nothing: it keeps `host` without a word compared
/// (`cell.resume`).
pub(super) fn kept(snapshot: &Snapshot, here: bool) -> Result<Profile, String> {
    if here && snapshot.cpu_name() == Name::Host {
        return Ok(Profile::HOST);
    }
    let recorded = snapshot.cpu();
    let (name, machine) = (recorded.name, user::MACHINE);
    match Seen::loaded(name, recorded.features, user::cpu_features()) {
        Ok(seen) => profile(seen),
        Err(missing) => Err(Needs {
            name,
            missing,
            machine,
        }
        .to_string()),
    }
}

impl Host {
    /// Gives cell `id`, which has not run yet, the CPU profile `name`
    /// (`run --cpu-profile`, design D2), or says why this CPU cannot keep
    /// it. `None` if there is no such cell.
    #[cfg_attr(
        not(feature = "ktest"),
        allow(
            dead_code,
            reason = "used by in-kernel tests; `run --cpu-profile` (task 4.2) adds the control kernel"
        )
    )]
    pub fn set_cpu_profile(&mut self, id: u32, name: Name) -> Option<Result<(), String>> {
        let made = profile(Seen::resolve(name, user::MACHINE, user::cpu_features()));
        self.with_live(id, |l| {
            l.cell.cpu = made?;
            Ok(())
        })
    }

    /// Whether this CPU can keep the profile `snapshot` records, or why
    /// not: what a resume or load of it would refuse (design D5).
    #[cfg_attr(
        not(feature = "ktest"),
        allow(
            dead_code,
            reason = "used by in-kernel tests; the control kernel's refusals (task 4.2) add it"
        )
    )]
    pub fn cpu_kept(snapshot: &Snapshot) -> Result<(), String> {
        kept(snapshot, false).map(|_| ())
    }

    /// What cell `id`'s CPU profile shows it, if it is live.
    #[cfg_attr(
        not(feature = "ktest"),
        allow(dead_code, reason = "used by in-kernel tests")
    )]
    pub fn cpu_seen(&mut self, id: u32) -> Option<Seen> {
        self.with_live(id, |l| seen(l.cell.cpu))
    }
}
