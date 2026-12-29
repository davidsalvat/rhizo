//! The host's requests on volumes (protocol version 16, designs D8 and D9
//! of `add-volumes`), and those that wait for the store's disk: a volume is
//! attached before the cell that gets it is made, granted or resumed, and a
//! save waits for the commits its file will name.
//!
//! Such a request waits aside while cells run and other requests are
//! answered. The store does one thing at a time, in the order they came;
//! those that need nothing more of it do not wait for the others, and
//! `volumes` only until the store's table is read. One is executed
//! whole once what it needs is there, so its checks are those of that
//! moment, and refused or not, no volume stays attached for no cell.

use super::{Body, Entry, Error, Place, Server, grants};
use crate::audit::{self, Kind};
use crate::cell::{self, VolumeError};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use rhizo_cap::Object;
use rhizo_control::{Grantable, Request, VolumeBind, VolumeInfo, VolumeRoom, VolumeShape, rights};
use rhizo_fs::BLOCK;
use rhizo_fs::store::attach::TableError;
use rhizo_fs::store::format::Shape;
use rhizo_snapshot::{HandleKind, Handles};

/// Requests that may wait at once.
const WAITING: usize = 32;

/// A request that waits for the disk.
pub(super) struct Waiting {
    id: u32,
    request: Request,
    /// When it came, in cycles.
    since: u64,
    /// The store does something for it, and has not said how that ended.
    asked: bool,
    /// The commits it waits for, once it asked for them.
    commits: Option<cell::Commits>,
}

/// Why a request on volume `name` was refused, for people.
pub(super) fn volume_error(name: &[u8], e: VolumeError) -> (Error, String) {
    let name = String::from_utf8_lossy(name);
    let mib = |bytes: u64| bytes.div_ceil(1 << 20);
    let (error, why) = match e {
        VolumeError::Table(TableError::NotFound) => (Error::Invalid, "no such volume".into()),
        VolumeError::Table(TableError::Exists) => (Error::Invalid, "it exists already".into()),
        VolumeError::Table(TableError::Invalid) => (
            Error::Invalid,
            "not a name or a size a volume can have".into(),
        ),
        VolumeError::Table(TableError::Full) => (
            Error::Failed,
            "the store has no room for it, or holds as many volumes as it can".into(),
        ),
        VolumeError::Table(TableError::Smaller) => (
            Error::Invalid,
            "it can hold more than that already, and a volume only grows".into(),
        ),
        VolumeError::Table(TableError::Largest(most)) => (
            Error::Invalid,
            format!(
                "it was made to grow to {} MiB and {} files at most",
                (u64::from(most.blocks) * BLOCK as u64) >> 20,
                most.files
            ),
        ),
        VolumeError::NoDisk => (Error::Failed, "this VM has no store".into()),
        VolumeError::Disk => (Error::Failed, "the store's disk failed".into()),
        VolumeError::Busy => (Error::Failed, "the store is busy".into()),
        VolumeError::Refused(why) => (Error::Failed, format!("the store is refused: {why:?}")),
        VolumeError::Attached(true) => (Error::Invalid, "a cell holds it".into()),
        VolumeError::Attached(false) => (Error::Failed, "it is not attached".into()),
        VolumeError::NoMemory { needs, left } => (
            Error::NoMemory,
            format!(
                "it needs {} MiB of memory, and {} are left for volumes",
                mib(needs),
                left >> 20
            ),
        ),
        VolumeError::Grant(rhizo_cap::Error::Exists) => (
            Error::Invalid,
            "the cell holds it already, or has that label taken".into(),
        ),
        VolumeError::Grant(rhizo_cap::Error::Invalid) => (
            Error::Invalid,
            "not a label (1 to 64 bytes, no `/`), or not a directory it can appear at".into(),
        ),
        VolumeError::Grant(e) => grants::grant_error(e),
        VolumeError::Unrecorded => (
            Error::Invalid,
            "the snapshot records no volume under that label".into(),
        ),
        VolumeError::Other => (
            Error::Invalid,
            "it is not the volume the snapshot records".into(),
        ),
        VolumeError::Older { recorded, last } => (
            Error::Invalid,
            format!("its last commit is {last}, older than the snapshot's {recorded}"),
        ),
    };
    (error, format!("volume `{name}`: {why}"))
}

/// Checks the volumes to bind to a loaded cell against what its snapshot
/// `recorded`.
pub(super) fn recorded(recorded: &Handles, bind: &[VolumeBind]) -> Result<(), (Error, String)> {
    let volumes = || {
        let all = recorded.handles.iter();
        all.filter(|h| matches!(h.kind, HandleKind::Volume { .. }))
    };
    match bind
        .iter()
        .find(|b| !volumes().any(|h| h.label.as_bytes() == b.label))
    {
        Some(b) => Err((
            Error::Invalid,
            format!(
                "the snapshot records no volume `{}`",
                String::from_utf8_lossy(&b.label)
            ),
        )),
        None => Ok(()),
    }
}

/// `binds` as the host takes them.
pub(super) fn host_binds(binds: &[VolumeBind]) -> Vec<cell::VolumeBind> {
    let bind = |b: &VolumeBind| cell::VolumeBind {
        label: b.label.clone(),
        name: b.name.clone(),
        write: b.write,
    };
    binds.iter().map(bind).collect()
}

/// Why `binds` refused a load or a resume, if a volume did.
pub(super) fn refused_volume(binds: &cell::Binds<'_>) -> Option<(Error, String)> {
    let (label, e) = binds.volume_refused.as_ref()?;
    let bound = binds.volumes.iter().find(|b| b.label == *label);
    let name = bound.map_or(&label[..], |b| &b.name);
    let (error, why) = volume_error(name, *e);
    let label = String::from_utf8_lossy(label);
    Some((error, format!("binding `{label}`: {why}")))
}

impl Server {
    /// Takes request `id`, which came at cycle `since`: given back if it can
    /// be executed now or is refused, `None` if it waits for the store's
    /// disk. One transfer of a scope waits at most, and scoped ones never
    /// take the last place.
    pub(super) fn take(
        &mut self,
        id: u32,
        request: Request,
        since: u64,
    ) -> Option<Result<Request, (Error, String)>> {
        let mut w = Waiting {
            id,
            request,
            since,
            asked: false,
            commits: None,
        };
        let mine = super::transfer_of(&w.request).flatten();
        let first = self.stored.is_empty();
        let why = match self.ready(&mut w, first) {
            Ok(true) => return Some(Ok(w.request)),
            Ok(false)
                if mine.is_some()
                    && self
                        .stored
                        .iter()
                        .any(|o| super::transfer_of(&o.request).flatten() == mine) =>
            {
                (Error::Full, "a transfer of this scope waits already".into())
            }
            Ok(false) if self.stored.len() >= WAITING - usize::from(mine.is_some()) => (
                Error::Full,
                "too many requests wait for the store: ask again later".into(),
            ),
            Ok(false) => {
                self.stored.push_back(w);
                return None;
            }
            Err(e) => e,
        };
        self.release(&w.request);
        Some(Err(why))
    }

    /// Goes on with the requests that wait, if the store has news, and
    /// begins those that need nothing more of it, a transfer once none
    /// moves: the others go past it. Returns whether one moves.
    pub(super) fn go_on(&mut self) -> bool {
        let transfer = |w: &Waiting| super::transfer_of(&w.request).is_some();
        // A transfer may have waited for the one that moved, not the store.
        if self.stored.is_empty()
            || !cell::volume_news(true)
                && (self.moving.is_some() || !self.stored.iter().any(transfer))
        {
            return self.moving.is_some();
        }
        let (mut i, mut first) = (0, true);
        while let Some(mut w) = self.stored.remove(i) {
            // One at a time asks the store: another would lose the result.
            let turn = first && !self.stored.iter().any(|o| o.asked);
            let request = match self.ready(&mut w, turn) {
                Ok(true) if self.moving.is_none() || !transfer(&w) => Ok(w.request),
                Ok(ready) => {
                    first &= ready;
                    self.stored.insert(i, w);
                    i += 1;
                    continue;
                }
                Err(e) => {
                    self.release(&w.request);
                    Err(e)
                }
            };
            self.begin(w.id, request, w.since);
        }
        self.moving.is_some()
    }

    /// Drops the requests that wait, as the host that asked is gone, with
    /// what they had done.
    pub(super) fn forget_stored(&mut self) {
        if !self.stored.is_empty() {
            cell::abandon_volume_request();
        }
        for w in core::mem::take(&mut self.stored) {
            self.release(&w.request);
        }
    }

    /// Detaches the volumes attached for `request` that no cell holds.
    pub(super) fn release(&mut self, request: &Request) {
        let names = self.names(request);
        self.release_all(&names);
    }

    /// Detaches those of `names` that no cell holds, but those that the load
    /// that moves, or a run on its way, is to give one: a request that waits attaches again what
    /// it misses.
    pub(super) fn release_all(&mut self, names: &[Vec<u8>]) {
        if names.is_empty() {
            return;
        }
        let mut wanted = self.moving.as_ref().map_or(Vec::new(), |m| m.names(self));
        for s in &self.starts {
            wanted.extend(s.run.volumes.iter().map(|v| v.name.clone()));
        }
        for name in names.iter().filter(|n| !wanted.contains(n)) {
            self.host.release_volume(name);
        }
    }

    /// The volumes that have to be attached before `request` is executed.
    pub(super) fn names(&self, request: &Request) -> Vec<Vec<u8>> {
        let bound = |b: &[VolumeBind]| b.iter().map(|b| b.name.clone()).collect();
        match request {
            Request::Run(run) => run.volumes.iter().map(|v| v.name.clone()).collect(),
            Request::Load { bind_volume, .. } => bound(bind_volume),
            Request::Resume(cell) => {
                let pending = self.at(*cell).and_then(|e| e.pending.as_ref());
                pending.map_or(Vec::new(), |p| bound(&p.bind_volume))
            }
            Request::Grant {
                object: Grantable::Volume { name, .. },
                ..
            } => Vec::from([name.clone()]),
            _ => Vec::new(),
        }
    }

    /// Whether `w` can be executed now; else does the next step towards it,
    /// if it is its turn (`first`): one of the store's at a time, whose
    /// result only the request that asked takes.
    fn ready(&mut self, w: &mut Waiting, first: bool) -> Result<bool, (Error, String)> {
        // What a scoped client may ask that waits is a save; the rest is
        // refused, or is the host's to have prepared, as it is executed.
        let request = match &w.request {
            Request::Scoped {
                root,
                request,
                save: true,
            } => match &**request {
                r @ (Request::Save { cell, .. }
                | Request::SaveViews { cell, .. }
                | Request::SaveTree { cell, .. })
                    if self.at(*root).is_some_and(|e| self.inside(e.cell, *cell)) =>
                {
                    r
                }
                _ => return Ok(true),
            },
            Request::Scoped { .. } => return Ok(true),
            request => request,
        };
        // Only what can be saved is waited for: the rest is refused.
        let saved = |s: &Self, cell: u32| {
            let e = s.at(cell);
            e.filter(|e| matches!(e.place, Place::Suspended(_) | Place::Template(_)))
                .map(|e| e.cell)
        };
        let name = match request {
            Request::Volumes if !w.asked && cell::volumes_known() => return Ok(true),
            Request::Volumes => &[][..],
            Request::VolumeCreate { name, .. }
            | Request::VolumeGrow { name, .. }
            | Request::VolumeRemove(name) => name,
            Request::Save { cell, .. } | Request::SaveViews { cell, .. } => {
                let cells: Vec<u32> = saved(self, *cell).into_iter().collect();
                return self.committed(&mut w.commits, &cells);
            }
            Request::SaveTree { cell, .. } => {
                let top = saved(self, *cell);
                let cells = top.and_then(|c| self.host.tree().subtree(c).ok());
                let cells = cells.unwrap_or_default();
                return self.committed(&mut w.commits, &cells);
            }
            _ => {
                let names = self.names(request);
                return self.attached(&names, &mut w.asked, first);
            }
        };
        if w.asked {
            return match cell::volume_result() {
                Some(over) => over.map(|_| true).map_err(|e| volume_error(name, e)),
                None => Ok(false),
            };
        }
        if !first {
            return Ok(false);
        }
        let started = match request {
            Request::VolumeCreate { shape: s, most, .. } => {
                let shape = Shape {
                    blocks: s.blocks,
                    files: s.files,
                    cache: s.cache,
                };
                self.host.create_volume(name, shape, *most)
            }
            Request::VolumeGrow { blocks, files, .. } => {
                let given = |n: u32| (n != 0).then_some(n);
                self.host.grow_volume(name, given(*blocks), given(*files))
            }
            Request::VolumeRemove(_) => self.host.remove_volume(name),
            _ => self.host.read_volumes(),
        };
        under_way(name, started, &mut w.asked)
    }

    /// Whether volumes `names` are attached; else starts, if it is the
    /// request's turn, attaching one that is not (`asked`: it did).
    fn attached(
        &mut self,
        names: &[Vec<u8>],
        asked: &mut bool,
        first: bool,
    ) -> Result<bool, (Error, String)> {
        let over = match *asked {
            true => cell::volume_result(),
            false => None,
        };
        *asked &= over.is_none();
        for name in names {
            if cell::volume_attached(name) {
                continue;
            }
            // The one whose attach ended is the first that is missing.
            if let Some(Err(e)) = over {
                return Err(volume_error(name, e));
            }
            return match first && !*asked {
                true => under_way(name, self.host.attach_volume(name), asked),
                false => Ok(false),
            };
        }
        Ok(true)
    }

    /// Whether the volumes that kernel cells `cells` hold are durable as
    /// they were when this was first asked, for `commits`.
    fn committed(
        &mut self,
        commits: &mut Option<cell::Commits>,
        cells: &[u32],
    ) -> Result<bool, (Error, String)> {
        let failed = |_| {
            let why = "the disk of a volume it holds failed, and the file would name changes that \
                       are lost: revoke its grant to save it without";
            (Error::Failed, String::from(why))
        };
        if commits.is_none() {
            *commits = Some(self.host.ask_commits(cells).map_err(failed)?);
        }
        let commits = commits.as_ref().expect("asked for");
        cell::commits_durable(commits).map_err(failed)
    }

    /// Grants kernel cell `holder` volume `name`, attached by now, at `at`;
    /// returns the grant.
    pub(super) fn give_volume(
        &mut self,
        holder: u32,
        (name, at): (&[u8], &[u8]),
        given: u16,
        label: &[u8],
    ) -> Result<u32, (Error, String)> {
        if given & rights::READ == 0 {
            let why = "a grant on a volume holds the right `read`";
            return Err((Error::Invalid, why.into()));
        }
        let write = given & rights::WRITE != 0;
        self.host
            .grant_attached_volume(name, holder, at, write, label)
            .map_err(|e| volume_error(name, e))
    }

    /// Audits the grants on volumes that kernel cells `cells` hold, made
    /// `how`.
    pub(super) fn audit_volumes(&mut self, cells: &[u32], how: &str) {
        let made = cell::volumes_made();
        for (g, x) in self.host.grant_list() {
            let Object::View(v) = x.object() else {
                continue;
            };
            let Some(volume) = made.iter().find(|m| m.view == Some(v)) else {
                continue;
            };
            if !cells.contains(&x.holder()) {
                continue;
            }
            let detail = format!(
                "grant {g}: volume `{}`, rights {}, label `{}`{how}",
                String::from_utf8_lossy(&volume.entry.name),
                rights::text(x.rights().bits()),
                String::from_utf8_lossy(x.label().as_bytes()),
            );
            audit::record(Kind::Granted, x.holder(), 0, detail.as_bytes());
        }
    }

    /// Takes back the volumes bound to kernel cell `cell`, which does not
    /// get its place.
    pub(super) fn unbind_volumes(&mut self, cell: u32) {
        for (g, x) in self.host.grant_list() {
            if x.holder() == cell && matches!(x.object(), Object::View(v) if cell::is_volume(v)) {
                let _ = self.host.revoke(rhizo_cap::Actor::Host, g);
            }
        }
    }
}

/// What was started for volume `name`: it is waited for (`asked`), and so
/// is what keeps the store busy.
fn under_way(
    name: &[u8],
    started: Result<(), VolumeError>,
    asked: &mut bool,
) -> Result<bool, (Error, String)> {
    *asked = started.is_ok();
    match started {
        Ok(()) | Err(VolumeError::Busy) => Ok(false),
        Err(e) => Err(volume_error(name, e)),
    }
}

/// Whether loaded cell `e`, not resumed yet, is to get volumes.
pub(super) fn waits_for_volumes(e: &Entry) -> bool {
    matches!(e.place, Place::Suspended(_))
        && e.pending
            .as_ref()
            .is_some_and(|p| !p.bind_volume.is_empty())
}

/// `volumes`: those of the store, or `name` alone.
pub(super) fn made(name: Option<&[u8]>) -> Body {
    let row = |v: cell::Made| VolumeInfo {
        name: v.entry.name,
        shape: VolumeShape {
            blocks: v.entry.shape.blocks,
            files: v.entry.shape.files,
            cache: v.entry.shape.cache,
        },
        held: v.view,
        room: Some(VolumeRoom {
            blocks: v.entry.room.blocks,
            files: v.entry.room.files,
            used: v.used,
        }),
    };
    let mut made = cell::volumes_made();
    made.retain(|v| name.is_none_or(|n| v.entry.name == n));
    Body::Volumes(made.into_iter().map(row).collect())
}
