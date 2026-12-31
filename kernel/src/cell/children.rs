//! Children a cell makes through its kernel endpoint (spec
//! `cell-hierarchy`, "Children made by a cell"; design D13 and D14 of
//! `add-cell-hierarchy`, task 4.2): a `spawn` request makes a copy of the
//! requester, a copy of a template it holds a control handle on, or a
//! program from a copy of its files, as the requester's
//! child, with limits carved from its budget, policies within its own and
//! only the handles the request passes. The requester gets a control handle
//! on it, `cell/<label>`, and the end of a channel to it if it asked.
//!
//! The child is made and given its handles before it ever runs, so it
//! never holds anything but what it was given; anything refused on the way
//! leaves no trace of it.

use super::asks::*;
use super::*;
use rhizo_cap::{Actor, Ask, Label, Object, Rights, Spec};
use rhizo_control::OnParentEnd as WireOnParentEnd;
use rhizo_control::cell::{Source, Spawn};
use rhizo_fs::{Kept, Place};

const ENOEXEC: u16 = 8;

/// In-kernel tests: how long a child in its place in the tree still shares its
/// parent's files, for the parent to run meanwhile on another CPU.
#[cfg(feature = "ktest")]
pub(crate) static PAUSE_NS: AtomicU64 = AtomicU64::new(0);

/// What a `spawn` asks of the tree: `EINVAL` for an empty label, which
/// would name no control handle.
fn spec_of(s: &Spawn) -> Result<Spec, u16> {
    let name = label(&s.label)?;
    if name.as_bytes().is_empty() {
        return Err(EINVAL);
    }
    let l = &s.limits;
    Ok(Spec {
        limits: rhizo_cap::Limits {
            memory: l.memory,
            cpu_ns: l.cpu_ns,
            sockets: l.sockets,
            cells: l.cells,
        },
        on_parent_end: match s.on_parent_end {
            WireOnParentEnd::Cascade => rhizo_cap::OnParentEnd::Cascade,
            WireOnParentEnd::Promote => rhizo_cap::OnParentEnd::Promote,
        },
        egress: egress(&s.egress)?,
        ceiling: s.ceiling.as_ref().map(egress).transpose()?,
        label: name,
        ..Spec::default()
    })
}

/// What a program that cannot start was refused for.
fn exec_errno(e: &rhizo_abi::ExecError) -> u16 {
    match e {
        rhizo_abi::ExecError::File(e) => fs_errno(*e),
        rhizo_abi::ExecError::Elf(ElfError::OutOfMemory) => ENOMEM,
        rhizo_abi::ExecError::Elf(_) => ENOEXEC,
    }
}

impl Host {
    /// Answers `spawn` from `asked.cell` (design D14): the child's number in
    /// the requester's domain, and the requester's end of the channel to
    /// it if one was asked for. Refused, leaving nothing behind: a kernel
    /// endpoint for the child with rights the requester's lacks (`EACCES`),
    /// limits it cannot run in ([`can_run`]) or below what its program takes
    /// to load or a copy starts with (`ENOMEM`), an identifier past its domain's
    /// part ([`taking_id`](Self::taking_id)), a label or handle the request
    /// names badly, a control handle under that label already (`EEXIST`), a
    /// template it holds no control handle
    /// on or a source that cannot start, and as the tree and the
    /// grant table refuse the child and its handles.
    pub(super) fn spawn_for(
        &mut self,
        asked: &rhizo_net::Request,
        s: &Spawn,
    ) -> Result<(u32, Vec<u32>), u16> {
        let by = asked.cell;
        if s.kernel & !asked.rights != 0 {
            return Err(EACCES);
        }
        let spec = spec_of(s)?;
        can_run(spec.limits, s.channel.is_some())?;
        let mut passed = Vec::with_capacity(s.pass.len());
        for p in &s.pass {
            let l = label(&p.label)?;
            if l.as_bytes().is_empty() {
                return Err(EINVAL);
            }
            passed.push((
                self.named(asked, &p.handle)?,
                Rights::from_bits(p.rights),
                l,
            ));
        }
        let link = match &s.channel {
            Some(c) => match label(&c.label)? {
                l if l.as_bytes().is_empty() => return Err(EINVAL),
                l => Some((Rights::from_bits(c.rights), l)),
            },
            None => None,
        };
        let entry = Place::Cell(spec.label.as_bytes());
        match self.with_live(by, |l| l.fs.look(|t| t.rhizo_has(entry))) {
            Some(false) => {}
            Some(true) => return Err(EEXIST),
            None => return Err(ENOENT),
        }
        let name = spec.label.clone();
        let made = self.taking_id(by, |h| match &s.source {
            Source::Fork => match h.copies(by, 1, Some(spec.limits.memory)) {
                Some(mut c) => Ok((c.lives.pop().expect("one copy"), false, None)),
                None => Err(ENOMEM),
            },
            Source::Program { path, argv } => Ok((
                h.program_of(by, path, argv, spec.limits.memory)?,
                true,
                None,
            )),
            Source::Template(l) => {
                let t = h.controlled(asked, l)?;
                Ok((h.template_copy(by, t, spec.limits.memory)?, false, Some(t)))
            }
        });
        let (mut child, fresh, template) = made.map_err(cap_errno)??;
        if let Err(e) = self.enter_child(&mut child, by, spec, fresh, false) {
            Self::discard(&child);
            self.take_back(&child, by);
            return Err(cap_errno(e));
        }
        #[cfg(feature = "ktest")]
        {
            let until = now_ns() + PAUSE_NS.load(Ordering::Relaxed);
            while now_ns() < until {
                core::hint::spin_loop();
            }
        }
        if let Err(e) = self.bare_child(&mut child, by, template) {
            self.abandon(&child);
            return Err(e);
        }
        let id = child.cell.id;
        let given = self.give(&mut child, by, &passed, s.kernel);
        let reply = given.and_then(|()| self.link_child(&mut child, by, &name, link));
        match reply {
            Ok(give) => {
                let pid = child.cell.pid;
                // A copy's calls start again: what it waited on is gone.
                self.sync_networks(id); // before it runs
                self.admit(|s| file(s, None, child));
                Ok((pid, give))
            }
            Err(e) => {
                self.abandon(&child);
                Err(e)
            }
        }
    }

    /// Leaves `child`, entered under `by` and not yet run, with nothing it
    /// was not given: a copy of template `template` in another domain
    /// shares none of its private pages (design D21), copied within the
    /// child's own limit (`ENOMEM`); it holds no handle (design D13, fork
    /// from inside), nothing in its wipe ranges (design D22), and no live
    /// mount of a view it was not given (D11).
    pub(super) fn bare_child(
        &mut self,
        child: &mut Live,
        by: u32,
        template: Option<u32>,
    ) -> Result<(), u16> {
        if !child.demand.wx.is_empty() && !snapshot::wipe_copy(child) {
            return Err(ENOMEM);
        }
        let domain = |h: &Self, c: u32| h.tree.get().domain(c);
        if let Some(t) = template.filter(|&t| domain(self, t) != domain(self, by)) {
            let whose = self.needs_of(Actor::Cell(by));
            let list = self.public_frames_for(child, t, whose);
            let mut public = list.ok_or(ENOMEM)?;
            if !unshare_live(child, &mut CopyRoom::default(), &mut public) {
                return Err(ENOMEM);
            }
            if let Some(t) = template {
                self.copied_out(t);
            }
        }
        let gone = change(child, |l| l.fs.sole_mut().rhizo_clear()).map_err(fs_errno)?;
        with_net(|net| {
            for k in gone {
                if let Kept::Socket(h) = k {
                    net.release(h);
                }
            }
        });
        let views = self.with_handles(|_, _, grants| {
            // Its files are a copy of either's.
            [Some(by), template].into_iter().flatten().any(|c| {
                let mut held = grants.held_by(c);
                held.any(|(_, x)| matches!(x.object(), Object::View(_)))
            })
        });
        if views {
            child.fs.sole_mut().leave_views();
            child.disk_answered(); // a call on a volume it has not
        }
        Ok(())
    }

    /// A copy of template `t`, its output kept as live cell `by`'s is:
    /// `EINVAL` if `t` is no template, `ENOMEM` if it starts with more than
    /// `limit` bytes counted.
    pub(super) fn template_copy(&mut self, by: u32, t: u32, limit: u64) -> Result<Box<Live>, u16> {
        let (cell, fs, wx) = self
            .templates
            .iter()
            .find(|(c, ..)| c.id == t)
            .map(|(c, fs, wx)| (c, fs.clone(), wx.clone()))
            .ok_or(EINVAL)?;
        if !snapshot::may_copy(cell) {
            return Err(ENOMEM);
        }
        let mut cell = cell.clone();
        let template = cell.root;
        cell.quota.memory = u64::MAX; // until it is in the tree
        let (out, limited) = self
            .with_live(by, |l| {
                let limited = l.cell.quota.memory != u64::MAX;
                ((l.output.is_some(), l.echo), limited)
            })
            .ok_or(ENOENT)?;
        let aside = hold_for_copies(&fs, false, 1, limited).ok_or(ENOMEM)?;
        if limit / FRAME_SIZE < Quota::NONE.frames() {
            self.give_pages(t, template);
        }
        let meter = match self.aside_family(t) {
            Some(m) if m.counted() * FRAME_SIZE > limit => return Err(ENOMEM),
            Some(_) => self.fork_aside(t),
            None => None,
        };
        let Some(mut child) = self.child_of(cell, fs, wx, out, (false, limited), meter) else {
            self.put_aside(0);
            return Err(ENOMEM);
        };
        drop(aside);
        child.expire_timers();
        Ok(child)
    }

    /// The program at `path` in live cell `by`'s files, started with
    /// `argv` on a copy of them, its output kept as `by`'s is. What it takes
    /// to load counts in it, at most `limit` bytes of what `by` has left:
    /// past them it is refused with `ENOMEM` (design D1 of
    /// `count-kept-file-pages`), and so does the file data `by` counts, with
    /// a limit (design D7 of `count-inherited-memory`). They stay lent to it
    /// until it enters the tree, or [`take_back`](Self::take_back).
    fn program_of(
        &mut self,
        by: u32,
        path: &[u8],
        argv: &[Vec<u8>],
        limit: u64,
    ) -> Result<Box<Live>, u16> {
        let id = new_id().ok_or(ENOMEM)?;
        let (mut parent, wake) = self.take_cell(by).ok_or(ENOENT)?;
        if parent.fs.one().is_none() {
            self.requeue(parent, wake);
            return Err(EBUSY);
        }
        let kernel = user::cell_kernel_half();
        let kernel_half = user::CELL_ROOT_HAS_KERNEL_HALF.then_some(&kernel);
        let argv: Vec<&[u8]> = argv.iter().map(Vec::as_slice).collect();
        // From here to its place in the tree, that part of what is set aside
        // for `by` is its.
        let mut used = Meter::new(0, u64::MAX);
        let own = parent.frames.limit();
        let limited = own < Quota::NONE.frames();
        if limited {
            if !count_tables(&mut parent) {
                self.requeue(parent, wake);
                return Err(ENOMEM);
            }
            let blocks = parent.fs.sole().blocks();
            if blocks > parent.frames.left().min(limit / FRAME_SIZE) {
                self.requeue(parent, wake);
                return Err(ENOMEM);
            }
            // What the pot gets for them comes out of the same loan.
            let _ = parent.frames.fork_files(&mut used, blocks);
            // Set aside for it already.
            let _ = used.move_limit(parent.frames.lend(limit / FRAME_SIZE));
        }
        let cell = rhizo_abi::exec::<Format, _, _>(
            id,
            user::MACHINE,
            parent.fs.sole(),
            path,
            kernel_half,
            &mut DirectMap,
            &mut NewSpace,
            &mut cell_frames(&used),
            &mut KernelPages,
            &argv,
            &[],
            start_random(),
        );
        let made = cell.map(|mut cell| {
            // It sees what its parent sees of the CPU (design D2 of
            // `add-cpu-profile`).
            cell.cpu = parent.cell.cpu;
            // Without memory for its files it gets none, and ends below.
            let files = hold_for_copies(parent.fs.sole(), false, 1, limited).map(|_held| {
                let mut files = parent.fs.sole().clone();
                if used.shares_files() {
                    files.count_as_source();
                }
                files.set_program(path);
                fork_files(files, id)
            });
            let (output, echo) = (parent.output.is_some(), parent.echo);
            (cell, files, output, echo)
        });
        if limited && !matches!(made, Ok((_, Some(_), ..))) {
            used.gave_up_files(parent.fs.sole().blocks());
        }
        if made.is_err() && limited {
            memory::RESERVE.add(parent.frames.move_limit(own) + used.move_limit(u64::MAX));
        }
        self.requeue(parent, wake);
        let (cell, files, output, echo) = made.map_err(|e| exec_errno(&e))?;
        let refused = files.is_none();
        let mut live = self.new_live(cell, output, echo, files.unwrap_or_default(), 0);
        live.frames = used;
        if refused {
            Self::discard(&live);
            self.take_back(&live, by);
            return Err(ENOMEM);
        }
        Ok(live)
    }

    /// Gives `child`, entered under `by` and not yet run, the handles
    /// `passed` (each derived by `by` from its grant, with at most its
    /// rights, under its label: `chan/` for an endpoint, `cell/` for a cell
    /// handle) and a kernel endpoint with `kernel` rights unless 0. On
    /// failure, what it was given goes with it ([`abandon`]).
    ///
    /// [`abandon`]: Self::abandon
    pub(super) fn give(
        &mut self,
        child: &mut Live,
        by: u32,
        passed: &[(u32, Rights, Label)],
        kernel: u8,
    ) -> Result<(), u16> {
        let id = child.cell.id;
        for (g, rights, l) in passed {
            let made = self.with_handles(|net, tree, grants| {
                let object = grants.get(*g).map(rhizo_cap::Grant::object).ok_or(EBADF)?;
                let ask = Ask {
                    rights: *rights,
                    holder: id,
                    label: l.clone(),
                    ..Ask::default()
                };
                let d = grants
                    .derive(tree, by, *g, ask, &|_| rhizo_cap::AccelBudget::ZERO)
                    .map_err(cap_errno)?;
                match object {
                    Object::Endpoint(e) => match net.endpoint(e, d, *rights) {
                        Ok(s) => Ok((Place::Chan(l.as_bytes()), Kept::Socket(s))),
                        Err(_) => {
                            let _ = grants.revoke(tree, Actor::Host, d, &mut |_, _| {});
                            Err(ENOMEM)
                        }
                    },
                    Object::Cell(_) => Ok((Place::Cell(l.as_bytes()), Kept::Grant(d))),
                    // Views and accelerators are the host's to grant.
                    _ => {
                        let _ = grants.revoke(tree, Actor::Host, d, &mut |_, _| {});
                        Err(EINVAL)
                    }
                }
            })?;
            put(child, made)?;
        }
        if kernel != 0 {
            let (_, s) = self.kernel_end(id, kernel).map_err(cap_errno)?;
            put(child, (Place::Kernel, Kept::Socket(s)))?;
        }
        Ok(())
    }

    /// Gives `by` its control handle on `child`, `cell/<name>`, and makes
    /// the channel `link` asks for, its second end the child's
    /// `chan/<label>`: returns the sockets the reply passes on (`by`'s
    /// end of the channel). On failure the child keeps its end, which goes
    /// with it, and `by` holds nothing new.
    pub(super) fn link_child(
        &mut self,
        child: &mut Live,
        by: u32,
        name: &Label,
        link: Option<(Rights, Label)>,
    ) -> Result<Vec<u32>, u16> {
        let id = child.cell.id;
        let mut give = Vec::new();
        if let Some((rights, l)) = link {
            let [mine, theirs] = self.cell_channel(by, rights, id)?;
            give.push(mine.1);
            if let Err(e) = put(child, (Place::Chan(l.as_bytes()), Kept::Socket(theirs.1))) {
                self.with_handles(|net, tree, grants| {
                    undo_ends(net, tree, grants, &[mine, theirs])
                });
                return Err(e);
            }
        }
        let ask = Ask {
            rights: Rights::CONTROL,
            holder: by,
            label: name.clone(),
            ..Ask::default()
        };
        let control = self.with_handles(|net, tree, grants| {
            grants.grant(tree, net.channels(), Actor::Cell(by), Object::Cell(id), ask)
        });
        let entry = control.map_err(cap_errno).and_then(|g| {
            match self.put_entry(by, Place::Cell(name.as_bytes()), Kept::Grant(g)) {
                Some(Ok(())) => Ok(()),
                put => {
                    // The handle on the child goes with it.
                    Err(match put {
                        Some(Err(e)) => fs_errno(e),
                        _ => ENOENT,
                    })
                }
            }
        });
        if let Err(e) = entry {
            self.with_handles(|net, tree, grants| {
                for &s in &give {
                    if let Some((_, g, _)) = net.endpoint_of(s) {
                        let _ =
                            grants.revoke(tree, Actor::Host, g, &mut |id, _| net.grant_gone(id));
                    }
                    net.release(s);
                }
            });
            return Err(e);
        }
        Ok(give)
    }

    /// Lets go of `child`, entered in the tree but never run: the handles
    /// it holds and those on it end, its memory and sockets go, and its
    /// parent gets its budget back.
    pub(super) fn abandon(&mut self, child: &Live) {
        let id = child.cell.id;
        self.cell_left(id, Ending::Killed);
        shut_channels(&[id]);
        // Its limit goes back while its meter still has it.
        self.leave_child(child);
        Self::discard(child);
    }
}

/// Puts `kept` at its place in `child`'s `/run/rhizo`; what it names goes
/// with the child if that fails.
pub(super) fn put(child: &mut Live, (place, kept): (Place<'_>, Kept)) -> Result<(), u16> {
    match put_entry(child, place, kept) {
        Ok(()) => Ok(()),
        Err(e) => {
            if let Kept::Socket(h) = kept {
                with_net(|net| net.release(h));
            }
            Err(fs_errno(e))
        }
    }
}
