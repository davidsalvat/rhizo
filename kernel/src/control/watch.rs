//! The cells' output to the host, and the cells that end.

use super::*;

impl Server {
    /// Writes into a cell's standard input, or closes it (design D1 of
    /// `add-interactive-chat`).
    pub(super) fn input(&mut self, target: u32, data: Option<&[u8]>) -> Outcome {
        let cell = self.live(target)?;
        match self.host.input(cell, data) {
            Some(Ok(())) => Ok(Body::None),
            Some(Err(e)) => Err(match e {
                rhizo_fs::Error::BadFd => (
                    Error::Failed,
                    String::from("the cell has no input from the host, or it was closed"),
                ),
                rhizo_fs::Error::Pipe => (
                    Error::Failed,
                    String::from("the cell closed its standard input"),
                ),
                rhizo_fs::Error::Again => (
                    Error::Failed,
                    format!(
                        "the cell's input is full ({} KiB unread)",
                        rhizo_fs::PIPE_CAP >> 10
                    ),
                ),
                _ => (Error::NoMemory, String::new()),
            }),
            None => refuse(Error::NotRunning),
        }
    }

    /// Takes the cells that ended (or were suspended) from the kernel: their
    /// last output, and how they ended.
    pub(super) fn reap(&mut self) {
        self.reap_as(audit::caused);
    }

    /// [`reap`](Self::reap), their ends recorded with `record`: as the
    /// host's doing when it just killed them.
    pub(super) fn reap_as(&mut self, record: audit::Recorder) {
        for finished in self.host.take_finished() {
            let Some(entry) = self.cells.iter_mut().find(|e| e.cell == finished.id) else {
                continue;
            };
            entry.keep(&Captured {
                bytes: finished.output,
                lost: finished.lost,
            });
            if finished.ending != Ending::Suspended {
                // A suspended cell ends when its parent's end cascades.
                if let Place::Suspended(snapshot) = &entry.place {
                    cell::close_parked(snapshot);
                }
                let state = match finished.ending {
                    Ending::Exit(code) => State::Exited(code),
                    Ending::Fault => State::Fault,
                    Ending::Killed | Ending::OutOfCpu | Ending::Suspended | Ending::Signal(_) => {
                        State::Killed
                    }
                };
                if let Ending::Signal(sig) = finished.ending {
                    entry.signal = u8::try_from(sig).ok();
                }
                let id = entry.id;
                match finished.short {
                    None => ended(record, finished.id, state),
                    Some(short) => record(Kind::Ended, finished.id, 0, starved(&short).as_bytes()),
                }
                self.ports_ended(finished.id, matches!(finished.ending, Ending::Exit(_)));
                self.end(id, state);
            }
        }
        let mut left = self.host.left_counts();
        if !left.is_empty() {
            // Once over the rows, however many cells a subtree has.
            left.sort_unstable_by_key(|&(cell, _)| cell);
            for e in &mut self.cells {
                if let Ok(i) = left.binary_search_by_key(&e.cell, |&(cell, _)| cell) {
                    e.counted = Some(left[i].1.after(e.counted));
                }
            }
        }
        if core::mem::take(&mut self.news.0) {
            self.end_waiting();
        }
    }

    /// Adds a row, with room for its end in the list of those that ended:
    /// a cell ends also when there is no memory.
    pub(super) fn enter(&mut self, entry: Entry) {
        self.cells.push(entry);
        self.ended.reserve(self.cells.len() - self.ended.len());
    }

    /// Host cell `id` ended as `state`: its row waits to be forgotten.
    pub(super) fn end(&mut self, id: u32, state: State) {
        if let Ok(entry) = self.entry(id) {
            let place = core::mem::replace(&mut entry.place, Place::Ended(state));
            self.ended.push(id);
            self.news = (true, true);
            // Its subtree ended.
            if let Place::Suspended(snapshot) = place {
                self.leave(id, snapshot);
            }
        }
    }

    /// Suspended host cell `id` is killed with its `snapshot`.
    pub(super) fn end_suspended(&mut self, id: u32, snapshot: Snapshot) {
        cell::close_parked(&snapshot);
        self.host.drop_snapshot(&snapshot);
        self.leave(id, snapshot);
        self.cut_ports(id);
        match self.kernel_of(id) {
            // Never resumed: the kernel has no cell to name.
            0 => {
                let detail = format!("Killed: loaded cell {id}");
                audit::record(Kind::Ended, 0, 0, detail.as_bytes());
            }
            cell => ended(audit::record, cell, State::Killed),
        }
        self.end(id, State::Killed);
    }

    /// Ends the cells that wait for a parent that ended (design D5 of
    /// `bound-waiting-loads`), and the rows of templates that went with
    /// theirs, which leave no ending behind.
    pub(super) fn end_waiting(&mut self) {
        for i in 0..self.cells.len() {
            let e = &self.cells[i];
            let over = |id| {
                self.at(id)
                    .is_none_or(|p| matches!(p.place, Place::Ended(_)))
            };
            let end = match &e.place {
                Place::Suspended(_) => e.waits_for().is_some_and(over),
                Place::Template(t) => self.host.tree().get(*t).is_none(),
                _ => false,
            };
            if !end {
                continue;
            }
            let id = e.id;
            let ended = Place::Ended(State::Killed);
            match core::mem::replace(&mut self.cells[i].place, ended) {
                Place::Suspended(snapshot) => self.end_suspended(id, snapshot),
                _ => self.end(id, State::Killed),
            }
        }
        // None of them has cells waiting for it.
        self.news.0 = false;
    }

    /// Forgets rows of ended cells past the bounds (design D6 of
    /// `bound-waiting-loads`), once their watchers and the audit log had
    /// their ends. Without the memory to look, the next turn does.
    pub(super) fn forget(&mut self) {
        if !core::mem::take(&mut self.news.1) {
            return;
        }
        let row = |&id: &u32| self.at(id).map_or((0, 0), |e| (e.root, e.out.len()));
        let mut rows: Vec<(u32, usize)> = Vec::new();
        if rows.try_reserve_exact(self.ended.len()).is_err() {
            self.news.1 = true;
            return;
        }
        rows.extend(self.ended.iter().map(row));
        let max = (cap::limits::ENDED_MAX, cap::limits::ENDED_OUTPUT_MAX);
        let Ok(mut gone) = cap::forgotten(&rows, max) else {
            self.news.1 = true;
            return;
        };
        if gone.is_empty() {
            return;
        }
        for row in &mut gone {
            *row = self.ended[*row] as usize;
        }
        gone.sort_unstable();
        // A row whose watchers do not know its end yet, or with bytes left for
        // connections to its ports, only loses its output.
        let ports = self.inbound.cells();
        gone.retain(|&id| match self.entry(id as u32) {
            Ok(e) if !e.watchers.is_empty() || ports.binary_search(&e.cell).is_ok() => {
                e.cut += core::mem::take(&mut e.out).len() as u64;
                self.news.1 = true;
                false
            }
            _ => true,
        });
        let kept = |id: &u32| gone.binary_search(&(*id as usize)).is_err();
        self.cells.retain(|e| kept(&e.id));
        self.ended.retain(kept);
    }

    /// Sends watched cells' new output, and what cells sent on connections
    /// to their ports: an equal part of the room in the queue for each
    /// watcher and for all such connections of a cell together (design D6 of
    /// `publish-ports`), for `most` nanoseconds or a little more; returns how
    /// long it took. Tells watchers when their cell ended. With too little
    /// room or time for all, cells take turns.
    pub(super) fn flush(&mut self, most: u64) -> u64 {
        let start = now_ns();
        self.pass(start + most);
        now_ns() - start
    }

    /// [`flush`](Self::flush), until `end`.
    pub(super) fn pass(&mut self, end: u64) {
        let mut room = room(OUTPUT_QUEUED);
        let watchers: usize = self.cells.iter().map(|e| e.watchers.len()).sum();
        let mut ports_room = publish::ports_room(&mut self.ahead);
        let ports = match ports_room {
            0 => Vec::new(),
            _ => self.inbound.ready(),
        };
        let takers = watchers + ports.len();
        if takers == 0 || room < ROOM_MIN {
            return;
        }
        let part = (room / takers).max(PART_MIN);
        let ports_part = part.min((ports_room / ports.len().max(1)).max(PART_MIN));
        // The first cell whose connections found no room: next time's first.
        let mut left_out = None;
        let first = self.cells.partition_point(|e| e.id < self.turn);
        for i in (first..self.cells.len()).chain(0..first) {
            let from = now_ns();
            let over = from >= end;
            let entry = &mut self.cells[i];
            let (cell, had) = (entry.cell, room);
            let mut sends = ports.binary_search(&entry.cell).is_ok();
            if sends && ports_part > ports_room {
                left_out.get_or_insert(entry.id);
                sends = false;
            }
            if over || part * (entry.watchers.len() + usize::from(sends)) > room {
                self.turn = left_out.unwrap_or(entry.id);
                return;
            }
            if sends {
                let n = publish::send_part(
                    &mut self.inbound,
                    &mut self.ahead,
                    &mut self.host,
                    entry.cell,
                    ports_part,
                    end,
                );
                room -= n;
                ports_room -= n;
            }
            if entry.watchers.is_empty() {
                self.charge_sent(cell, had - room, from);
                continue;
            }
            // What waits here goes first; the rest waits in the cell's own
            // capture, which is bounded.
            if !entry.waits()
                && let Place::Live(cell) = entry.place
                && let Some(new) = self.host.take_output(cell)
            {
                (entry.out, entry.lost) = (new.bytes, new.lost);
            }
            let data = entry.next((part - FRAMES).min(MAX_OUTPUT));
            let n = data.len();
            if n > 0 || matches!(entry.place, Place::Ended(_)) {
                room -= (n + FRAMES) * entry.watchers.len();
            }
            if n > 0 {
                let message = Message::Output {
                    cell: entry.id,
                    data,
                };
                for &w in &entry.watchers {
                    send(w, &message);
                }
            }
            if !entry.waits() {
                let id = entry.id;
                self.tell_end(id);
            }
            self.charge_sent(cell, had - room, from);
        }
        if let Some(id) = left_out {
            self.turn = id;
        }
    }

    /// Charges kernel cell `cell` the time since `from`, if `n` bytes of its
    /// went to the host in it; 0 is no cell's number.
    pub(super) fn charge_sent(&mut self, cell: u32, n: usize, from: u64) {
        if n > 0 && cell != 0 {
            self.host.charge_moved(cell, now_ns() - from);
        }
    }

    /// Tells the watchers of host cell `id` how it ended, if it did, and how
    /// much of its output they do not get.
    pub(super) fn tell_end(&mut self, id: u32) {
        if let Ok(entry) = self.entry(id)
            && let Place::Ended(state) = entry.place
        {
            let left = entry.cut + entry.out.len() as u64 + entry.lost;
            for w in entry.watchers.drain(..) {
                if left > 0 {
                    let (cell, data) = (entry.id, lost(left));
                    send(w, &Message::Output { cell, data });
                }
                send(
                    w,
                    &Message::Ended {
                        cell: entry.id,
                        state,
                        signal: entry.signal,
                    },
                );
            }
        }
    }
}

/// How a cell ended for want of memory, for people on the host (change
/// `finite-default-limits`, design D6): the cell is told nothing.
pub(super) fn starved(short: &cell::Short) -> String {
    let (held, copied) = (short.held, short.copied);
    let why = match short.by {
        memory::Refused::Rule => "a cell without a memory limit leaves a quarter free for others",
        memory::Refused::Full => "the VM has none left",
        memory::Refused::Limit => {
            return format!(
                "Fault: out of memory: it reached its own limit of {} MiB; it held {held} MiB",
                short.limit
            );
        }
    };
    format!(
        "Fault: out of memory: {why}; it held {held} MiB of its own and copied {copied} MiB it shared"
    )
}

/// Audits the end of kernel cell `cell` with `record`.
pub(super) fn ended(record: audit::Recorder, cell: u32, state: State) {
    record(Kind::Ended, cell, 0, format!("{state:?}").as_bytes());
}

/// What takes the place of `n` bytes in a cell's output.
pub(super) fn lost(n: u64) -> Vec<u8> {
    format!("\n[rhizo: {n} bytes of output lost, as the kernel had no room for them]\n")
        .into_bytes()
}
