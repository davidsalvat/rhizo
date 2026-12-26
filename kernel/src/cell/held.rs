//! What a cell's handles become when it is suspended, resumed, copied or
//! loaded (spec `snapshots`, handles in snapshots; spec `fork`, what a
//! copy holds; design D13 of `add-cell-hierarchy`, task 2.6).
//!
//! A suspended cell keeps its grants under its identifier, which its node
//! in the tree keeps too, and its endpoints stay parked with the sockets,
//! taking messages up to their bound. Its snapshot records each handle
//! (format version 12): a cell handle with a key only this boot can make,
//! an endpoint by its socket record, and (version 13) a live view with a
//! key and its mount point. Resumed here, the cell takes all of it back
//! under its new identifier: each cell handle whose key matches, not
//! revoked meanwhile, as its `/run/rhizo/cell/<label>` entry again
//! (entries holding grants are not encoded), each endpoint from its park,
//! each live view mounted again. A snapshot loaded from bytes holds none
//! of it: its endpoints come back reset, its live mount points empty (the
//! files of a volume it owned its own), and only the labels the host binds
//! give it cell handles. A
//! bundle of a suspended subtree also keeps the channels between its
//! members, which its load makes again with their messages.

use super::*;
use rhizo_cap::{Actor, Ask, Error as CapError, Label, Limits, Object, Rights, Tree};
use rhizo_fs::{Kept, Place};
use rhizo_snapshot::bundle::{self, BundleError};
use rhizo_snapshot::{Handle, HandleKind, Handles};

/// The key a snapshot records for grant `g`, a cell handle of cell
/// `holder` with `rights`: made from the boot's secret, which no snapshot
/// holds, so only this boot finds the handle again by it.
fn key(net: &Net, g: u32, holder: u32, rights: Rights) -> u64 {
    net.seal(&[u64::from(g), u64::from(holder), u64::from(rights.bits())])
}

/// A channel the kernel makes for `owner` (a copy, a loaded cell), its
/// room charged to `frames`; `None` if the budget or the memory refuse it.
pub(super) fn new_channel(net: &mut Net, tree: &Tree, owner: u32, frames: &Meter) -> Option<u32> {
    if !frames.charge_queue(rhizo_cap::ROOM) {
        return None;
    }
    let limited = has_limit(frames);
    let channels = net.channels_mut();
    let made = match limited || cells_may_take(rhizo_cap::ROOM) {
        true => channels.create(tree, Actor::Cell(owner), &|_| Limits::ZERO),
        false => Err(rhizo_cap::Error::NoMemory),
    };
    match made {
        Ok(ch) if limited => channels.counted(ch),
        Ok(_) => {}
        Err(_) => frames.credit_queue(rhizo_cap::ROOM),
    }
    made.ok()
}

/// Whether `frames` counts within a memory limit.
pub(super) fn has_limit(frames: &Meter) -> bool {
    frames.limit() < Quota::NONE.frames()
}

/// Queues `messages` on endpoint `end` of a channel just made, oldest
/// first (the bytes only: handles a message carried are not kept). `false`
/// if one was refused: the channel would miss it, so it must not stay.
#[must_use]
pub(super) fn queue(net: &mut Net, end: u32, messages: &[Vec<u8>]) -> bool {
    let channels = net.channels_mut();
    messages
        .iter()
        .all(|m| channels.send(end ^ 1, m, &[]).is_ok())
}

/// [`queue`] of what waits on each endpoint `from` for its copy `to`.
fn copy_messages(net: &mut Net, ends: [(u32, u32); 2]) -> bool {
    ends.into_iter().all(|(from, to)| {
        let messages = net.channels().messages(from);
        queue(net, to, &messages)
    })
}

/// Makes the descriptors and entries of `fs` at socket positions `made`
/// (index in [`Fs::sockets`] order, new socket) refer to the new sockets,
/// releasing the ones they replace.
pub(super) fn replace_sockets(net: &mut Net, fs: &mut Fs, made: &[(usize, u32)]) {
    if made.is_empty() {
        return;
    }
    let mut at = 0;
    let mut old = Vec::new();
    fs.map_sockets(|h| {
        let new = made.iter().find(|m| m.0 == at).map(|m| m.1);
        at += 1;
        match new {
            Some(n) => {
                old.push(h);
                n
            }
            None => h,
        }
    });
    for h in old.into_iter().filter(|&h| h != u32::MAX) {
        net.release(h);
    }
}

impl Host {
    /// The handles cell `id`, with files `fs`, holds, for its snapshot: its
    /// cell handles and live views, each with its key (a view with the
    /// place of its mount point, format version 13), and the endpoints its
    /// sockets (in the order of its socket records) hold. Nothing to look
    /// at while no cell ever had a handle.
    #[inline(never)]
    pub(super) fn handles_of(&mut self, id: u32, fs: &Fs) -> Handles {
        if !any_handles() {
            return Handles::default();
        }
        let sockets: Vec<u32> = fs.sockets().collect();
        let volumes = all_volumes();
        self.with_handles(|net, _, grants| {
            let mut out = Handles::default();
            if !volumes.is_empty() {
                Self::view_records(net, grants, &volumes, id, fs, &mut out);
            }
            for (g, x) in grants.held_by(id) {
                let cell = matches!(x.object(), Object::Cell(_));
                if cell && !x.label().as_bytes().is_empty() {
                    out.handles.push(Handle {
                        kind: HandleKind::Cell,
                        rights: x.rights(),
                        label: x.label().clone(),
                        socket: None,
                        link: None,
                        park: Some((net.boot(), key(net, g, id, x.rights()))),
                    });
                }
            }
            for (i, &h) in sockets.iter().enumerate() {
                if let Some((_, g, rights)) = net.endpoint_of(h) {
                    out.handles.push(Handle {
                        kind: HandleKind::Endpoint,
                        rights,
                        label: grants.get(g).map(|x| x.label().clone()).unwrap_or_default(),
                        socket: Some(i as u32),
                        link: None,
                        park: None,
                    });
                }
            }
            out
        })
    }

    /// Suspended cell `origin` came back as `id`, its files `fs` (its
    /// endpoints taken back from their parks): what it held, granted and
    /// is named by follows it, and each cell handle `snapshot` records
    /// comes back as its entry if its key matches (this boot made it) and
    /// it was neither revoked nor did its object end meanwhile, each live
    /// view mounted again where it was. A cell handle or view it held that
    /// no record names is dropped.
    #[inline(never)]
    pub(super) fn handles_back(&mut self, origin: u32, id: u32, snapshot: &Snapshot, fs: &mut Fs) {
        if !any_handles() {
            return;
        }
        let records = match snapshot.has_handles() {
            true => snapshot.handles().handles,
            false => Vec::new(),
        };
        let volumes = all_volumes();
        let views = self.with_handles(|net, _, grants| {
            grants.rekey(origin, id);
            net.channels_mut().rekey(origin, id);
            net.rekey_cell(origin, id);
            if net.has_requests() {
                super::asks::asked(); // those it sent before the suspension
            }
            let held: Vec<(u32, Rights, Label)> = grants
                .held_by(id)
                .filter(|(_, x)| matches!(x.object(), Object::Cell(_)))
                .map(|(g, x)| (g, x.rights(), x.label().clone()))
                .collect();
            let boot = net.boot();
            for (g, rights, label) in held {
                let named = records.iter().any(|r| {
                    r.kind == HandleKind::Cell
                        && r.rights == rights
                        && r.label == label
                        && r.park == Some((boot, key(net, g, origin, rights)))
                });
                // Its files were just decoded, with room for a copy of them.
                let place = Place::Cell(label.as_bytes());
                let put = named && fs.unasked(|t| t.rhizo_put(place, Kept::Grant(g))).is_ok();
                if !put && grants.unlink(id, g).is_ok() {
                    net.forget_grant(g);
                }
            }
            match volumes.is_empty() {
                true => Vec::new(),
                false => Self::views_back(net, grants, &volumes, (origin, id), &records, fs),
            }
        });
        let volume = |r: &Handle| matches!(r.kind, HandleKind::Volume { .. });
        if records.iter().any(volume) {
            volumes::unpark(origin); // its files hold what they reopened by now
        }
        if !views.is_empty() {
            self.views_gone(&views);
        }
    }

    /// Gives `copies` of cell `source`, just entered the tree and not yet
    /// run, what they hold of its handles (spec `fork`, what a copy holds):
    /// its cell handles but control on its descendants, and its live views
    /// (design D11: its files' mounts, shared; volumes on disk to read them
    /// alone, design D8 of `add-volumes`), as grants derived from its
    /// own, cell handles in place of its entries; and for each channel both of
    /// whose ends `source` holds, a new channel of the copy's own with its
    /// messages, in place of the endpoints that read as reset. `sockets`
    /// are `source`'s sockets in the order of its files'. A copy the
    /// exposure check or the bounds refuse inherits no cell handle and no
    /// view (the volumes `source` owns become its own, the others empty
    /// directories), and a channel its budget cannot hold stays reset in
    /// it. A kernel endpoint the kernel serves for `source` is inherited,
    /// a new one with its rights. Each accelerator session of `source` is
    /// forked for a copy in its domain (design D6 of `add-accelerators`):
    /// a new channel of the copy's with the messages of the source's, held
    /// as a session under the same handle and forked at the broker; past
    /// the handle's `accel.sessions` it stays reset in the copy. Called
    /// only once cells have handles, off the path of copies without them,
    /// with the memory for the copies' own tables held ([`hold_for_copies`]).
    #[inline(never)]
    pub(super) fn copy_handles(&mut self, source: u32, sockets: &[u32], copies: &mut [Box<Live>]) {
        let ids: Vec<u32> = copies.iter().map(|c| c.cell.id).collect();
        let (kernel, forked) = self.with_handles(|net, tree, grants| {
            let kernel = net.kernel_rights(source);
            let held: Vec<Label> = grants
                .held_by(source)
                .filter(|(_, x)| matches!(x.object(), Object::Cell(_)))
                .map(|(_, x)| x.label().clone())
                .collect();
            let inherited = grants.inherit(tree, source, &ids, views::stored);
            // Copies inheriting no view hold no live mount (design D11).
            let viewless = inherited.is_err()
                && grants
                    .held_by(source)
                    .any(|(_, x)| matches!(x.object(), Object::View(_)));
            if viewless {
                for copy in copies.iter_mut() {
                    copy.fs.unasked(|_| ()); // tables of its own first
                }
            }
            let made = inherited.unwrap_or_default();
            // The channels within the source: every grant on both ends
            // its own (none in flight, none another cell holds).
            let whole = |end: u32| {
                let mut gs = net.end_grants(end).peekable();
                gs.peek().is_some()
                    && gs.all(|g| grants.get(g).is_some_and(|x| x.holder() == source))
            };
            let mut inner: Vec<u32> = sockets
                .iter()
                .filter_map(|&h| net.endpoint_of(h))
                .map(|(end, ..)| end >> 1)
                .filter(|&c| whole(2 * c) && whole(2 * c + 1))
                .collect();
            inner.sort_unstable();
            inner.dedup();
            // The source's accelerator sessions: the socket, its end, grant
            // and rights, and the handle the kernel's end is under.
            let sessions: Vec<(usize, u32, u32, Rights, u32)> = sockets
                .iter()
                .enumerate()
                .filter_map(|(i, &h)| {
                    let (end, g, rights) = net.endpoint_of(h)?;
                    let (cell, accel) = net.session(net.session_at(end ^ 1)?)?;
                    (cell == source).then_some((i, end, g, rights, accel))
                })
                .collect();
            // Forked only for copies in the source's domain.
            let near = |c: u32| !sessions.is_empty() && tree.domain(c) == tree.domain(source);
            let mut forked = Vec::new();
            for copy in copies.iter_mut() {
                let id = copy.cell.id;
                // Its copy of the kernel endpoint reads as reset; a new
                // one takes its place below.
                if kernel != 0
                    && let Ok(Kept::Socket(s)) = copy.fs.unasked(|t| t.rhizo_take(Place::Kernel))
                {
                    net.release(s);
                }
                for label in &held {
                    let place = Place::Cell(label.as_bytes());
                    let _ = copy.fs.unasked(|t| t.rhizo_take(place));
                }
                for &(_, _, g) in made.iter().filter(|m| m.1 == id) {
                    // Views are its files' mounts already, no entry.
                    let Some(x) = grants
                        .get(g)
                        .filter(|x| matches!(x.object(), Object::Cell(_)))
                    else {
                        continue;
                    };
                    let label = x.label().clone();
                    let place = Place::Cell(label.as_bytes());
                    let _ = copy.fs.unasked(|t| t.rhizo_put(place, Kept::Grant(g)));
                }
                if viewless {
                    copy.fs.leave_views();
                }
                let mut replaced = Vec::new();
                for &c in &inner {
                    let Some(ch) = new_channel(net, tree, id, &copy.frames) else {
                        continue;
                    };
                    let [a, b] = rhizo_cap::Channels::endpoints(ch);
                    if !copy_messages(net, [(2 * c, a), (2 * c + 1, b)]) {
                        net.drop_channel(ch);
                        continue;
                    }
                    let ends = [(2 * c, a), (2 * c + 1, b)];
                    let Ok(pairs) = grants.copy_endpoints(tree, source, id, &ends) else {
                        net.drop_channel(ch);
                        continue;
                    };
                    let (first, mut fits) = (replaced.len(), true);
                    for (i, &h) in sockets.iter().enumerate() {
                        let Some((end, g, rights)) = net.endpoint_of(h) else {
                            continue;
                        };
                        let Some(&(_, new)) = pairs.iter().find(|p| p.0 == g) else {
                            continue;
                        };
                        let to = if end & 1 == 0 { a } else { b };
                        match net.endpoint(to, new, rights) {
                            Ok(s) => replaced.push((i, s)),
                            Err(_) => fits = false,
                        }
                    }
                    // No room for one of its sockets: none of the channel.
                    if !fits {
                        for (_, new) in pairs {
                            let _ = grants
                                .revoke(tree, Actor::Host, new, &mut |id, _| net.grant_gone(id));
                        }
                        for (_, s) in replaced.drain(first..) {
                            net.release(s);
                        }
                    }
                    // An end no socket took closes now.
                    net.drop_channel(ch);
                }
                for &(i, end, g, rights, accel) in sessions.iter().filter(|_| near(id)) {
                    let room = grants.get(accel).map_or(0, |x| x.accel().budget.sessions);
                    if net.sessions_of(accel).count() >= room as usize {
                        continue;
                    }
                    let Some(ch) = new_channel(net, tree, id, &copy.frames) else {
                        continue;
                    };
                    let [a, b] = rhizo_cap::Channels::endpoints(ch);
                    let (mine, theirs) = if end & 1 == 0 { (a, b) } else { (b, a) };
                    if !copy_messages(net, [(end, mine), (end ^ 1, theirs)]) {
                        net.drop_channel(ch);
                        continue;
                    }
                    let new = grants
                        .copy_endpoints(tree, source, id, &[(end, mine)])
                        .ok()
                        .and_then(|pairs| pairs.into_iter().find(|p| p.0 == g));
                    let s = new.and_then(|(_, n)| net.endpoint(mine, n, rights).ok());
                    if let Some(s) = s
                        && let Some(from) = net.session_at(end ^ 1)
                        && let Ok(to) = net.fork_session(from, theirs, id)
                    {
                        replaced.push((i, s));
                        forked.push((from, to));
                        continue;
                    }
                    if let Some((_, n)) = new {
                        if let Some(s) = s {
                            net.grant_gone(n);
                            net.release(s);
                        }
                        let _ = grants.revoke(tree, Actor::Host, n, &mut |_, _| {});
                    }
                    net.drop_channel(ch);
                }
                if !replaced.is_empty() {
                    // A call it waits in makes itself again, on its own
                    // endpoints.
                    copy.cell.threads.wake_io();
                }
                replace_sockets(net, &mut copy.fs, &replaced);
            }
            (kernel, forked)
        });
        if !forked.is_empty() {
            self.fork_sessions(&forked);
        }
        for copy in copies.iter_mut() {
            copy.fs.only_read_volumes();
            // The disk may have answered since the source was frozen, or the
            // copy have no volume. One restored looks once it has them.
            if !copy.fs.has_detached() {
                copy.disk_answered();
            }
        }
        // The kernel endpoint is inherited, with the source's rights
        // (design D13); a copy it cannot be made for has none.
        if kernel == 0 {
            return;
        }
        for copy in copies.iter_mut() {
            let Ok((g, s)) = self.kernel_end(copy.cell.id, kernel) else {
                continue;
            };
            let put = |t: &mut rhizo_fs::Tables| t.rhizo_put(Place::Kernel, Kept::Socket(s));
            if copy.fs.unasked(put).is_err() {
                self.with_handles(|net, tree, grants| undo_ends(net, tree, grants, &[(g, s)]));
            }
        }
    }

    /// The grants cell `id` holds (a suspended one under its identifier),
    /// each with what it is on.
    #[cfg(feature = "ktest")]
    pub fn held(&mut self, id: u32) -> Vec<(u32, Object)> {
        self.with_handles(|_, _, grants| grants.held_by(id).map(|(g, x)| (g, x.object())).collect())
    }

    /// Grants cell `id`, loaded from a snapshot that recorded `handles`, a
    /// handle on cell `target` under `label` (spec `snapshots`, loaded
    /// snapshots hold no authority: the host binds a label to an object of
    /// this kernel), with those of `rights` the record names too (change
    /// `bind-states-the-rights`), as the host grants
    /// any handle. `NotFound` if no cell handle was recorded under `label`.
    #[cfg_attr(
        not(any(feature = "ktest", feature = "control")),
        allow(dead_code, reason = "used by in-kernel tests and the control kernel")
    )]
    pub fn bind(
        &mut self,
        id: u32,
        handles: &Handles,
        label: &[u8],
        target: u32,
        rights: Rights,
    ) -> Result<u32, CapError> {
        let r = handles
            .handles
            .iter()
            .find(|h| h.kind == HandleKind::Cell && h.label.as_bytes() == label)
            .ok_or(CapError::NotFound)?;
        let rights = rights.intersection(r.rights);
        self.grant(Actor::Host, id, target, rights, label)
    }

    /// A bundle of the suspended subtree whose cells and snapshots are
    /// `members` (as [`suspend_tree`](Self::suspend_tree) returns them,
    /// the subtree's root first, parents before children): each member's
    /// exported snapshot with its place under the member that is its
    /// parent, and the channels both of whose ends members hold kept whole
    /// with their messages (design D13, subtree snapshots). The snapshots
    /// stay as they were, the signals held for them now in them. `None` if a
    /// member's parent is no member (the root's excepted), or if
    /// memory cannot hold it.
    #[cfg_attr(
        not(any(feature = "ktest", feature = "control")),
        allow(dead_code, reason = "used by in-kernel tests and the control kernel")
    )]
    pub fn bundle(&mut self, members: &mut [(u32, Snapshot)]) -> Option<Vec<u8>> {
        let ids: Vec<u32> = members.iter().map(|m| m.0).collect();
        let mut parents = Vec::with_capacity(ids.len());
        for (k, &id) in ids.iter().enumerate() {
            let parent = self.tree.get().get(id)?.parent();
            parents.push(match k {
                0 => None,
                _ => Some(ids.iter().position(|&p| p == parent)? as u32),
            });
        }
        for (id, snapshot) in members.iter_mut() {
            if !self.record_signals(snapshot, *id) {
                return None;
            }
        }
        // Every member's export, and the bundle made of them, without the
        // messages: each is asked for again when its size is known.
        let held: u64 = members.iter().map(|m| m.1.held_bytes()).sum();
        if !cells_may_take(2 * held) {
            return None;
        }
        let mut handles: Vec<Handles> = members.iter().map(|m| m.1.handles()).collect();
        let fits = self.with_handles(|net, _, grants| {
            // Each member's endpoint records, with the endpoint they hold.
            let mut ends: Vec<(usize, usize, u32)> = Vec::new();
            for (k, (id, snapshot)) in members.iter().enumerate() {
                let records = snapshot.sockets();
                for (i, h) in handles[k].handles.iter().enumerate() {
                    let at = h.socket.and_then(|s| records.get(s as usize));
                    if let Some((end, ..)) = at.and_then(|r| net.parked_endpoint(r, *id)) {
                        ends.push((k, i, end));
                    }
                }
            }
            let ours = |end: u32| {
                let mut gs = net.end_grants(end).peekable();
                gs.peek().is_some()
                    && gs.all(|g| grants.get(g).is_some_and(|x| ids.contains(&x.holder())))
            };
            let mut channels: Vec<u32> = Vec::new();
            for &(_, _, end) in &ends {
                let c = end >> 1;
                if !channels.contains(&c) && ours(2 * c) && ours(2 * c + 1) {
                    channels.push(c);
                }
            }
            let both = channels.iter().flat_map(|&c| [2 * c, 2 * c + 1]);
            let (number, bytes) = both
                .filter_map(|end| net.channels().queued(end))
                .fold((0, 0), |sum, q| (sum.0 + q.0, sum.1 + q.1));
            if !cells_may_take(Handles::messages_room(number, bytes)) {
                return false;
            }
            let mut queued: Vec<u32> = Vec::new();
            for &(k, i, end) in &ends {
                let Some(n) = channels.iter().position(|&c| c == end >> 1) else {
                    continue;
                };
                let link = (n as u32) << 1 | (end & 1);
                handles[k].handles[i].link = Some(link);
                if !queued.contains(&end) {
                    queued.push(end);
                    for m in net.channels().messages(end) {
                        handles[k].messages.push((link, m));
                    }
                }
            }
            true
        });
        if !fits {
            return None;
        }
        let mut out = Vec::with_capacity(members.len());
        for ((k, (_, snapshot)), parent) in members.iter_mut().enumerate().zip(parents) {
            // Links and messages only in the bundle: the snapshot kept for
            // a resume goes back to what it recorded.
            let linked = handles[k].handles.iter().any(|h| h.link.is_some());
            let recorded = linked.then(|| snapshot.handles());
            if linked && !snapshot.set_handles(&handles[k]) {
                return None;
            }
            let export = cells_may_take(snapshot.held_bytes())
                .then(|| snapshot.export(&DirectMap, crate::arch::mem::crc32c));
            if let Some(recorded) = recorded {
                let back = snapshot.set_handles(&recorded);
                assert!(back, "no longer than with the links: no memory asked for");
            }
            out.push((parent, export?));
        }
        cells_may_take(out.iter().map(|m| m.1.len() as u64).sum())
            .then(|| bundle::encode(user::MACHINE, &out, crate::arch::mem::crc32c))
    }

    /// Loads `bytes`, a bundle (design D13, subtree snapshots): each member
    /// as a snapshot loaded from bytes, its quotas at most a new cell's
    /// and no handle, the root as the root of a new domain and every other
    /// member placed under its parent, within its policies and budget; the
    /// channels between members are made again with their messages, each
    /// endpoint granted by the host to the member that held it with the
    /// rights and label recorded, and each volume of `binds` goes to every
    /// member that recorded its label (as [`resume_bound`] gives it). All
    /// members or none; returns their identifiers in the bundle's order.
    ///
    /// [`resume_bound`]: Self::resume_bound
    #[cfg_attr(
        not(any(feature = "ktest", feature = "control")),
        allow(dead_code, reason = "used by in-kernel tests and the control kernel")
    )]
    pub fn load_bundle(
        &mut self,
        bytes: &[u8],
        binds: &mut Binds<'_>,
    ) -> Result<Vec<u32>, BundleError> {
        let loaded = self.load_members(bytes, binds);
        if loaded.is_err() {
            self.unbind_volumes(binds);
        }
        loaded
    }

    #[cfg_attr(
        not(any(feature = "ktest", feature = "control")),
        allow(dead_code, reason = "used by in-kernel tests and the control kernel")
    )]
    fn load_members(
        &mut self,
        bytes: &[u8],
        binds: &mut Binds<'_>,
    ) -> Result<Vec<u32>, BundleError> {
        // The members are admitted before they are placed under their
        // parents: a CPU that ran one in between would run it with the
        // egress its file claims. No other CPU runs cells now, as the
        // callers are between two runs of the host.
        assert!(!self.others, "a bundle loaded while other CPUs run cells");
        // Its members are copied out of it, and each one's files once more
        // as they are checked: refused `NoMemory` when that does not fit.
        if !cells_may_take(bundle::decode_room(bytes)) {
            return Err(BundleError::Bundle(rhizo_snapshot::FormatError::NoMemory));
        }
        let mut members = bundle::decode(bytes, user::MACHINE, crate::arch::mem::crc32c)?;
        let refused = BundleError::Bundle(rhizo_snapshot::FormatError::BadTree);
        if !binds.volumes.is_empty() {
            let handles: Vec<Handles> = members.iter().map(|m| m.1.handles()).collect();
            if !Self::volumes_recorded(&handles, binds) {
                return Err(refused);
            }
        }
        binds.bundle = true;
        let had: Vec<u32> = members.iter().map(|m| m.1.tree().pid).collect();
        let mut lives: Vec<(Option<u32>, Recorded, Box<Live>)> = Vec::new();
        let fail = |host: &mut Self, lives: Vec<(Option<u32>, Recorded, Box<Live>)>| {
            for (_, _, live) in lives.into_iter().rev() {
                host.end(live, Ending::Killed);
            }
            refused
        };
        for (parent, mut snapshot) in members.drain(..) {
            // The root takes back the limits its children are carved from
            // again: its quota held only its own share of them.
            if parent.is_none() {
                let (l, q) = (snapshot.tree().spec.limits, snapshot.state().quota);
                snapshot.set_quota(Quota {
                    memory: l.memory,
                    cpu_ns: l.cpu_ns,
                    sockets: l.sockets,
                    ..q
                });
            }
            snapshot.cap_quota(Quota::DEFAULT);
            let kept = Recorded {
                spec: snapshot.tree().spec,
                handles: snapshot.handles(),
            };
            if parent.is_some() {
                to_place(&mut snapshot);
            }
            match self.restore(snapshot, Resume::Eager, (true, false), Some(binds)) {
                Ok(live) => lives.push((parent, kept, live)),
                Err(_) => return Err(fail(self, lives)),
            }
        }
        self.relink(&mut lives);
        let ids: Vec<u32> = lives.iter().map(|l| l.2.cell.id).collect();
        let placed: Vec<(Option<u32>, rhizo_cap::Spec)> =
            lives.iter().map(|l| (l.0, l.1.spec.clone())).collect();
        for (_, _, live) in lives {
            self.admit(|s| file(s, None, live));
        }
        // Their signals name each other by the numbers they had until each
        // has its own here (none runs before: the assertion above).
        self.bundling = true;
        for (k, (parent, spec)) in placed.into_iter().enumerate() {
            let Some(p) = parent else { continue };
            let under = ids[p as usize];
            let Some(node) = self.tree.get().get(under) else {
                continue;
            };
            let ceiling = node.ceiling().clone();
            let egress = node.egress().clone();
            let at = rhizo_cap::Spec {
                egress: spec
                    .egress
                    .intersect(&egress)
                    .unwrap_or(rhizo_cap::Egress::None),
                ceiling: Some(
                    spec.ceiling
                        .as_ref()
                        .unwrap_or(&spec.egress)
                        .intersect(&ceiling)
                        .unwrap_or(rhizo_cap::Egress::None),
                ),
                cpus: 0,
                ..spec
            };
            if self.place_used(ids[k], under, at, 0).is_err() {
                self.bundling = false;
                // Members not yet placed are roots of their own: each ends.
                for &id in ids.iter().rev() {
                    self.kill_tree(id, Actor::Host).ok();
                }
                return Err(refused);
            }
        }
        self.bundling = false;
        let number = |id: &u32| self.tree.get().get(*id).map_or(0, |n| n.pid());
        let numbers: Vec<(u32, u32)> = had.into_iter().zip(ids.iter().map(number)).collect();
        for &id in &ids {
            let found = self.with_live(id, |live| {
                if let Some(s) = live.cell.signals.as_deref_mut() {
                    signals::moved(s, &numbers);
                }
            });
            assert!(found.is_some(), "a member just placed is live");
        }
        Ok(ids)
    }

    /// Makes the channels between the members `lives` of a bundle just
    /// restored, not yet run: for each pair of links, a channel of the
    /// member holding its first end, its room charged to it, with the
    /// messages recorded; each record of a link becomes a grant from the
    /// host and a socket in place of the reset one its descriptor holds.
    /// A channel the budget cannot hold stays reset.
    #[cfg_attr(
        not(any(feature = "ktest", feature = "control")),
        allow(dead_code, reason = "used by in-kernel tests and the control kernel")
    )]
    fn relink(&mut self, lives: &mut [(Option<u32>, Recorded, Box<Live>)]) {
        let links: Vec<u32> = lives
            .iter()
            .flat_map(|l| l.1.handles.handles.iter().filter_map(|h| h.link))
            .collect();
        if links.is_empty() {
            return;
        }
        self.with_handles(|net, tree, grants| {
            let mut made: Vec<(u32, u32)> = Vec::new(); // channel in the bundle, here
            for l in &links {
                let n = l >> 1;
                if made.iter().any(|m| m.0 == n) {
                    continue;
                }
                let owner = lives
                    .iter()
                    .find(|x| x.1.handles.handles.iter().any(|h| h.link == Some(n << 1)));
                let Some((_, _, live)) = owner else { continue };
                if let Some(ch) = new_channel(net, tree, live.cell.id, &live.frames) {
                    made.push((n, ch));
                }
            }
            for (_, kept, _) in lives.iter() {
                let mut by: Vec<(u32, Vec<Vec<u8>>)> = Vec::new();
                for (link, m) in &kept.handles.messages {
                    match by.iter_mut().find(|b| b.0 == *link) {
                        Some(b) => b.1.push(m.clone()),
                        None => by.push((*link, alloc::vec![m.clone()])),
                    }
                }
                for (link, messages) in by {
                    let Some(at) = made.iter().position(|m| m.0 == link >> 1) else {
                        continue;
                    };
                    let ch = made[at].1;
                    if !queue(net, 2 * ch + (link & 1), &messages) {
                        made.swap_remove(at);
                        net.drop_channel(ch);
                    }
                }
            }
            let end_of = |link: u32| {
                made.iter()
                    .find(|m| m.0 == link >> 1)
                    .map(|m| 2 * m.1 + (link & 1))
            };
            for (_, kept, live) in lives.iter_mut() {
                let mut replaced: Vec<(usize, u32)> = Vec::new();
                // The socket made for each record: a descriptor and an
                // entry holding one end with the same rights and label
                // share it, under one grant, as they did when saved.
                let mut made_for: Vec<(&Handle, u32)> = Vec::new();
                for h in &kept.handles.handles {
                    let (Some(link), Some(socket)) = (h.link, h.socket) else {
                        continue;
                    };
                    let Some(end) = end_of(link) else { continue };
                    let same = |m: &&(&Handle, u32)| {
                        m.0.link == h.link && m.0.rights == h.rights && m.0.label == h.label
                    };
                    if let Some(&(_, s)) = made_for.iter().find(same) {
                        net.retain(s);
                        replaced.push((socket as usize, s));
                        continue;
                    }
                    let ask = Ask {
                        rights: h.rights,
                        holder: live.cell.id,
                        label: h.label.clone(),
                        ..Ask::default()
                    };
                    let object = Object::Endpoint(end);
                    let Ok(g) = grants.grant(tree, net.channels(), Actor::Host, object, ask) else {
                        continue;
                    };
                    match net.endpoint(end, g, h.rights) {
                        Ok(s) => {
                            made_for.push((h, s));
                            replaced.push((socket as usize, s));
                        }
                        Err(_) => {
                            let _ = grants.revoke(tree, Actor::Host, g, &mut |_, _| {});
                        }
                    }
                }
                replace_sockets(net, &mut live.fs, &replaced);
            }
            // A channel no grant took ends now, its room back to its owner.
            for &(_, ch) in &made {
                net.drop_channel(ch);
            }
        });
    }
}

/// What a bundle's member keeps for its load besides its snapshot: the
/// policies it recorded and its handles section.
#[cfg_attr(
    not(any(feature = "ktest", feature = "control")),
    allow(dead_code, reason = "used by in-kernel tests and the control kernel")
)]
struct Recorded {
    spec: rhizo_cap::Spec,
    handles: Handles,
}
