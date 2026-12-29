//! Requests that suspend, resume, copy, save and load.

use super::*;
use crate::cell::Saved;

impl Server {
    /// Enters the cell `template` holds as module `name` at `version` in
    /// the kernel's table (task 2.2 of `add-cell-modules`). Its own
    /// function, like every request's, keeps `apply`'s stack frame small.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn load_module(
        &mut self,
        template: u32,
        name: &[u8],
        version: &[u8],
        digest: &[u8; 64],
        unsigned: bool,
        egress: &rhizo_control::Egress,
        min: rhizo_control::Limits,
    ) -> Outcome {
        let kept = self.template_of(template)?;
        let egress = tree::egress_of(egress)?;
        let min = cap::Limits {
            memory: min.memory,
            cpu_ns: min.cpu_ns,
            sockets: min.sockets,
            cells: min.cells,
        };
        match self
            .host
            .load_module(kept, name, version, digest, unsigned, egress, min)
        {
            Ok(()) => Ok(Body::None),
            Err(cap::Error::Exists) => Err((
                Error::Invalid,
                String::from("a module of that name and version is loaded: unload it first"),
            )),
            Err(_) => Err((
                Error::Invalid,
                String::from("its name and version are labels ([A-Za-z0-9._-], at most 64 bytes)"),
            )),
        }
    }

    /// The kernel's module table, templates and children by the host's
    /// identifiers.
    pub(super) fn modules(&mut self) -> Outcome {
        let rows = self.host.module_table().into_iter().map(|m| ModuleInfo {
            template: self.host_id(m.template),
            children: m.children.iter().map(|&c| self.host_id(c)).collect(),
            ..m
        });
        Ok(Body::Modules(rows.collect()))
    }

    /// Drops module `name` at `version` from the kernel's table (task 2.2
    /// of `add-cell-modules`), and its template with it when no other
    /// module uses it; with `kill`, ends its children: replies those
    /// ended, by the host's identifiers.
    pub(super) fn unload_module(&mut self, name: &[u8], version: &[u8], kill: bool) -> Outcome {
        let (template, children) = self.host.unload_module(name, version).ok_or_else(|| {
            (
                Error::Invalid,
                format!(
                    "no module {} at version {} is loaded",
                    String::from_utf8_lossy(name),
                    String::from_utf8_lossy(version)
                ),
            )
        })?;
        let mut gone = Vec::new();
        if kill {
            for cell in children {
                gone.push(self.host_id(cell));
                self.host.kill(cell);
            }
            self.reap_as(audit::record);
        }
        let id = self.host_id(template);
        if template != 0 && id != 0 {
            self.host.drop_template(template);
            ended(audit::record, template, State::Killed);
            self.end(id, State::Killed);
        }
        Ok(Body::Cells(gone))
    }

    /// Resumes suspended cell `target` under its identifier; a loaded one
    /// then takes the placement it was loaded with, or, if the tree
    /// refuses it, is suspended again (a root) and the reply says why.
    pub(super) fn resume(&mut self, target: u32) -> Outcome {
        // The accelerator handles its sessions take, while its device is
        // there.
        let binds = self.accel_binds(target)?;
        // And the volumes, attached by now.
        let pending = self.at(target).and_then(|e| e.pending.as_ref());
        let volumes = volumes::host_binds(pending.map_or(&[], |p| &p.bind_volume));
        let entry = self.entry(target)?;
        let snapshot = match core::mem::replace(&mut entry.place, Place::Ended(State::Killed)) {
            Place::Suspended(snapshot) => snapshot,
            other => {
                entry.place = other;
                return refuse(Error::NotSuspended);
            }
        };
        // A CPU profile this CPU cannot keep: it stays suspended (design D5
        // of `add-cpu-profile`).
        if let Err(why) = Host::cpu_kept(&snapshot) {
            entry.place = Place::Suspended(snapshot);
            return Err((Error::Failed, why));
        }
        // The labels it may be bound under: what its snapshot records.
        let recorded = match entry.pending.as_ref().is_some_and(|p| !p.bind.is_empty()) {
            true => cell::recorded_handles(&snapshot),
            false => Some(rhizo_snapshot::Handles::default()),
        };
        let full = || (Error::NoMemory, String::from("the cell does not fit"));
        let Some(recorded) = recorded else {
            entry.place = Place::Suspended(snapshot);
            return Err(full());
        };
        let mut bound = cell::Binds {
            accels: &binds,
            volumes: &volumes,
            ..cell::Binds::default()
        };
        let snapshot = self.separate(target, snapshot);
        let resumed = match binds.is_empty() && volumes.is_empty() {
            true => self.host.resume(snapshot, Resume::Lazy, true, false),
            false => self
                .host
                .resume_bound(snapshot, Resume::Lazy, true, false, &mut bound),
        };
        let cell = match resumed {
            Ok(cell) => cell,
            Err(snapshot) => {
                let snapshot = self.separated(target, Some(snapshot));
                if let Some(snapshot) = snapshot {
                    self.entry(target)?.place = Place::Suspended(snapshot);
                }
                return Err(volumes::refused_volume(&bound).unwrap_or_else(full));
            }
        };
        self.separated(target, None);
        self.inbound.resumed(self.kernel_of(target), cell);
        let entry = self.entry(target)?;
        (entry.place, entry.cell) = (Place::Live(cell), cell);
        let counted = entry.counted;
        if counted.is_some_and(|before| !self.host.count_on(cell, &before)) {
            self.entry(target)?.counted = None;
        }
        let entry = self.entry(target)?;
        let Some(pending) = entry.pending.take() else {
            return Ok(Body::None);
        };
        if let Err((error, why)) =
            self.accel_bound(target, cell, &pending.bind_accel, bound.accel_refused)
        {
            let left = self.suspend_unplaced(target, cell, pending)?;
            return Err((error, format!("{why}; the cell is {left}")));
        }
        if let Some(placement) = &pending.placement {
            let placed = self.target(placement).and_then(|(parent, spec)| {
                self.host
                    .place(cell, parent, spec, pending.skip)
                    .map_err(tree::tree_error)
            });
            if let Err((error, why)) = placed {
                let left = self.suspend_unplaced(target, cell, pending)?;
                return Err((error, format!("{why}; the cell is {left}")));
            }
        }
        if let Err((error, why)) = self.bind(target, cell, &recorded, &pending.bind) {
            self.unbind_volumes(cell);
            let left = self.suspend_again(target, cell)?;
            return Err((
                error,
                format!("{why}; the cell is {left}, holding no handle"),
            ));
        }
        if !volumes.is_empty() {
            self.audit_volumes(&[cell], " (bound at load)");
        }
        Ok(match bound.newer.is_empty() {
            true => Body::None,
            false => Body::Newer {
                cells: Vec::from([target]),
                volumes: bound.newer,
            },
        })
    }

    /// Suspends host cell `target`, kernel cell `cell`, again after its
    /// resume was refused what it was loaded with: what it is now.
    pub(super) fn suspend_again(
        &mut self,
        target: u32,
        cell: u32,
    ) -> Result<&'static str, (Error, String)> {
        Ok(match self.host.suspend(cell) {
            Some(snapshot) => {
                self.reap();
                self.entry(target)?.place = Place::Suspended(snapshot);
                "suspended again"
            }
            None => "running",
        })
    }

    /// [`suspend_again`](Self::suspend_again) before the cell got its
    /// place: it waits for the same one, without its bindings. One that was
    /// to have a parent never runs outside it: what cannot be suspended is
    /// ended.
    pub(super) fn suspend_unplaced(
        &mut self,
        target: u32,
        cell: u32,
        pending: Pending,
    ) -> Result<&'static str, (Error, String)> {
        self.unbind_volumes(cell);
        let left = self.suspend_again(target, cell)?;
        let suspended = matches!(self.entry(target)?.place, Place::Suspended(_));
        if pending.placement.is_none() {
            return Ok(left);
        }
        if !suspended {
            self.host.kill(cell);
            return Ok("ended: it could not be suspended again");
        }
        self.entry(target)?.pending = Some(Pending {
            bind: Vec::new(),
            bind_accel: Vec::new(),
            bind_volume: Vec::new(),
            ..pending
        });
        Ok("suspended again, without its bindings")
    }

    /// The kernel's identifier of template `target`.
    pub(super) fn template_of(&mut self, target: u32) -> Result<u32, (Error, String)> {
        match self.entry(target)?.place {
            Place::Template(template) => Ok(template),
            _ => Err((Error::Invalid, format!("cell {target} is not a template"))),
        }
    }

    /// Publishes template `target` (design D21 of `add-cell-hierarchy`):
    /// refused if its cell reached the network card and the host does not
    /// attest (`attest`) that it holds no secret. `Host::publish` asks
    /// `Host::may_publish`, which audits the attestation or the refusal
    /// (design D18).
    pub(super) fn publish(&mut self, target: u32, attest: bool) -> Outcome {
        let template = self.template_of(target)?;
        match self.host.publish(template, attest) {
            Ok(()) => Ok(Body::None),
            Err(cell::Refused::MayHoldSecret) => Err((
                Error::Denied,
                String::from(
                    "its cell reached the network card and may hold a secret: publish it with \
                     --attest only if it holds none",
                ),
            )),
            Err(cell::Refused::NoTemplate) => refuse(Error::NoCell),
            Err(cell::Refused::NoMemory) => refuse(Error::NoMemory),
        }
    }

    /// Why `n` copies of `target` were refused: the memory their limits
    /// reserve and what is left, if that is what they do not fit in.
    pub(super) fn no_room(&self, target: u32, n: u32) -> String {
        let domain = self.at(target).and_then(|e| self.host.domain(e.cell));
        if domain.is_some_and(|d| self.host.tree().numbers_left(d) < n) {
            return String::from(tree::NO_NUMBER);
        }
        let one = self
            .at(target)
            .and_then(|e| self.host.tree().get(e.cell))
            .filter(|cell| cell.is_root())
            .map_or(0, |cell| cell.limits().reservation().memory);
        let left = memory::free_for_cells() * FRAME_SIZE;
        let all = one.saturating_mul(n.into());
        match all > left {
            true => format!(
                "{n} children need {} MiB, {} each, and {} are left",
                all.div_ceil(1 << 20),
                one.div_ceil(1 << 20),
                left >> 20
            ),
            false => String::from("the children do not fit"),
        }
    }

    /// Cells made from template `template`, all or none.
    pub(super) fn copies_of(&mut self, template: u32, n: u32) -> Option<Vec<u32>> {
        let mut children = Vec::new();
        for _ in 0..n {
            match self.host.spawn_from_template(template, true, false) {
                Some(child) => children.push(child),
                None => {
                    for child in children {
                        self.host.kill(child);
                    }
                    self.reap();
                    return None;
                }
            }
        }
        Some(children)
    }

    /// Sends the snapshot of suspended cell or template `target` to the
    /// host (design D2 of `snapshots-on-disk`), with the live views it
    /// receives exported as snapshot views if `views` (design D11 of
    /// `add-cell-hierarchy`).
    pub(super) fn save(&mut self, target: u32, to: rhizo_control::Host, views: bool) -> Outcome {
        let full = || (Error::NoMemory, String::from("the file does not fit"));
        let unsaved = |e| match e {
            rhizo_fs::Error::NameTooLong => (
                Error::Failed,
                format!("the path of a directory shared with cell {target} is too long"),
            ),
            _ => full(),
        };
        let at = self
            .cells
            .iter()
            .position(|e| e.id == target)
            .ok_or((Error::NoCell, String::new()))?;
        let cell = self.cells[at].cell;
        let saved = match &mut self.cells[at].place {
            Place::Suspended(snapshot) => {
                self.host.record_suspended(snapshot, cell);
                if !self.host.record_signals(snapshot, cell) {
                    return Err(full());
                }
                match views {
                    true => Err(self.host.export_with_views(snapshot).map_err(unsaved)?),
                    false => Ok(Saved::of_cell(snapshot, |s| s.outgoing()).ok_or_else(full)?),
                }
            }
            &mut Place::Template(template) => {
                let mut snapshot = self.host.template_snapshot(template).ok_or_else(full)?;
                if !cell::record_durable(&mut snapshot) {
                    return Err(full());
                }
                match views {
                    true => Err(self.host.export_with_views(&snapshot).map_err(unsaved)?),
                    false => Ok(Saved::of_template(snapshot).ok_or_else(full)?),
                }
            }
            _ => {
                return Err((
                    Error::NotSuspended,
                    String::from("only a suspended cell or a template is saved"),
                ));
            }
        };
        match saved {
            Ok(saved) => {
                let body = Body::Bytes(saved.len() as u64);
                self.begin_save("save", target, to, saved, body);
            }
            Err(bytes) => {
                let body = Body::Bytes(bytes.len() as u64);
                self.send("save --with-views", target, to, bytes, body)?;
            }
        }
        // Not sent: the reply goes at the end of the transfer.
        Ok(Body::None)
    }

    /// Sends the host the `bytes` of a save (`how`) of host cell `target`,
    /// once its record left the VM (design D1 and D7 of
    /// `record-saves-in-the-kernel`): refused, and no byte sent, if that
    /// record cannot be kept. A transfer that fails is recorded too (D2).
    pub(super) fn send(
        &mut self,
        how: &str,
        target: u32,
        to: rhizo_control::Host,
        bytes: Vec<u8>,
        body: Body,
    ) -> Result<(), (Error, String)> {
        let cell = self.kernel_of(target);
        let n = bytes.len();
        // What every file ends in.
        let crc = bytes.last_chunk().map_or(0, |&crc| u32::from_le_bytes(crc));
        let cut = Cut {
            target,
            cell,
            n,
            crc,
        };
        let scope = self.scope_text();
        let Ok((until, mut all)) = self.record(how, &cut, &to, &scope) else {
            return saves::refuse_unrecorded();
        };
        let left = loop {
            link::finish(self.vsock, until.saturating_sub(now_ns()));
            if let Some(left) = self.record_left(until, &mut all) {
                break left;
            }
        };
        if !left {
            return saves::refuse_unrecorded();
        }
        match cell::Stream::sending(to.ip, to.port, to.token, bytes) {
            Ok(stream) => {
                self.opened = Some(Work::Whole(stream, body, cut));
                Ok(())
            }
            Err(e) => {
                record_cut(&cut, 0);
                Err(transfer(e))
            }
        }
    }

    /// A tracked or diff save of suspended cell `target` (design D2 of
    /// `diff-save`): a diff names the cell's last tracked save, else it is
    /// refused and nothing is sent; with `track`, the save draws a new
    /// export id and the cell's pages are clean from it on. A template is
    /// never tracked: its copies would share its marks.
    pub(super) fn save_tracked(
        &mut self,
        target: u32,
        to: rhizo_control::Host,
        track: bool,
        since: Option<u64>,
    ) -> Outcome {
        let full = || (Error::NoMemory, String::from("the file does not fit"));
        let at = self
            .cells
            .iter()
            .position(|e| e.id == target)
            .ok_or((Error::NoCell, String::new()))?;
        let Entry {
            cell,
            place,
            tracked,
            ..
        } = &mut self.cells[at];
        let Place::Suspended(snapshot) = place else {
            return Err((
                Error::NotSuspended,
                String::from("only a suspended cell is saved with tracking or as a diff"),
            ));
        };
        if since.is_some_and(|since| since == 0 || since != *tracked) {
            return Err((
                Error::NotTracked,
                String::from("not the cell's last tracked save: save it whole"),
            ));
        }
        self.host.record_suspended(snapshot, *cell);
        if !self.host.record_signals(snapshot, *cell) {
            return Err(full());
        }
        let id = track.then(|| {
            let mut id = [0; 8];
            while id == [0; 8] {
                cell::random_bytes(&mut id);
            }
            u64::from_le_bytes(id)
        });
        let file = |s: &mut Snapshot| s.outgoing_tracked(id, since);
        let saved = Saved::of_cell(snapshot, file).ok_or_else(full)?;
        // Its pages are clean from this save on, whether the host gets it
        // or not: an id the host never got is never named.
        if let Some(id) = id {
            *tracked = id;
        }
        let how = match (track, since) {
            (true, None) => "save --track",
            (true, Some(_)) => "save --track --since",
            (false, _) => "save --since",
        };
        let bytes = saved.len() as u64;
        let body = match id {
            Some(export_id) => Body::Saved { bytes, export_id },
            None => Body::Bytes(bytes),
        };
        self.begin_save(how, target, to, saved, body);
        Ok(Body::None)
    }

    /// Opens the transfer of the `size` bytes of a load from the host, once
    /// its placement and bindings are checked (design D2 of
    /// `snapshots-on-disk`), as they are again once the file was read;
    /// returns whether it was.
    pub(super) fn fetch(
        &mut self,
        size: u64,
        template: bool,
        from: rhizo_control::Host,
        placement: &Placement,
        bind: &[rhizo_control::Bind],
    ) -> Result<bool, (Error, String)> {
        // A placement is checked before any byte moves; its parent again
        // when it applies. So are the cells labels are bound to.
        if !placement.is_root() {
            self.target(placement)?;
        }
        if !bind.is_empty() {
            if template {
                return Err((
                    Error::Invalid,
                    String::from(
                        "a template holds no handle: grant its copies theirs once they run",
                    ),
                ));
            }
            for b in bind {
                self.node_of(b.cell)?;
            }
        }
        // One to be a root waits for no cell, whatever else it is given.
        if placement.parent != 0 && !template {
            self.may_wait(placement.parent, size, cap::HOST)?;
        }
        if let Some((_, size, crc)) = &self.arrived {
            self.fetched = Some((*size, *crc));
            return Ok(true);
        }
        let load = cell::Load::new(size)
            .ok_or_else(|| (Error::NoMemory, format!("{size} bytes do not fit")))?;
        let stream =
            cell::Stream::fetching(from.ip, from.port, from.token, load).map_err(transfer)?;
        self.opened = Some(Work::Load(stream, None));
        Ok(false)
    }

    /// Fetches a template and keeps it as the image of `digest` (design D7 of
    /// `add-images`).
    pub(super) fn load_image(
        &mut self,
        size: u64,
        from: rhizo_control::Host,
        digest: [u8; 32],
    ) -> Outcome {
        if self.image(&digest).is_some() {
            return Err((Error::Invalid, String::from("this image is loaded already")));
        }
        if !self.fetch(size, true, from, &Placement::root(), &[])? {
            return Ok(Body::Bytes(0)); // replied to at the end
        }
        if matches!(self.arrived, Some((cell::Loaded::Bundle(_), ..))) {
            return Err((Error::Invalid, String::from("an image is one cell")));
        }
        let loaded = self.load(true, Placement::root(), Default::default())?;
        if let Body::Cell(id) = loaded {
            let entry = self.entry(id)?;
            entry.image = image_name(&digest).into_bytes();
            entry.digest = Some((digest, size));
        }
        Ok(loaded)
    }

    /// Leaves `loaded`, which the load at hand refused, to go back in parts.
    fn refused(&mut self, loaded: cell::Loaded) {
        let (size, crc) = self.fetched.unwrap_or_default();
        self.arrived = Some((loaded, size, crc));
    }

    /// Makes the snapshot that arrived a suspended cell or a template under
    /// the next identifier (design D2 to D4 of `snapshots-on-disk`).
    pub(super) fn load(
        &mut self,
        template: bool,
        placement: Placement,
        (bind, bind_accel, bind_volume): (
            Vec<rhizo_control::Bind>,
            Vec<rhizo_control::AccelGrant>,
            Vec<rhizo_control::VolumeBind>,
        ),
    ) -> Outcome {
        let Some((cell::Loaded::File(mut snapshot), ..)) = self.arrived.take() else {
            return refuse(Error::BadSnapshot); // not reached: asked before
        };
        let binds = !bind.is_empty() || !bind_accel.is_empty() || !bind_volume.is_empty();
        // Said before anything is made: a CPU profile this CPU cannot keep
        // (design D5 of `add-cpu-profile`), a label it does not record.
        let made = Host::cpu_kept(&snapshot)
            .map_err(|why| (Error::BadSnapshot, why))
            .and_then(|()| {
                if binds {
                    let why = "no memory for the handles it records";
                    let handles = cell::recorded_handles(&snapshot)
                        .ok_or_else(|| (Error::NoMemory, String::from(why)))?;
                    grants::recorded(&handles, &bind)?;
                    accel::recorded(&handles, &bind_accel)?;
                    volumes::recorded(&handles, &bind_volume)?;
                }
                Ok(())
            });
        if let Err(why) = made {
            self.refused(cell::Loaded::File(snapshot));
            return Err(why);
        }
        // It gets no more than a cell the host starts (design D4); asking
        // for more is audited (design D18 of `add-cell-hierarchy`).
        let asked = snapshot.state().quota;
        snapshot.cap_quota(Quota::DEFAULT);
        let narrowed = snapshot.state().quota != asked;
        // Under a parent, its placement alone gives its limits.
        if !placement.is_root() {
            cell::to_place(&mut snapshot);
        }
        let source = snapshot.tree().pid;
        let (place, cell, pending) = if template {
            let t = match self.host.load_template(snapshot) {
                Ok(t) => t,
                Err(snapshot) => {
                    self.refused(cell::Loaded::File(snapshot));
                    return Err((Error::NoMemory, String::from("the template does not fit")));
                }
            };
            if !placement.is_root() {
                let skip = self.host.tree().pid(t).unwrap_or(0);
                let placed = self.target(&placement).and_then(|(parent, spec)| {
                    self.host
                        .place(t, parent, spec, skip)
                        .map_err(tree::tree_error)
                });
                if let Err(e) = placed {
                    self.host.drop_template(t);
                    return Err(e);
                }
            }
            (Place::Template(t), t, None)
        } else {
            let more = !placement.is_root() || binds;
            let pending = more.then(|| Pending {
                placement: (!placement.is_root()).then_some(placement),
                skip: source,
                bind,
                bind_accel,
                bind_volume,
            });
            (Place::Suspended(snapshot), 0, pending)
        };
        let id = self.next;
        self.next += 1;
        let parent = pending.as_ref().and_then(|p| p.placement.as_ref());
        let root = match (template, parent) {
            (true, _) => self.domain_of(cell),
            (false, Some(p)) => self.at(p.parent).map(|e| e.root),
            (false, None) => None,
        };
        self.enter(Entry {
            id,
            image: b"loaded".to_vec(),
            place,
            cell,
            root: root.unwrap_or(id),
            out: Vec::new(),
            cut: 0,
            lost: 0,
            watchers: Vec::new(),
            pending,
            digest: None,
            tracked: 0,
            signal: None,
            counted: None,
        });
        if narrowed {
            audit::caused(
                Kind::Narrowed,
                cell,
                0,
                format!(
                    "loaded as cell {id}: its memory, CPU time, files or sockets cut to what a \
                     cell the host starts gets"
                )
                .as_bytes(),
            );
        }
        Ok(Body::Cell(id))
    }

    /// Sends a bundle of the subtree of `target` to the host: every cell
    /// of it suspended, each member's snapshot with its place and the
    /// channels between members (design D13 of `add-cell-hierarchy`,
    /// subtree snapshots). The cells stay as they were.
    pub(super) fn save_tree(&mut self, target: u32, to: rhizo_control::Host) -> Outcome {
        let top = self.node_of(target)?;
        let sub = self.host.tree().subtree(top).map_err(tree::tree_error)?;
        // The entries of the members, parents first, as the bundle has them.
        let mut at = Vec::with_capacity(sub.len());
        for &c in &sub {
            let k = self.cells.iter().position(|e| e.cell == c);
            match k.map(|k| (k, &self.cells[k].place)) {
                Some((k, Place::Suspended(_))) => at.push(k),
                _ => {
                    return Err((
                        Error::NotSuspended,
                        format!(
                            "cell {} of the subtree is not suspended: suspend the subtree \
                             first (`suspend --tree`)",
                            self.host_id(c)
                        ),
                    ));
                }
            }
        }
        let mut members = Vec::with_capacity(at.len());
        for &k in &at {
            let e = &mut self.cells[k];
            if let Place::Suspended(s) =
                core::mem::replace(&mut e.place, Place::Ended(State::Killed))
            {
                members.push((e.cell, s));
            }
        }
        let bytes = self.host.bundle(&mut members);
        for (&k, (_, s)) in at.iter().zip(members) {
            self.cells[k].place = Place::Suspended(s);
        }
        let bytes = bytes.ok_or((Error::NoMemory, String::from("the file does not fit")))?;
        let body = Body::Bytes(bytes.len() as u64);
        self.send("save --tree", target, to, bytes, body)?;
        Ok(Body::None)
    }

    /// Loads the bundle that arrived whole or not at all: its members run under
    /// the next identifiers, its root a root (design D13 of
    /// `add-cell-hierarchy`). Refused if the load asked for more (`more`:
    /// a template, a placement or bindings).
    pub(super) fn load_tree(
        &mut self,
        more: bool,
        bind_volume: &[rhizo_control::VolumeBind],
    ) -> Outcome {
        if more {
            return Err((
                Error::Invalid,
                String::from(
                    "a subtree's file loads as running cells, its root a root: no --template, \
                     placement, --bind or --bind-accel",
                ),
            ));
        }
        let volumes = volumes::host_binds(bind_volume);
        let mut bound = cell::Binds {
            volumes: &volumes,
            ..cell::Binds::default()
        };
        let Some((cell::Loaded::Bundle(mut members), ..)) = self.arrived.take() else {
            return refuse(Error::BadSnapshot); // not reached: asked before
        };
        let loaded = self.host.load_members(&mut members, &mut bound);
        if loaded.is_err() {
            self.refused(cell::Loaded::Bundle(members));
        }
        if let Some(refused) = volumes::refused_volume(&bound) {
            return Err(refused);
        }
        let newer = bound.newer;
        let cells = loaded.map_err(no_bundle)?;
        if !volumes.is_empty() {
            self.audit_volumes(&cells, " (bound at load)");
        }
        let top = self.next;
        let ids = cells
            .into_iter()
            .map(|c| self.add(b"loaded".to_vec(), c, Some(top)))
            .collect();
        Ok(match newer.is_empty() {
            true => Body::Cells(ids),
            false => Body::Newer {
                cells: ids,
                volumes: newer,
            },
        })
    }
}

/// What an image is listed as.
pub(super) fn image_name(digest: &[u8; 32]) -> String {
    let mut name = String::from("sha256:");
    for b in digest {
        name += &format!("{b:02x}");
    }
    name
}

/// A listing that memory cannot hold.
pub(super) fn no_memory(error: Error) -> (Error, String) {
    (error, String::from("the list does not fit"))
}

/// Whether `request` is a save or a load, and the root of its scope.
pub(super) fn transfer_of(request: &Request) -> Option<Option<u32>> {
    match request {
        Request::Save { .. }
        | Request::SaveViews { .. }
        | Request::SaveTree { .. }
        | Request::Load { .. }
        | Request::LoadImage { .. } => Some(None),
        Request::Scoped { root, request, .. } => transfer_of(request).map(|_| Some(*root)),
        _ => None,
    }
}

/// Whether `request` is a load, scoped or not.
pub(super) fn is_load(request: &Request) -> bool {
    match request {
        Request::Load { .. } | Request::LoadImage { .. } => true,
        Request::Scoped { request, .. } => is_load(request),
        _ => false,
    }
}

pub(super) fn failed(id: u32, ns: u64, error: Error, why: String) {
    send(
        id,
        &Message::Failed {
            ns,
            error,
            message: why.into_bytes(),
        },
    );
}

pub(super) fn state_of(place: &Place) -> State {
    match place {
        Place::Live(_) => State::Running,
        Place::Suspended(s) => State::Suspended {
            bytes: s.held_bytes(),
        },
        Place::Template(_) => State::Template,
        Place::Ended(state) => *state,
    }
}

/// Why bytes are not a bundle this kernel loads, for people.
fn no_bundle(e: BundleError) -> (Error, String) {
    let why = match e {
        BundleError::Bundle(FormatError::NoMemory)
        | BundleError::Member(_, FormatError::NoMemory) => return refused(FormatError::NoMemory),
        BundleError::Bundle(FormatError::BadTree) => {
            String::from("its tree is malformed, or a member does not fit under its parent")
        }
        BundleError::Bundle(FormatError::Version(v)) => format!(
            "bundle format version {v}; this kernel reads version {}",
            rhizo_snapshot::bundle::VERSION
        ),
        BundleError::Bundle(e) => describe(e),
        BundleError::Member(k, e) => format!("member {k}: {}", describe(e)),
    };
    (Error::BadSnapshot, why)
}

/// A failed transfer of snapshot bytes, for people.
pub(super) fn transfer(e: cell::Transfer) -> (Error, String) {
    let why = match e {
        cell::Transfer::Net(rhizo_net::Error::NetUnreach) => {
            String::from("the VM has no network card with an address: it carries snapshot files")
        }
        cell::Transfer::Net(e) => format!("the host's end of the transfer: {e:?}"),
        cell::Transfer::Short => String::from("the host sent fewer bytes than it announced"),
        cell::Transfer::Changed => {
            String::from("the pages changed while they were read: the file is not whole")
        }
        cell::Transfer::Stalled => String::from("the transfer stalled: under 1 MiB in 10 s"),
        cell::Transfer::Cut => String::from("the transfer was cut"),
        cell::Transfer::File(e) => return refused(e),
        cell::Transfer::Bundle(e) => return no_bundle(e),
    };
    (Error::Failed, why)
}
