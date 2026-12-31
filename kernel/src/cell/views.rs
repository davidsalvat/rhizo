//! Views in the host (spec `files`, shared file views; design D11 of
//! `add-cell-hierarchy`, task 3.3): the host's grants of snapshot views
//! and live views, the volumes behind live views with the kernel's lock,
//! what a revocation or a cell's end does to them, and a viewer's snapshot
//! exported with its views.
//!
//! A snapshot view leaves no grant: its subtree flows once, from its owner
//! to its receiver, like a message, so the exposure check of that edge
//! runs at the grant (design D8) and nothing is left to revoke. A live
//! view is an object of the grant table, [`Object::View`], numbered by the
//! kernel: its owner holds a grant on it with no label, read and write,
//! and each receiver one with the rights and label it was given; data
//! flows from each holder that writes to each holder that reads. The
//! volume's room is set aside from the owner's memory at its first share.
//! Revoking a receiver's grant unmounts its view; the view ends, every
//! receiver's with it, once no owner's grant is left (its owner ended, or
//! the host revoked its grant). An owner, one of the owner's copies among
//! them, whose grant goes while it lives keeps the files, a copy of its own
//! from then on (design D11, "as built").
//!
//! A volume on disk in use is a live view too (design D7 of `add-volumes`,
//! module `volumes`): the host is its owner, so no grant on it is an
//! owner's, no cell's memory is set aside for it, and it ends with its last
//! grant.
//!
//! Lock order: the sockets' lock ([`NET`]) before the views' table
//! ([`VIEWS`]), each volume's lock last; the table is taken by the host
//! only, never by a system call.

use super::*;
use rhizo_cap::{Actor, Ask, Error as CapError, Label, Object, Rights};
use rhizo_fs::{Lock, Tables, Tree, Volume};
use rhizo_snapshot::{HandleKind, Handles};

/// A volume's lock: the kernel's spinlock across CPUs. A volume holds no
/// view, so its lock is taken last and never twice (`rhizo_fs::Lock`).
struct Spin(Global<Tree>);

impl Lock for Spin {
    fn with(&self, f: &mut dyn FnMut(&mut Tables)) {
        self.0.with(|t| f(t.tables()));
    }

    fn tree(&self, f: &mut dyn FnMut(&mut Tree)) -> bool {
        self.0.with(f);
        true
    }

    fn copy(&self) -> Option<Box<dyn Lock>> {
        let tree = self.0.with(Tree::copy);
        Some(Box::new(Spin(Global::new(tree))))
    }

    fn freed(&self, cell: u32) {
        lock_freed(cell);
    }
}

pub(super) fn spin(tree: Tables) -> Box<dyn Lock> {
    Box::new(Spin(Global::new(Tree::new(tree))))
}

/// A live view the kernel numbered: its volume, and the bytes of its
/// owner's memory set aside for it.
struct View {
    id: u32,
    volume: Volume,
    room: u64,
    /// Whether the volume is on disk.
    stored: bool,
}

/// The live views with grants on them, and the last number given.
struct Views {
    last: u32,
    live: Vec<View>,
    /// Cells and templates to end: each lost a view without the memory for
    /// tables of its own (design D3 of `bound-file-copies`).
    to_end: Vec<u32>,
    /// Whether [`Host::end_without_tables`] ends them already.
    ending: bool,
}

static VIEWS: Global<Views> = Global::new(Views {
    last: 0,
    live: Vec::new(),
    to_end: Vec::new(),
    ending: false,
});

/// The volume of live view `v`, while grants hold it.
fn volume(v: u32) -> Option<Volume> {
    VIEWS.with(|t| t.live.iter().find(|x| x.id == v).map(|x| x.volume.clone()))
}

/// Whether live view `v` is of a volume on disk.
pub(super) fn stored(v: u32) -> bool {
    VIEWS.with(|t| t.live.iter().any(|x| x.id == v && x.stored))
}

/// A number no live view had in this boot; `None` once they run out. Grants
/// name a view by it, so one used twice would give the holder of a view the
/// files of another (change `never-renumber-a-view`).
pub(super) fn view_number() -> Option<u32> {
    VIEWS.with(|t| {
        t.last = t.last.checked_add(1)?;
        Some(t.last)
    })
}

/// Makes `last` the last number given; returns what it was.
#[cfg(feature = "ktest")]
pub fn set_last_view(last: u32) -> u32 {
    VIEWS.with(|t| core::mem::replace(&mut t.last, last))
}

/// Enters live view `id` of `volume`, with `room` bytes set aside by its
/// owner, or on disk (`stored`).
pub(super) fn enter_view(id: u32, volume: Volume, room: u64, stored: bool) {
    VIEWS.with(|t| {
        SHARED.store(true, Ordering::Relaxed);
        t.live.push(View {
            id,
            volume,
            room,
            stored,
        });
    })
}

/// Whether any live view is shared: while none is, suspends and resumes
/// do not look at the table. Changed with the table locked.
static SHARED: AtomicBool = AtomicBool::new(false);

/// Every live view's number and volume.
pub(super) fn all_volumes() -> Vec<(u32, Volume)> {
    if !SHARED.load(Ordering::Relaxed) {
        return Vec::new();
    }
    VIEWS.with(|t| t.live.iter().map(|x| (x.id, x.volume.clone())).collect())
}

/// What a grant table's callback reports of a grant gone that was on a
/// live view: the view, its holder, and whether it was an owner's.
pub(super) type ViewGone = (u32, u32, bool);

/// [`ViewGone`] of grant `x`, if it is on a live view.
pub(super) fn view_gone(x: &rhizo_cap::Grant) -> Option<ViewGone> {
    match x.object() {
        Object::View(v) => Some((v, x.holder(), is_owner(x))),
        _ => None,
    }
}

/// Whether grant `x` is a live view's owner's: the only one with no label.
fn is_owner(x: &rhizo_cap::Grant) -> bool {
    x.label().as_bytes().is_empty()
}

/// The grant table's answer for a refusal of the files.
pub(super) fn refused(e: rhizo_fs::Error) -> CapError {
    match e {
        rhizo_fs::Error::NotFound => CapError::NotFound,
        rhizo_fs::Error::Exists => CapError::Exists,
        rhizo_fs::Error::NoSpace => CapError::NoMemory,
        _ => CapError::Invalid,
    }
}

/// The key a snapshot records for grant `g` on a view held by `holder`
/// with `rights`, as for a cell handle: only this boot finds it again.
pub(super) fn view_key(net: &Net, g: u32, holder: u32, rights: Rights) -> u64 {
    net.seal(&[u64::from(g), u64::from(holder), u64::from(rights.bits())])
}

/// Whether a change to `fs` may copy its tables: they are its own, or the
/// memory for them is `held`; `Err` with what they take.
fn tables_held(fs: &Fs, held: bool) -> Result<(), u64> {
    match fs.own_cost().0 {
        bytes if bytes > 0 && !held => Err(bytes),
        _ => Ok(()),
    }
}

/// Runs `op`, which takes locks of `live` in volumes away with their views,
/// on its files: its memory no longer counts them.
pub(super) fn without_locks<R>(live: &mut Live, op: impl FnOnce(&mut Fs) -> R) -> R {
    let _ = live.fs.one(); // its own again, of a crew of one
    if !live.fs.sole().locks_volumes() {
        return op(live.fs.sole_mut());
    }
    let before = live.fs.sole().volume_locks_charged();
    let done = op(live.fs.sole_mut());
    let after = live.fs.sole().volume_locks_charged();
    live.frames.credit(before - after);
    done
}

impl Host {
    /// Grants live cell `receiver` a snapshot view of live cell `owner`'s
    /// directory `path`, mounted read-only at `at` (spec `files`, snapshot
    /// views): a copy-on-write copy of the subtree as it is now. Refused
    /// as the exposure check refuses the flow from `owner` to `receiver`
    /// (design D8), with `NotFound` if either is not live or `path` is
    /// missing, `Invalid` for a receiver that is the owner or a path the
    /// files refuse (design D11, as built in tasks 3.1 and 3.2).
    #[cfg_attr(
        not(any(feature = "ktest", feature = "bench-cell")),
        allow(dead_code, reason = "used by in-kernel tests and benchmarks")
    )]
    pub fn grant_snapshot_view(
        &mut self,
        owner: u32,
        path: &[u8],
        receiver: u32,
        at: &[u8],
    ) -> Result<(), CapError> {
        if owner == receiver {
            return Err(CapError::Invalid);
        }
        self.with_handles(|_, tree, grants| grants.admits_flow(tree, owner, receiver))?;
        let view = self
            .with_live(owner, |l| l.fs.look(|t| t.snapshot(path)))
            .ok_or(CapError::NotFound)?
            .map_err(refused)?;
        self.with_live(receiver, |l| {
            changes::count_names(l, |l| l.fs.on(|t| t.mount_snapshot(at, &view)))?;
            l.cell.exposed = true;
            Ok(())
        })
        .ok_or(CapError::NotFound)?
        .map_err(refused)
    }

    /// Makes live cell `owner`'s directory `path` a live view (spec
    /// `files`, live views); returns its number. The first time, its
    /// subtree moves into a volume mounted back where it was, `room` bytes
    /// of `owner`'s memory are set aside for the volume to grow by,
    /// whoever writes (`NoMemory` if its limit cannot hold them), and
    /// `owner` holds the view's owner's grant. After that, the same view,
    /// its room as it was.
    #[cfg_attr(
        not(any(feature = "ktest", feature = "bench-cell")),
        allow(dead_code, reason = "used by in-kernel tests and benchmarks")
    )]
    pub fn share_view(&mut self, owner: u32, path: &[u8], room: u64) -> Result<u32, CapError> {
        // Taken first, and left unused if the view has one: past here
        // nothing is undone for lack of it.
        let v = view_number().ok_or(CapError::NoMemory)?;
        let volume = self
            .with_live(owner, |l| {
                if !l.frames.charge(room) {
                    return Err(CapError::NoMemory);
                }
                l.fs.on(|t| t.share(path, spin)).map_err(|e| {
                    l.frames.credit(room);
                    refused(e)
                })
            })
            .ok_or(CapError::NotFound)??;
        let known = VIEWS.with(|t| t.live.iter().find(|x| x.volume.same(&volume)).map(|x| x.id));
        if let Some(v) = known {
            self.with_live(owner, |l| l.frames.credit(room));
            return Ok(v);
        }
        volume.set_limit(volume.charged().saturating_add(room));
        enter_view(v, volume, room, false);
        let ask = Ask {
            rights: Rights::READ.union(Rights::WRITE),
            holder: owner,
            ..Ask::default()
        };
        let made = self.with_handles(|net, tree, grants| {
            grants.grant(tree, net.channels(), Actor::Host, Object::View(v), ask)
        });
        if let Err(e) = made {
            self.views_gone(&[(v, owner, true)]);
            return Err(e);
        }
        Ok(v)
    }

    /// Grants live cell `receiver` live view `view`, read-only or with
    /// `write`, mounted at `at` and named `label` in its snapshots;
    /// returns the grant. Refused as the grant table refuses it (the
    /// exposure check of design D8 on every flow it adds, the bounds),
    /// with `NotFound` for no such view or a receiver not live, `Exists`
    /// if it holds the view already, `Invalid` for no label or a mount
    /// point the files refuse.
    #[cfg_attr(
        not(any(feature = "ktest", feature = "bench-cell")),
        allow(dead_code, reason = "used by in-kernel tests and benchmarks")
    )]
    pub fn grant_view(
        &mut self,
        view: u32,
        receiver: u32,
        at: &[u8],
        write: bool,
        label: &[u8],
    ) -> Result<u32, CapError> {
        let volume = volume(view).ok_or(CapError::NotFound)?;
        let (g, owners) = self.view_grant(view, receiver, write, label)?;
        let mounted = self.with_live(receiver, |l| {
            changes::count_names(l, |l| l.fs.on(|t| t.mount_live(at, &volume, write)))?;
            l.cell.exposed = true;
            Ok(())
        });
        if let Some(Err(_)) | None = mounted {
            let _ = self.with_handles(|_, tree, grants| {
                grants.revoke(tree, Actor::Host, g, &mut |_, _| {})
            });
            return Err(mounted.map_or(CapError::NotFound, |r| refused(r.unwrap_err())));
        }
        // What it writes reaches the owners (design D22, their sticky bit).
        if write {
            for owner in owners {
                self.with_live(owner, |l| l.cell.exposed = true);
            }
        }
        Ok(g)
    }

    /// The grant of [`grant_view`](Self::grant_view), nothing mounted, and
    /// the owners of `view`.
    pub(super) fn view_grant(
        &mut self,
        view: u32,
        receiver: u32,
        write: bool,
        label: &[u8],
    ) -> Result<(u32, Vec<u32>), CapError> {
        let label = Label::new(label)?;
        if label.as_bytes().is_empty() {
            return Err(CapError::Invalid);
        }
        let rights = match write {
            true => Rights::READ.union(Rights::WRITE),
            false => Rights::READ,
        };
        let object = Object::View(view);
        self.with_handles(|net, tree, grants| {
            if grants.held_by(receiver).any(|(_, x)| x.object() == object) {
                return Err(CapError::Exists);
            }
            let ask = Ask {
                rights,
                holder: receiver,
                label,
                ..Ask::default()
            };
            let g = grants.grant(tree, net.channels(), Actor::Host, object, ask)?;
            let owners: Vec<u32> = grants
                .on(object)
                .filter(|(_, x)| is_owner(x))
                .map(|(_, x)| x.holder())
                .collect();
            Ok((g, owners))
        })
    }

    /// Grants on live views went (revoked, or their holder left): each
    /// receiver still live loses its mount, and a view no owner's grant
    /// holds any more ends, with every receiver's grant on it. The room of
    /// a view an owner lost goes back to that owner, if live.
    pub(super) fn views_gone(&mut self, gone: &[ViewGone]) {
        let (mut open, mut last) = (Vec::new(), None);
        for &(v, holder, owner) in gone {
            match volume(v) {
                Some(volume) if owner => open.extend(self.keep_own(holder, &volume, &mut last)),
                Some(volume) => self.unmount(holder, &volume),
                None => {}
            }
        }
        // What the owners had open there: closed once, after the last of
        // them took its copy, or each would copy the tables again.
        drop((open, last));
        let mut ended: Vec<(u32, Option<u32>)> = Vec::new();
        for &(v, holder, owner) in gone {
            if ended.iter().any(|e| e.0 == v) {
                continue;
            }
            let stored = stored(v);
            let owned = self.with_handles(|_, _, grants| {
                let mut on = grants.on(Object::View(v));
                on.any(|(_, x)| stored || is_owner(x))
            });
            if !owned {
                ended.push((v, owner.then_some(holder)));
            }
        }
        for (v, owner) in ended {
            self.end_view(v, owner);
        }
        self.end_without_tables();
    }

    /// Runs `op`, which takes a view from its files, on live cell or template
    /// `holder`. While the memory for the tables it copies is not there
    /// (`false`), `op` changes nothing and says how much that is: kept images
    /// are dropped if that is what it takes, and without it `holder` is to
    /// end, its files as they were, and its file locks go with them. `None`
    /// then, and if it is neither.
    fn take_view<R>(
        &mut self,
        holder: u32,
        mut op: impl FnMut(&mut Fs, bool) -> Result<R, u64>,
    ) -> Option<R> {
        let mut on_files = |host: &mut Self, held| {
            if let Some(done) = host.with_live(holder, |l| without_locks(l, |fs| op(fs, held))) {
                return Some(done);
            }
            let template = host.templates.iter_mut().find(|t| t.0.id == holder)?;
            Some(op(&mut template.1, held))
        };
        let bytes = match on_files(self, false)? {
            Ok(done) => return Some(done),
            Err(bytes) => bytes,
        };
        // A cell that lost it while it is restored holds memory already.
        memory::beside(|| {
            let Some(_aside) = hold(bytes) else {
                VIEWS.with(|t| t.to_end.push(holder));
                return None;
            };
            on_files(self, true)?.ok()
        })
    }

    /// Ends the cells and templates that lost a view without the memory for
    /// tables of their own. An end may take views from others: those end
    /// here too, one after the other.
    fn end_without_tables(&mut self) {
        let first = VIEWS.with(|t| {
            let first = !t.ending && !t.to_end.is_empty();
            t.ending |= first;
            first
        });
        if !first {
            return;
        }
        let next = || {
            VIEWS.with(|t| {
                let id = t.to_end.pop();
                t.ending = id.is_some();
                if !t.ending {
                    t.to_end = Vec::new(); // its room too
                }
                id
            })
        };
        while let Some(id) = next() {
            let detail = b"no memory for files of its own as it lost a view";
            crate::audit::caused(crate::audit::Kind::Ended, id, 0, detail);
            self.end_node(id);
        }
    }

    /// Live cell or template `holder`, an owner of `volume` with no grant on
    /// it any more, has its own copy of it from now on; returns what it had
    /// open there, to close, and `last` as [`Fs::keep_own`] does. `None` if
    /// it is neither.
    fn keep_own(
        &mut self,
        holder: u32,
        volume: &Volume,
        last: &mut Option<(Fs, Fs)>,
    ) -> Option<rhizo_fs::Parked> {
        let mut locked = false;
        let open = self.take_view(holder, |fs, held| {
            locked |= fs.locks_volumes();
            if fs.keep_shared(last) {
                return Ok(None);
            }
            tables_held(fs, held)?;
            Ok(fs.keep_own(volume, last).ok())
        })?;
        // What waits for a file lock there looks for it in its own.
        if locked && self.with_live(holder, |l| l.cell.threads.wake_io()) == Some(true) {
            self.rouse(holder);
        }
        open
    }

    /// Live cell or template `holder` loses its mount of `volume`; calls of its threads
    /// that wait for the volume's disk end, or are made again.
    fn unmount(&mut self, holder: u32, volume: &Volume) {
        let gone = self.take_view(holder, |fs, held| {
            tables_held(fs, held)?;
            Ok(fs.unmount_live(volume).is_ok())
        });
        let woken = gone.and_then(|gone| {
            self.with_live(holder, |l| {
                gone && l.cell.threads.wake_io() | l.disk_answered()
            })
        });
        if woken.is_none() {
            // It ended, is to end, is suspended, or is a template.
            volumes::take_answered(holder);
            volumes::close_parked(holder, volume);
        }
        if woken == Some(true) {
            self.rouse(holder);
        }
    }

    /// Live view `v` ends: every grant left on it goes, each receiver
    /// still live loses its mount, its record goes, and its room back to
    /// `owner`, if given and live.
    pub(super) fn end_view(&mut self, v: u32, owner: Option<u32>) {
        let rest = self.with_handles(|_, _, grants| {
            let mut rest = Vec::new();
            grants.object_gone(Object::View(v), &mut |_, x| {
                if !is_owner(x) {
                    rest.push(x.holder());
                }
            });
            rest
        });
        let Some(View {
            volume,
            room,
            stored,
            ..
        }) = VIEWS.with(|t| {
            let at = t.live.iter().position(|x| x.id == v)?;
            let view = t.live.swap_remove(at);
            if t.live.is_empty() {
                t.live = Vec::new(); // its room too
                SHARED.store(false, Ordering::Relaxed);
            }
            Some(view)
        })
        else {
            return;
        };
        for holder in rest {
            self.unmount(holder, &volume);
        }
        if stored {
            // Held files with something open there, now that no cell shares
            // the tables they are, close it while it is attached.
            self.release_held_files();
            volumes::leave(&volume);
        }
        if let Some(owner) = owner {
            self.credit(owner, room);
        }
    }

    /// The records of the live views cell `id` holds (granted, mounted in
    /// its files `fs`), for its snapshot (format version 13): each with
    /// its key, and the place of its mount point among the cell's live
    /// mounts.
    pub(super) fn view_records(
        net: &Net,
        grants: &rhizo_cap::Grants,
        volumes: &[(u32, Volume)],
        id: u32,
        fs: &Fs,
        out: &mut Handles,
    ) {
        for (g, x) in grants.held_by(id) {
            let Object::View(v) = x.object() else {
                continue;
            };
            let volume = volumes.iter().find(|w| w.0 == v).map(|w| &w.1);
            let at = volume.and_then(|w| fs.live_mount(w));
            if let (Some(at), Some(volume)) = (at, volume) {
                let stored = volume.stored();
                out.handles.push(rhizo_snapshot::Handle {
                    kind: stored.map_or(HandleKind::View, |(id, commit)| HandleKind::Volume {
                        id,
                        commit,
                    }),
                    rights: x.rights(),
                    label: x.label().clone(),
                    socket: Some(at as u32),
                    link: None,
                    park: Some((net.boot(), view_key(net, g, id, x.rights()))),
                });
            }
        }
    }

    /// Cell `id` with files `fs`, resumed (suspended as `origin`) or a copy
    /// of template `origin` with grants derived from its own: each live view
    /// it holds whose record `records` names with the key of the grant
    /// recorded is mounted again where it was; a grant no record names is
    /// dropped. Called under the sockets' lock; returns the grants dropped.
    pub(super) fn views_back(
        net: &Net,
        grants: &mut rhizo_cap::Grants,
        volumes: &[(u32, Volume)],
        (origin, id): (u32, u32),
        records: &[rhizo_snapshot::Handle],
        fs: &mut Fs,
    ) -> Vec<ViewGone> {
        let held: Vec<(u32, u32, Rights, Label)> = grants
            .held_by(id)
            .filter_map(|(g, x)| match x.object() {
                Object::View(v) => Some((g, v, x.rights(), x.label().clone())),
                _ => None,
            })
            .collect();
        let boot = net.boot();
        let mut dropped = Vec::new();
        for (g, v, own, label) in held {
            // Its own grant, or the template's it derives from: a cell
            // holds one on a view at most.
            let (of, rights) = grants
                .held_by(origin)
                .find(|(_, x)| x.object() == Object::View(v))
                .map_or((g, own), |(of, x)| (of, x.rights()));
            let at = records.iter().find(|r| {
                r.kind.is_view()
                    && r.rights == rights
                    && r.label == label
                    && r.park == Some((boot, view_key(net, of, origin, rights)))
            });
            let volume = volumes.iter().find(|w| w.0 == v).map(|w| &w.1);
            let back = match (at.and_then(|r| r.socket), volume) {
                (Some(at), Some(volume)) => {
                    let write = own.contains(Rights::WRITE);
                    fs.attach(at as usize, volume, write).is_ok()
                }
                _ => false,
            };
            if !back && grants.unlink(id, g).is_ok() {
                dropped.push((v, id, label.as_bytes().is_empty()));
            }
        }
        dropped
    }

    /// Mounts in `live`, restored from `snapshot` of template `origin`, the
    /// views it inherited ([`copy_handles`](Self::copy_handles)) where the
    /// template has them, volumes on disk to read them.
    pub(super) fn copy_views(&mut self, live: &mut Live, origin: u32, snapshot: &Snapshot) {
        let volumes = all_volumes();
        if volumes.is_empty() {
            return;
        }
        let records = match snapshot.has_handles() {
            true => snapshot.handles().handles,
            false => Vec::new(),
        };
        let of = (origin, live.cell.id);
        let dropped = self.with_handles(|net, _, grants| {
            Self::views_back(net, grants, &volumes, of, &records, live.fs.sole_mut())
        });
        live.fs.sole().is_a_copy();
        if !dropped.is_empty() {
            self.views_gone(&dropped);
        }
    }

    /// The bytes of `snapshot`, of a suspended cell or a template, with the
    /// live views it receives exported as snapshot views of their volumes
    /// as they are now, read-only where they were mounted, and no record
    /// of one (`rhizo save --with-views`, design D11). The files
    /// of a volume it owns are in its files either way; a volume on disk
    /// stays recorded, its contents out (design D8 of `add-volumes`). `NoMemory` if
    /// memory cannot hold it, `NameTooLong` if the path of a directory it
    /// receives is.
    #[cfg_attr(
        not(any(feature = "ktest", feature = "control")),
        allow(dead_code, reason = "used by in-kernel tests and the control kernel")
    )]
    pub fn export_with_views(&mut self, snapshot: &Snapshot) -> Result<Vec<u8>, rhizo_fs::Error> {
        use rhizo_fs::Error::{NameTooLong, NoMemory};
        // A first export, and what is decoded from it: checked, then read.
        let held = snapshot.held_bytes();
        let bytes = exported(snapshot).ok_or(NoMemory)?;
        let mut out = {
            let _aside = hold(Snapshot::decode_room(&bytes)).ok_or(NoMemory)?;
            Snapshot::from_bytes(bytes, user::MACHINE, crate::arch::mem::crc32c)
                .map_err(|_| NoMemory)?
        };
        let aside = hold(out.restore_room()).ok_or(NoMemory)?;
        let mut handles = out.handles();
        let mut fs = out.files();
        drop(aside);
        let points = fs.detached();
        let stored = |h: &rhizo_snapshot::Handle| {
            let volume = matches!(h.kind, HandleKind::Volume { .. });
            h.socket.filter(|_| volume).map(|at| at as usize)
        };
        let mut kept: Vec<usize> = handles.handles.iter().filter_map(stored).collect();
        kept.extend(fs.marked()); // links in it may be another cell's
        kept.sort_unstable();
        fs.keep_detached(&kept);
        let volumes = all_volumes();
        let holder = snapshot.origin();
        // The volume each record names, if its grant is still held.
        let named: Vec<(usize, Volume)> = self.with_handles(|net, _, grants| {
            let mut named = Vec::new();
            for (g, x) in grants.held_by(holder) {
                let Object::View(v) = x.object() else {
                    continue;
                };
                let key = Some((net.boot(), view_key(net, g, holder, x.rights())));
                let at = handles
                    .handles
                    .iter()
                    .find(|r| r.kind == HandleKind::View && r.park == key && r.label == *x.label());
                let volume = volumes.iter().find(|w| w.0 == v).map(|w| w.1.clone());
                if let (Some(at), Some(volume)) = (at.and_then(|r| r.socket), volume) {
                    named.push((at as usize, volume));
                }
            }
            named
        });
        // Then the export grows by the volumes, and is exported again.
        let volumes: u64 = named.iter().map(|(_, v)| v.holds()).sum();
        let aside = hold(held + 2 * volumes).ok_or(NoMemory)?;
        for (at, volume) in named {
            let Some((path, _, false)) = points.get(at) else {
                continue; // its own volume: its files are there already
            };
            if path.is_empty() {
                return Err(NameTooLong);
            }
            let view = volume.snapshot().map_err(|_| NoMemory)?;
            fs.mount_snapshot(path, &view).map_err(|_| NoMemory)?;
        }
        handles.handles.retain(|h| h.kind != HandleKind::View);
        for h in &mut handles.handles {
            // Numbered among the mount points kept.
            if let Some(at) = stored(h) {
                h.socket = kept.binary_search(&at).ok().map(|at| at as u32);
            }
        }
        let set = out.set_files(&fs) && out.set_handles(&handles);
        drop(aside);
        set.then(|| exported(&out)).flatten().ok_or(NoMemory)
    }
}
