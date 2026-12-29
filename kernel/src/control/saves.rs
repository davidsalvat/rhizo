//! Saves that read the cell's own pages, in steps (design D7 of
//! `speed-up-snapshot-transfers`): the checksum, the record that names it,
//! the bytes, and the frames given back. The cell may be resumed or killed
//! meanwhile.

use super::*;
use crate::cell::Saved;

/// A save in progress.
pub(super) struct Save {
    /// The command, and the scope that asked, for the record.
    how: &'static str,
    scope: String,
    to: rhizo_control::Host,
    pub(super) cut: Cut,
    pub(super) saved: Saved,
    stage: Stage,
    /// The reply, until it is sent.
    body: Body,
}

#[expect(clippy::large_enum_variant, reason = "one at a time")]
enum Stage {
    /// The checksum is taken.
    Sum,
    /// The record waits to leave the VM, until then; whether all records
    /// went into the queue.
    Record(u64, bool),
    Bytes(cell::Stream),
    /// Its frames go back, those of the pages below this one.
    Over(usize),
}

impl Save {
    /// Goes on until `until_ns` (one step at least), reading the snapshot in
    /// `cells` unless it has its own. Returns the end of its stage, if it
    /// came.
    pub(super) fn part(
        &mut self,
        host: &mut Host,
        cells: &[Entry],
        until_ns: u64,
    ) -> Option<Result<(), cell::Transfer>> {
        let saved = &mut self.saved;
        let target = self.cut.target;
        let at = cells.binary_search_by_key(&target, |e| e.id);
        let theirs = at.ok().and_then(|at| match &cells[at].place {
            Place::Suspended(snapshot) => Some(snapshot),
            _ => None,
        });
        if theirs.is_none() && saved.is_theirs() {
            // Not reached: whoever takes the snapshot tells the save.
            return Some(Err(cell::Transfer::Changed));
        }
        match &mut self.stage {
            Stage::Sum => {
                self.cut.crc = saved.sum(theirs, until_ns)?;
                Some(Ok(()))
            }
            // Looked at in full by `record_left`.
            Stage::Record(over, _) => {
                (crate::vsock::finish(0) || now_ns() >= *over).then_some(Ok(()))
            }
            Stage::Bytes(stream) => host.part_of(stream, Some((saved, theirs)), until_ns),
            Stage::Over(below) => saved.free(below, until_ns).then_some(Ok(())),
        }
    }
}

impl Server {
    /// Begins the save `how` of host cell `target` to the host.
    pub(super) fn begin_save(
        &mut self,
        how: &'static str,
        target: u32,
        to: rhizo_control::Host,
        saved: Saved,
        body: Body,
    ) {
        let scope = self.scope_text();
        let cut = Cut {
            target,
            cell: self.kernel_of(target),
            n: saved.len(),
            crc: 0,
        };
        self.opened = Some(Work::Save(Box::new(Save {
            how,
            scope,
            to,
            cut,
            saved,
            stage: Stage::Sum,
            body,
        })));
    }

    /// The scope that asks, for a record.
    pub(super) fn scope_text(&self) -> String {
        let text = |root| format!(", scoped to cell {root}");
        self.scope.map_or(String::new(), text)
    }

    /// The save in progress whose bytes are still read, if it is one.
    fn saving(&mut self) -> Option<&mut Save> {
        match &mut self.moving.as_mut()?.work {
            Work::Save(save) if !matches!(save.stage, Stage::Over(_)) => Some(save),
            _ => None,
        }
    }

    /// The save in progress that reads the snapshot of suspended cell
    /// `target`.
    fn saving_of(&mut self, target: u32) -> Option<&mut Save> {
        self.saving()
            .filter(|s| s.cut.target == target && s.saved.is_theirs())
    }

    /// Whether a save's record waits to leave: nothing but replies goes into
    /// the queue to the host then.
    pub(super) fn recording(&mut self) -> bool {
        self.saving()
            .is_some_and(|s| matches!(s.stage, Stage::Record(..)))
    }

    /// Goes on with save `id`, asked at `since`, whose stage ended (`end`).
    pub(super) fn save_ended(
        &mut self,
        id: Option<u32>,
        since: u64,
        mut save: Box<Save>,
        end: Result<(), cell::Transfer>,
    ) {
        if let (Err(e), Stage::Sum | Stage::Record(..)) = (end, &save.stage) {
            return self.reply_save(id, since, save, Err(transfer(e)));
        }
        let outcome = match &mut save.stage {
            Stage::Sum => self
                .record(save.how, &save.cut, &save.to, &save.scope)
                .map(|(until, all)| save.stage = Stage::Record(until, all)),
            Stage::Record(over, all) => match self.record_left(*over, all) {
                None => Ok(()),
                Some(false) => Err(()),
                Some(true) => {
                    let to = &save.to;
                    match cell::Stream::file(to.ip, to.port, to.token) {
                        Ok(stream) => {
                            save.stage = Stage::Bytes(stream);
                            Ok(())
                        }
                        Err(e) => {
                            record_cut(&save.cut, 0);
                            return self.reply_save(id, since, save, Err(transfer(e)));
                        }
                    }
                }
            },
            Stage::Bytes(_) => {
                let outcome = match end {
                    Ok(()) => Ok(core::mem::replace(&mut save.body, Body::None)),
                    Err(e) => {
                        record_cut(&save.cut, save.saved.sent());
                        Err(transfer(e))
                    }
                };
                return self.reply_save(id, since, save, outcome);
            }
            Stage::Over(_) => return,
        };
        match outcome {
            Ok(()) => {
                self.moving = Some(Moving {
                    id,
                    since,
                    work: Work::Save(save),
                });
            }
            Err(()) => self.reply_save(id, since, save, refuse_unrecorded()),
        }
    }

    /// Ends transfer `m` before its last byte, for `why`. What a load held
    /// goes back in parts, and nobody waits for its reply.
    pub(super) fn cut(&mut self, m: Moving, why: String) {
        match m.work {
            Work::Save(save) => return self.cut_save(m.id, m.since, save, why),
            Work::Whole(stream, _, cut) => {
                record_cut(&cut, stream.sent());
                stream.cut();
            }
            Work::Load(mut stream, _) | Work::Refused(mut stream, _) => {
                stream.end();
                let work = Work::Refused(stream, refuse(Error::Failed));
                self.moving = Some(Moving {
                    id: None,
                    since: m.since,
                    work,
                });
                return;
            }
        }
        if let Some(id) = m.id {
            failed(id, 0, Error::Failed, why);
        }
    }

    /// Keeps the record of the save `how` that `cut` describes, for the scope
    /// `scope` (design D1 and D7 of `record-saves-in-the-kernel`): until when
    /// it may take to leave the VM, and whether it is in the queue. `Err` if
    /// it cannot be kept: no byte goes then.
    pub(super) fn record(
        &mut self,
        how: &str,
        cut: &Cut,
        to: &rhizo_control::Host,
        scope: &str,
    ) -> Result<(u64, bool), ()> {
        let Cut {
            target,
            cell,
            n,
            crc,
        } = *cut;
        let ([a, b, c, d], port) = (to.ip, to.port);
        let detail = format!(
            "{how} of cell {target}, {n} bytes, crc {crc:08x}, to {a}.{b}.{c}.{d}:{port}{scope}"
        );
        let _ = self.audit(); // makes room for it
        if !audit::recorded(Kind::Saved, cell, 0, detail.as_bytes()) {
            return Err(());
        }
        let all = self.audit();
        // Once some of the queue left, the host reads again.
        let wait = match self.stuck == Some(crate::vsock::left()) {
            true => STUCK_NS,
            false => FINISH_NS,
        };
        Ok((now_ns() + wait, all))
    }

    /// Whether the record left, all of it being in the queue (`all`) or
    /// going there now; `None` while it may, until `over`.
    pub(super) fn record_left(&mut self, over: u64, all: &mut bool) -> Option<bool> {
        // With its connection gone it never does.
        let late = now_ns() >= over || link::connection() != self.vsock;
        let mut left = link::finish(self.vsock, 0);
        if left && !*all {
            *all = self.audit();
            left = *all && link::finish(self.vsock, 0);
        }
        if !left && !late {
            return None;
        }
        self.stuck = (!left).then(crate::vsock::left);
        Some(left)
    }

    /// Replies to save `id` and gives back what it holds, its frames in
    /// steps.
    fn reply_save(&mut self, id: Option<u32>, since: u64, mut save: Box<Save>, outcome: Outcome) {
        save.saved.settle();
        if let Some(id) = id {
            reply(id, now_ns() - since, outcome);
        }
        if save.saved.pages() > 0 {
            save.stage = Stage::Over(save.saved.pages());
            self.moving = Some(Moving {
                id,
                since,
                work: Work::Save(save),
            });
        }
    }

    /// Ends save `id` before its last byte, for `why`.
    fn cut_save(&mut self, id: Option<u32>, since: u64, mut save: Box<Save>, why: String) {
        match core::mem::replace(&mut save.stage, Stage::Sum) {
            // Its reply is sent.
            stage @ Stage::Over(_) => {
                save.stage = stage;
                self.moving = Some(Moving {
                    id,
                    since,
                    work: Work::Save(save),
                });
                return;
            }
            Stage::Bytes(stream) => {
                record_cut(&save.cut, save.saved.sent());
                stream.cut();
            }
            Stage::Record(..) => record_cut(&save.cut, 0),
            Stage::Sum => {}
        }
        self.reply_save(id, since, save, Err((Error::Failed, why)));
    }

    /// The snapshot that suspended cell `target` is resumed from, `whole` if
    /// no save reads that. Else the save keeps it, lent to the host for the
    /// resume, and the cell gets one of its own; if that does not fit, it is
    /// the save that ends.
    pub(super) fn separate(&mut self, target: u32, whole: Snapshot) -> Snapshot {
        if self.saving_of(target).is_none() {
            return whole;
        }
        let Some(Moving {
            id,
            since,
            work: Work::Save(mut save),
        }) = self.moving.take()
        else {
            return whole; // Not reached.
        };
        match self.host.beside(&mut save.saved, whole) {
            Ok(own) => {
                let work = Work::Save(save);
                self.moving = Some(Moving { id, since, work });
                own
            }
            Err(whole) => {
                let why = "its cell was resumed, and memory cannot hold both";
                self.cut_save(id, since, save, String::from(why));
                whole
            }
        }
    }

    /// The end of a resume of `target` after [`separate`](Self::separate):
    /// the save has its snapshot. Of one refused, which gives back `own`, the
    /// cell has it as before; returns the snapshot it stays suspended in.
    pub(super) fn separated(&mut self, target: u32, own: Option<Snapshot>) -> Option<Snapshot> {
        let Some(whole) = self.host.take_lent() else {
            return own;
        };
        let saved = self.saving_of(target).map(|save| &mut save.saved);
        match (own, saved) {
            (Some(own), Some(saved)) => {
                saved.undo(own, &whole);
                Some(whole)
            }
            (None, Some(saved)) => {
                saved.keep(whole);
                None
            }
            // Not reached: the save goes on.
            (own, None) => own.map(|_| whole),
        }
    }

    /// Host cell `target` ended while suspended, and leaves its `snapshot`
    /// to the save that reads it, if one does.
    pub(super) fn leave(&mut self, target: u32, snapshot: Snapshot) {
        if let Some(save) = self.saving_of(target) {
            save.saved.keep(snapshot);
        }
    }
}

/// The refusal of a save whose record cannot be kept or does not leave.
pub(super) fn refuse_unrecorded<T>() -> Result<T, (Error, String)> {
    let why = "the audit log is full: no save goes unrecorded";
    Err((Error::Failed, String::from(why)))
}
