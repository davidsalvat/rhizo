//! What each request of the host does.

use super::*;

impl Server {
    pub(super) fn live(&mut self, id: u32) -> Result<u32, (Error, String)> {
        let why = match &self.entry(id)?.place {
            Place::Live(cell) => return Ok(*cell),
            Place::Suspended(_) => String::from("it is suspended"),
            Place::Template(_) => String::from("it is a template"),
            Place::Ended(State::Exited(status)) => format!("it exited with status {status}"),
            Place::Ended(State::Fault) => String::from("it faulted"),
            Place::Ended(_) => String::from("it was killed"),
        };
        Err((Error::NotRunning, why))
    }

    /// Does `request` and audits it: a refusal by the tree, or what the
    /// host administered (design D18). A scoped request is audited by
    /// `scoped`, and the request it carries when that executes it.
    pub(super) fn execute(&mut self, id: u32, request: Request) -> Outcome {
        if matches!(request, Request::Scoped { .. }) {
            return self.apply(id, request);
        }
        let (name, target) = about(&request);
        let admin = administered(&request);
        let outcome = self.apply(id, request);
        let fetched = self.fetched.take();
        match &outcome {
            Err((error, why))
                if matches!(error, Error::Denied | Error::Invalid)
                    || (*error == Error::Failed && why.starts_with(tree::TOO_COMPLEX)) =>
            {
                audit::caused(
                    Kind::Tree,
                    self.kernel_of(target),
                    0,
                    match target {
                        0 => format!("{name}: {why}"),
                        _ => format!("{name} cell {target}: {why}"),
                    }
                    .as_bytes(),
                )
            }
            // Audited at its end, when it is asked again.
            Ok(_) if self.opened.is_some() || self.starting.is_some() => {}
            Ok(body) => {
                if let Some((kind, detail)) = admin {
                    let (cell, detail) = match body {
                        Body::Cell(c) => (*c, detail),
                        Body::Cells(c) if c.len() > 1 => (
                            c[0],
                            format!("{detail}: cells {} to {}", c[0], c[c.len() - 1]),
                        ),
                        Body::Cells(c) => (c.first().copied().unwrap_or(0), detail),
                        _ => (target, detail),
                    };
                    // First: a label, which the host chose, cannot pass for it.
                    let detail = match fetched {
                        Some((n, crc)) => format!("{n} bytes, crc {crc:08x}: {detail}"),
                        None => detail,
                    };
                    let (cell, detail) = (self.kernel_of(cell), detail.as_bytes());
                    let record = |text| audit::record(kind, cell, 0, text);
                    match kind {
                        // Every rule of the floor shows, and all a load gave.
                        _ if kind == Kind::Floor || fetched.is_some() => {
                            rhizo_control::audit::pieces(detail).for_each(record)
                        }
                        _ => record(detail),
                    }
                }
            }
            Err(_) => {}
        }
        outcome
    }

    /// The row of host cell `id`: they are in the order of their numbers.
    pub(super) fn at(&self, id: u32) -> Option<&Entry> {
        let i = self.cells.binary_search_by_key(&id, |e| e.id).ok()?;
        self.cells.get(i)
    }

    /// The kernel cell of host cell `id` (0 if none).
    pub(super) fn kernel_of(&self, id: u32) -> u32 {
        self.at(id).map_or(0, |e| e.cell)
    }

    /// The host cell that kernel cell `cell` is or was (0 if none).
    pub(super) fn host_of(&self, cell: u32) -> u32 {
        if cell == 0 {
            return 0;
        }
        self.cells
            .iter()
            .rev()
            .find(|e| e.cell == cell)
            .map_or(0, |e| e.id)
    }

    /// Sends the host the audit records waiting, its identifiers in place
    /// of the kernel's, with the root of each cell's domain where the
    /// record did not name it, while the queue has room for them. Returns
    /// whether none waits any more.
    pub(super) fn audit(&self) -> bool {
        loop {
            if room(RECORDS_QUEUED) == 0 {
                return !audit::pending();
            }
            let Some(mut r) = audit::take() else {
                return true;
            };
            if r.domain == 0 {
                r.domain = self.host.tree().root_of(r.cell).unwrap_or(0);
            }
            (r.cell, r.domain) = (self.host_of(r.cell), self.host_of(r.domain));
            send(0, &Message::Audit(r));
        }
    }

    pub(super) fn apply(&mut self, id: u32, request: Request) -> Outcome {
        match listed(&request) {
            Some((from, list)) => {
                let most = from.map_or(usize::MAX, |_| PART_ENTRIES);
                // Children that memory has no room for are entered by a later
                // request: a part of the cells lists the others, as an
                // operator that looks for what to end needs, and says how
                // many it leaves out. A whole list cannot say it.
                let all = match self.adopt_modules(most) {
                    Err(_)
                        if from.is_some()
                            && matches!(list, Request::List | Request::Usage { .. }) =>
                    {
                        true
                    }
                    all => all.map_err(no_memory)?,
                };
                if !all {
                    // More to enter before the first row: asked again.
                    return Ok(Body::Part {
                        next: 0,
                        end: u32::MAX,
                        left_out: 0,
                        body: Box::new(match list {
                            Request::List => Body::List(Vec::new()),
                            Request::Grants(_) => Body::Grants(Vec::new()),
                            Request::Usage { .. } => Body::Usage(Vec::new()),
                            _ => Body::Approvals(Vec::new()),
                        }),
                    });
                }
            }
            None if matches!(
                request,
                Request::Modules | Request::UnloadModule { .. } | Request::ModuleRequests
            ) =>
            {
                self.adopt_modules(usize::MAX).map_err(no_memory)?;
            }
            None => {}
        }
        match request {
            Request::Run(run) => self.run(id, run),
            Request::List => self.list(None, None),
            Request::From { from, request } => match *request {
                Request::List => self.list(Some(from), None),
                Request::Grants(cell) => self.grants(cell, Some(from)),
                _ => self.approvals(Some(from)),
            },
            Request::Suspend(target) => {
                let cell = self.live(target)?;
                let snapshot = self
                    .host
                    .suspend(cell)
                    .ok_or((Error::NoMemory, String::from("the snapshot does not fit")))?;
                let bytes = snapshot.held_bytes();
                self.reap();
                self.entry(target)?.place = Place::Suspended(snapshot);
                Ok(Body::Bytes(bytes))
            }
            Request::Resume(target) => self.resume(target),
            Request::Fork {
                cell: target,
                n,
                placement,
                watch,
            } => {
                if n == 0 || n > MAX_FORK {
                    return Err((Error::Failed, format!("from 1 to {MAX_FORK} children")));
                }
                let template = match self.entry(target)?.place {
                    Place::Template(template) => Some(template),
                    _ => None,
                };
                let to = match (template, placement.is_root()) {
                    (_, true) => None,
                    (Some(_), false) => Some(self.target(&placement)?),
                    (None, false) => {
                        return Err((
                            Error::Invalid,
                            String::from(
                                "a running cell's copies are its siblings: only a template's \
                                 are placed",
                            ),
                        ));
                    }
                };
                let children = match template {
                    Some(template) => self.copies_of(template, n),
                    None => {
                        let cell = self.live(target)?;
                        self.host.fork(cell, n as usize)
                    }
                }
                .ok_or_else(|| (Error::NoMemory, self.no_room(target, n)))?;
                if let (Some((parent, spec)), Some(template)) = (to, template) {
                    // Each copy keeps a number unlike its template's.
                    let skip = self.host.tree().pid(template).unwrap_or(0);
                    for &child in &children {
                        if let Err(e) = self.host.place(child, parent, spec.clone(), skip) {
                            for &child in &children {
                                self.host.kill(child);
                            }
                            self.reap();
                            return Err(tree::tree_error(e));
                        }
                    }
                }
                let image = self.entry(target)?.image.clone();
                // Copies are siblings.
                let root = children.first().and_then(|&c| self.domain_of(c));
                let ids: Vec<u32> = children
                    .into_iter()
                    .map(|child| self.add(image.clone(), child, root))
                    .collect();
                if watch {
                    for &child in &ids {
                        self.entry(child)?.watchers.push(id);
                    }
                }
                Ok(Body::Cells(ids))
            }
            Request::KillTree(target) => self.kill_tree(target),
            Request::Signal {
                cell, sig, tree, ..
            } => self.signal(cell, sig, tree),
            Request::SuspendTree(target) => self.suspend_tree(target),
            Request::ResumeTree(target) => self.resume_tree(target),
            Request::Reparent { cell, to, cpus } => self.reparent(cell, to, cpus),
            Request::Approvals => self.approvals(None),
            Request::Answer {
                id: n,
                approve,
                shown,
            } => self.answer(n, approve, shown),
            Request::Policy {
                cell,
                egress,
                ceiling,
            } => self.policy(cell, &egress, ceiling.as_ref()),
            Request::Limits {
                cell,
                limits,
                budgets,
            } => self.limits(cell, &limits, budgets),
            Request::Scoped {
                root,
                save,
                request,
            } => self.scoped(id, root, save, *request),
            Request::Floor {
                deny,
                carved,
                index,
            } => {
                let (deny, carved) = (tree::floor_rules(&deny)?, tree::floor_rules(&carved)?);
                let index = tree::floor_rules(&index)?;
                (crate::cell::set_floor(&deny, &carved) && crate::cell::set_index(&index))
                    .then_some(Body::None)
                    .ok_or_else(|| (Error::Invalid, String::from("the floor does not fit")))
            }
            Request::Kill(target) => {
                let entry = self.entry(target)?;
                match core::mem::replace(&mut entry.place, Place::Ended(State::Killed)) {
                    Place::Live(cell) => {
                        self.host.kill(cell);
                        self.reap_as(audit::record);
                    }
                    Place::Suspended(snapshot) => {
                        self.end_suspended(target, snapshot);
                    }
                    Place::Template(template) => {
                        self.host.drop_template(template);
                        ended(audit::record, template, State::Killed);
                        self.end(target, State::Killed);
                    }
                    // Killing a cell that ended forgets it, once those who
                    // watch it have its output and its end.
                    Place::Ended(state) => {
                        entry.place = Place::Ended(state);
                        self.flush(PASS_NS);
                        // No room for the rest of its output.
                        self.tell_end(target);
                        self.cut_ports(target);
                        self.cells.retain(|e| e.id != target);
                        self.ended.retain(|&id| id != target);
                    }
                }
                Ok(Body::None)
            }
            Request::Output(target) => {
                let watchers = &mut self.entry(target)?.watchers;
                if watchers.len() >= WATCHERS {
                    return Err((Error::Invalid, String::from("too many watchers")));
                }
                watchers.push(id);
                Ok(Body::None)
            }
            // Listed or not, gone or not: an end racing the cell's is no
            // error. One lookup a cell, the table in order of identifier
            // (design D1 of `end-watches`).
            Request::Unwatch { id: watch, cells } => {
                for cell in cells {
                    if let Ok(i) = self.cells.binary_search_by_key(&cell, |e| e.id) {
                        self.cells[i].watchers.retain(|&w| w != watch);
                    }
                }
                Ok(Body::None)
            }
            Request::WriteFile { cell, path, data } => {
                let cell = self.live(cell)?;
                if self.host.write_file(cell, &path, &data) {
                    Ok(Body::None)
                } else {
                    Err((Error::Failed, String::from("cannot write the file")))
                }
            }
            Request::Connect { cell, port } => self.connect(id, cell, port),
            Request::Bytes { .. } => refuse(Error::Invalid), // taken by `handle`
            Request::Volumes => Ok(volumes::made(None)),
            // Done by now (`volumes::Server::ready`).
            Request::VolumeCreate { name, .. } | Request::VolumeGrow { name, .. } => {
                Ok(volumes::made(Some(&name)))
            }
            Request::VolumeRemove(_) => Ok(Body::None),
            Request::Usage { from, cell } => self.usage(from, cell, None),
            Request::Files { cell, path, after } => self.files(cell, &path, &after),
            Request::ReadFile {
                cell,
                path,
                at,
                len,
            } => self.read_file(cell, &path, at, len),
            Request::Stats => Ok(Body::Stats(self.stats())),
            Request::Shutdown => {
                // No cell runs again: what they wrote stays.
                self.host.commit_all();
                Ok(Body::None)
            }
            Request::Input { cell, data } => self.input(cell, Some(&data)),
            Request::CloseInput(cell) => self.input(cell, None),
            Request::Freeze(target) => {
                let cell = self.live(target)?;
                let out = self.host.take_output(cell).unwrap_or_default();
                self.entry(target)?.keep(&out);
                if !self.host.freeze(cell) {
                    // It ended meanwhile, or memory is short.
                    self.reap();
                    self.live(target)?;
                    let what = match self.host.is_parked(cell) {
                        true => "the page tables it gave up while it slept",
                        false => "the pages its resume left for later",
                    };
                    return Err((Error::NoMemory, format!("no room for {what}")));
                }
                self.entry(target)?.place = Place::Template(cell);
                Ok(Body::None)
            }
            Request::Publish { cell, attest } => self.publish(cell, attest),
            Request::Withdraw(target) => {
                let template = self.template_of(target)?;
                match self.host.withdraw(template) {
                    true => Ok(Body::None),
                    false => Err((
                        Error::Invalid,
                        format!("template {target} is not published"),
                    )),
                }
            }
            Request::Save {
                cell,
                host,
                track,
                since,
            } => match (track, since) {
                (false, None) => self.save(cell, host, false),
                _ => self.save_tracked(cell, host, track, since),
            },
            Request::SaveViews { cell, host } => self.save(cell, host, true),
            Request::SaveTree { cell, host } => self.save_tree(cell, host),
            Request::Load {
                size,
                template,
                host,
                placement,
                bind,
                bind_accel,
                bind_volume,
            } => {
                // A bundle is loaded from here, past `load`'s frame: a
                // debug build's stack holds the deeper path of its members.
                self.accel_bindable(template, &bind_accel)?;
                if template && !bind_volume.is_empty() {
                    return Err((
                        Error::Invalid,
                        String::from(
                            "a template takes no volume: grant its copies theirs once they run",
                        ),
                    ));
                }
                if !self.fetch(size, template, host, &placement, &bind)? {
                    return Ok(Body::Bytes(0)); // replied to at the end
                }
                match matches!(self.arrived, Some((cell::Loaded::Bundle(_), ..))) {
                    true => self.load_tree(
                        template
                            || !placement.is_root()
                            || !bind.is_empty()
                            || !bind_accel.is_empty(),
                        &bind_volume,
                    ),
                    false => {
                        let binds = (bind, bind_accel, bind_volume);
                        self.load(template, placement, binds)
                    }
                }
            }
            Request::LoadImage { size, host, digest } => self.load_image(size, host, digest),
            Request::Grant {
                to,
                object,
                rights,
                label,
            } => self.grant(to, &object, rights, &label),
            Request::Revoke(grant) => self.revoke(grant),
            Request::Grants(cell) => self.grants(cell, None),
            Request::Accel {
                name,
                models,
                budget,
                key,
            } => self.register_accel(name, &models, budget, key),
            Request::Accels => self.accels(),
            Request::LoadModule {
                template,
                ref name,
                ref version,
                ref digest,
                unsigned,
                ref egress,
                min,
            } => self.load_module(template, name, version, digest, unsigned, egress, min),
            Request::Modules => self.modules(),
            Request::UnloadModule {
                ref name,
                ref version,
                kill,
            } => self.unload_module(name, version, kill),
            Request::ModuleRequests => {
                // Room for the reply before anything is forgotten.
                let mut room: Vec<u8> = Vec::new();
                if room
                    .try_reserve_exact(8 * rhizo_control::cell::LOCKFILES_TAKEN)
                    .is_err()
                {
                    return Err((Error::NoMemory, String::from("the reply does not fit")));
                }
                drop(room);
                let taken = self.host.take_lockfiles().into_iter();
                let rows = taken.map(|m| rhizo_control::ModuleRequest {
                    cell: self.host_id(m.cell),
                    ..m
                });
                Ok(Body::ModuleRequests(rows.collect()))
            }
        }
    }
}

/// A request's name, and the host cell it is about (0: none), for the
/// audit log.
pub(super) fn about(request: &Request) -> (&'static str, u32) {
    match request {
        Request::Run(run) => ("run under", run.placement.parent),
        Request::Load { placement, .. } => ("load under", placement.parent),
        Request::LoadImage { .. } => ("load image", 0),
        Request::Fork { cell, .. } => ("fork", *cell),
        Request::Reparent { cell, .. } => ("reparent", *cell),
        Request::Policy { cell, .. } => ("policy", *cell),
        Request::Limits { cell, .. } => ("limits", *cell),
        Request::Scoped { root, .. } => ("scoped", *root),
        Request::Floor { .. } => ("floor", 0),
        Request::Kill(cell) => ("kill", *cell),
        Request::KillTree(cell) => ("kill --tree", *cell),
        Request::Signal {
            cell, tree: false, ..
        } => ("kill --signal", *cell),
        Request::Signal { cell, .. } => ("kill --signal --tree", *cell),
        Request::Suspend(cell) => ("suspend", *cell),
        Request::SuspendTree(cell) => ("suspend --tree", *cell),
        Request::Resume(cell) => ("resume", *cell),
        Request::ResumeTree(cell) => ("resume --tree", *cell),
        Request::Output(cell) => ("output", *cell),
        Request::Unwatch { .. } => ("unwatch", 0),
        Request::Connect { cell, .. } => ("connect", *cell),
        Request::Bytes { .. } => ("bytes", 0),
        Request::Usage { cell, .. } => ("usage", *cell),
        Request::Files { cell, .. } => ("files", *cell),
        Request::ReadFile { cell, .. } => ("read file", *cell),
        Request::Volumes => ("volumes", 0),
        Request::VolumeCreate { .. } => ("volume create", 0),
        Request::VolumeGrow { .. } => ("volume grow", 0),
        Request::VolumeRemove(_) => ("volume rm", 0),
        Request::CloseInput(cell) => ("close input", *cell),
        Request::Freeze(cell) => ("freeze", *cell),
        Request::WriteFile { cell, .. } => ("write file", *cell),
        Request::Input { cell, .. } => ("input", *cell),
        Request::Save { cell, .. } => ("save", *cell),
        Request::SaveTree { cell, .. } => ("save --tree", *cell),
        Request::SaveViews { cell, .. } => ("save --with-views", *cell),
        Request::Publish { cell, .. } => ("publish", *cell),
        Request::Withdraw(cell) => ("withdraw", *cell),
        Request::Grant { to, .. } => ("grant to", *to),
        Request::Revoke(_) => ("revoke", 0),
        Request::Grants(cell) => ("grants of", *cell),
        Request::Approvals => ("approvals", 0),
        Request::Answer { .. } => ("answer", 0),
        Request::Accel { .. } => ("accel", 0),
        Request::Accels => ("accels", 0),
        Request::LoadModule { template, .. } => ("load module from", *template),
        Request::Modules => ("modules", 0),
        Request::UnloadModule { .. } => ("unload module", 0),
        Request::ModuleRequests => ("module requests", 0),
        Request::List => ("list", 0),
        Request::From { request, .. } => about(request),
        Request::Stats => ("stats", 0),
        Request::Shutdown => ("shutdown", 0),
    }
}

/// What the host administers with `request`, audited once it is done.
pub(super) fn administered(request: &Request) -> Option<(Kind, String)> {
    let made = |what: String, p: &Placement| {
        let at = match p.parent {
            0 => String::from("a root"),
            parent => format!("under cell {parent}"),
        };
        Some((
            Kind::Created,
            format!(
                "{what}, {at}, label `{}`, egress {:?}, ceiling {:?}, limits {:?}, CPUs {:#x}",
                String::from_utf8_lossy(&p.label),
                p.egress,
                p.ceiling,
                p.limits,
                p.cpus
            ),
        ))
    };
    match request {
        Request::Run(run) => {
            let mut what = format!("run {}", String::from_utf8_lossy(&run.image));
            if let Some(digest) = &run.digest {
                what += &format!(" of image {}", image_name(digest));
            }
            match &run.modules {
                None if run.builder => what += " as a builder",
                None => {}
                Some(m) => {
                    what += &format!(
                        " with a module policy of {} entries, approver {}",
                        m.entries.len(),
                        if m.host { "host" } else { "parent" }
                    )
                }
            }
            if run.budgets != rhizo_control::Budgets::NONE {
                what += &format!(", {:?}", run.budgets);
            }
            made(what, &run.placement)
        }
        Request::LoadImage { digest, .. } => made(
            format!("load image {}", image_name(digest)),
            &Placement::root(),
        ),
        Request::Fork {
            cell, n, placement, ..
        } => made(format!("{n} copies of cell {cell}"), placement),
        Request::Load {
            template,
            placement,
            ..
        } => made(
            String::from(if *template {
                "load a template"
            } else {
                "load a cell"
            }),
            placement,
        ),
        Request::Reparent { to: 0, cpus: 0, .. } => {
            Some((Kind::Moved, String::from("made a root")))
        }
        Request::Reparent { to: 0, cpus, .. } => {
            Some((Kind::Moved, format!("made a root, CPUs {cpus:#x}")))
        }
        Request::Reparent { to, .. } => Some((Kind::Moved, format!("moved under cell {to}"))),
        Request::Policy {
            egress, ceiling, ..
        } => Some((
            Kind::Policy,
            format!("egress {egress:?}, ceiling {ceiling:?}"),
        )),
        Request::Limits {
            limits, budgets, ..
        } => Some((
            Kind::Limits,
            match *budgets == rhizo_control::Budgets::NONE {
                true => format!("{limits:?}"),
                false => format!("{limits:?} {budgets:?}"),
            },
        )),
        Request::VolumeCreate { name, shape, .. } => Some((
            Kind::Volume,
            format!(
                "volume `{}` made: {} blocks, {} files, a cache of {} blocks",
                String::from_utf8_lossy(name),
                shape.blocks,
                shape.files,
                shape.cache
            ),
        )),
        Request::VolumeGrow {
            name,
            blocks,
            files,
        } => {
            let to = |n: u32, what| match n {
                0 => format!("{what} as before"),
                n => format!("{n} {what}"),
            };
            let (blocks, files) = (to(*blocks, "blocks"), to(*files, "files"));
            let name = String::from_utf8_lossy(name);
            Some((
                Kind::Volume,
                format!("volume `{name}` grown: {blocks}, {files}"),
            ))
        }
        Request::VolumeRemove(name) => Some((
            Kind::Volume,
            format!("volume `{}` removed", String::from_utf8_lossy(name)),
        )),
        // Design D4a: every module loaded and unloaded.
        Request::LoadModule {
            template,
            name,
            version,
            digest,
            unsigned,
            ..
        } => Some((
            Kind::ModuleLoaded,
            format!(
                "module {} {} from template {template}, digest {}...{}",
                String::from_utf8_lossy(name),
                String::from_utf8_lossy(version),
                // The first 16 bytes: the whole would not fit a record.
                digest[..16]
                    .iter()
                    .map(|b| format!("{b:02x}"))
                    .collect::<String>(),
                if *unsigned { ", unsigned" } else { "" }
            ),
        )),
        Request::UnloadModule {
            name,
            version,
            kill,
        } => Some((
            Kind::ModuleUnloaded,
            format!(
                "module {} {}{}",
                String::from_utf8_lossy(name),
                String::from_utf8_lossy(version),
                if *kill { ", its children ended" } else { "" }
            ),
        )),
        // Every change of the floor and every exception to it (design D18).
        Request::Floor {
            deny,
            carved,
            index,
        } => Some((
            Kind::Floor,
            format!(
                "carved out {}, for builders {}, deny {}",
                rules_text(carved),
                rules_text(index),
                rules_text(deny)
            ),
        )),
        _ => None,
    }
}

/// `rules` for the audit log, as `rhizo up` takes them
/// (`tcp:10.0.2.2/32:11434`).
pub(super) fn rules_text(rules: &[rhizo_control::Rule]) -> String {
    if rules.is_empty() {
        return String::from("nothing");
    }
    let mut text = String::new();
    for (k, r) in rules.iter().enumerate() {
        let proto = match r.proto {
            rhizo_control::Proto::Tcp => "tcp",
            rhizo_control::Proto::Udp => "udp",
            rhizo_control::Proto::Any => "any",
        };
        let [a, b, c, d] = r.addr;
        let sep = if k == 0 { "" } else { "," };
        text += &format!(
            "{sep}{proto}:{a}.{b}.{c}.{d}/{}:{}-{}",
            r.prefix, r.lo, r.hi
        );
    }
    text
}

/// Records that a save was cut with at most `left` bytes sent.
pub(super) fn record_cut(cut: &Cut, left: usize) {
    let Cut {
        target,
        cell,
        n,
        crc,
    } = cut;
    let detail =
        format!("save of cell {target} cut: at most {left} of {n} bytes left, crc {crc:08x}");
    audit::record(Kind::Saved, *cell, 0, detail.as_bytes());
}
