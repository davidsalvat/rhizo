//! What system calls count against the memory limit of their cell.

use super::*;

/// Kernel memory the cell's actions take besides its pages is counted
/// against its memory quota (design D4 of `add-cell-hierarchy`): what its
/// files hold, and its thread records.
impl<F: EntryFormat, M: PhysicalMemory, T, A: Frames, S: Kernel<F, M, A>>
    Context<'_, F, M, T, A, S>
{
    /// Counts `bytes` more against the cell's memory, then asks the kernel
    /// whether it has them: `false`, counting nothing, if either refuses.
    /// Counted first, a cell with a memory limit takes them out of what is
    /// set aside for it.
    pub(super) fn store(&mut self, bytes: u64) -> bool {
        if !self.frames.charge(bytes) && !(self.lent_back(bytes) && self.frames.charge(bytes)) {
            return false;
        }
        if self.has_counted(bytes) {
            return true;
        }
        self.frames.credit(bytes);
        false
    }

    /// Whether the kernel has `bytes` for what the cell's memory counts
    /// already: a cell with a memory limit has them, set aside within its
    /// limit (design D4 of `add-cell-hierarchy`), whatever other domains
    /// took; only a cell without one asks the kernel. Asking for a reserved
    /// cell too let cells of other domains, by exhausting the memory no
    /// reservation holds, make its file names, file data, sockets and
    /// threads fail (finding S30 in `docs/security.md`).
    pub(super) fn has_counted(&mut self, bytes: u64) -> bool {
        match self.frames.metered() {
            Some((_, limit)) if limit < Quota::NONE.frames() => {
                self.services.make_room();
                true
            }
            open => self
                .services
                .can_store(bytes, open.map_or(0, |(used, _)| used)),
        }
    }

    /// [`store`](Self::store) of `bytes` for a queue, taken only as it
    /// fills: they stay set aside for a cell with a memory limit.
    pub(super) fn store_queue(&mut self, bytes: u64) -> bool {
        if !self.frames.recount(bytes as i64, bytes as i64) {
            return false;
        }
        let stored = self.has_counted(bytes);
        if !stored {
            self.credit_queue(bytes);
        }
        stored
    }

    /// [`settle`](Self::settle) for a queue made, or not, after
    /// [`store_queue`](Self::store_queue) counted `most`.
    pub(super) fn settle_queue(&mut self, most: u64, was: Held) {
        let is = self.held();
        self.recount(most, most, was, is);
    }

    /// Counts what the cell's files `is` instead of what they `was`, and of
    /// `most` bytes, `queues` of them for queues, that were counted before.
    #[cold]
    #[inline(never)]
    pub(super) fn recount(&mut self, most: u64, queues: u64, was: Held, is: Held) {
        let heap = is.all as i64 - was.all as i64 - most as i64;
        let queues = is.queues as i64 - was.queues as i64 - queues as i64;
        if !self.frames.recount(heap, queues) {
            // More than asked, and past the limit.
            self.frames.recount(-(most as i64), queues);
        }
    }

    /// Gives back what [`store_queue`](Self::store_queue) counted.
    pub(super) fn credit_queue(&mut self, bytes: u64) {
        self.frames.recount(-(bytes as i64), -(bytes as i64));
    }

    /// Holds `bytes` a queue is about to take, until `release`: set aside
    /// already if the queue is `counted` and the cell has a memory limit,
    /// else asked of the kernel, and `false` if it has them not.
    #[cold]
    #[inline(never)]
    pub(super) fn hold_queue(&mut self, bytes: u64, counted: bool) -> bool {
        let holds = match self.reserved() {
            true => 0, // has no part in what the others leave free
            false => self.holds(),
        };
        if self.reserved() && counted {
            self.services.make_room();
            return self.services.set_aside(0, 0, bytes, 0);
        }
        self.services.set_aside(bytes, 0, 0, holds)
    }

    /// Frames counted for the cell.
    pub(super) fn holds(&self) -> u64 {
        self.frames.metered().map_or(0, |(used, _)| used)
    }

    /// Whether the cell has a memory limit, so is in a reserved domain.
    pub(super) fn reserved(&self) -> bool {
        self.frames
            .metered()
            .is_some_and(|(_, limit)| limit < Quota::NONE.frames())
    }

    /// Whether the kernel has `bytes` more memory for the cell's pages:
    /// what its memory limit leaves is set aside for it (design D4 of
    /// `add-cell-hierarchy`), and past it the kernel is not asked (design D1
    /// of `drop-only-what-serves`). Pages that may `replace` the cell's own
    /// are refused here only past the whole limit: what is replaced makes
    /// room as they come.
    pub(super) fn can_map(&mut self, bytes: u64, replace: bool) -> bool {
        self.lent_back(bytes);
        let Some(left) = self.limit_left() else {
            let holds = self.holds() + bytes.div_ceil(FRAME_SIZE);
            return self.services.can_store(bytes, holds);
        };
        let limit = self.frames.metered().map_or(0, |(_, limit)| limit);
        let fits = bytes <= left || replace && bytes.div_ceil(FRAME_SIZE) <= limit;
        if !fits {
            self.frames.over_limit();
        }
        fits
    }

    /// Bytes the cell's memory limit leaves it, set aside for it; `None`
    /// without one.
    pub(super) fn limit_left(&self) -> Option<u64> {
        match self.frames.metered() {
            Some((used, limit)) if limit < Quota::NONE.frames() => {
                Some(limit.saturating_sub(used).saturating_mul(FRAME_SIZE))
            }
            _ => None,
        }
    }

    /// Credits what the cell counts for others that hold what it copied, if
    /// they no longer do; looks only if its limit leaves less than `bytes`,
    /// or there is much of it. Returns whether it looked.
    #[inline]
    pub(super) fn lent_back(&mut self, bytes: u64) -> bool {
        let short = self.limit_left().is_none_or(|left| left < bytes);
        let looks = self.fs.may_have_back(short);
        if looks {
            let back = self.fs.lent_back();
            self.frames.credit(back);
        }
        looks
    }

    /// Holds the memory of the copies `c` until `release`, and counts what a
    /// cell counts of them against its memory. What a cell with a memory
    /// limit counts is set aside for it already, a pipe's longer buffer with
    /// the pipe, and so is the room its limit leaves: only the rest is asked
    /// of the kernel (design D2 of `bound-file-copies`). All that comes out of
    /// that room is counted before any of it is taken, for in a crew another
    /// process may have had it since the look (design D5 of
    /// `add-cell-processes`). Returns the bytes counted that others hold, and
    /// those counted only until `release`, or `None` without the memory.
    pub(super) fn take_copy(&mut self, c: rhizo_fs::Copies) -> Option<(u64, u64)> {
        let bytes = c.bytes;
        self.lent_back(c.names + c.lent + c.list);
        let ((counted, list), own, kept, holds) = match self.limit_left() {
            Some(left) => {
                let (paid, own, kept) = c.paid_of(left);
                (paid, own, kept, 0)
            }
            None => ((c.names, 0), 0, 0, self.copied_with(bytes)),
        };
        if own + kept > 0 {
            self.services.make_room();
        }
        let rest = bytes - own - kept;
        if bytes > 0 && !self.services.set_aside(rest, own, kept, holds) {
            return None;
        }
        let charged = match own.div_ceil(FRAME_SIZE) {
            // A cell past its limit is refused more, not what counts already.
            0 => counted + list == 0 || self.frames.charge(counted + list),
            own => {
                let own = self.frames.charge_own(counted + list, own);
                own.map(|n| self.services.own_counted(n)).is_some()
            }
        };
        if !charged {
            self.services.release();
        } else if !self.reserved() {
            self.frames.copied(bytes / FRAME_SIZE);
        }
        charged.then_some((counted - c.names, list))
    }

    /// [`files_hold`] of the cell's files, how much of it is for queues, and
    /// without a memory limit what they gave back that others hold: it freed
    /// nothing, so it is not credited (design D3 of
    /// `finite-default-limits`). Nor is it to a cell that shares counted
    /// files, but for what [`settle`](Self::settle) finds set aside for it.
    /// The volumes the cell owns count too, and no call takes one from it:
    /// only the host does, between calls.
    pub(super) fn held(&mut self) -> Held {
        let sums = self.fs.sums();
        // Most cells have none: looked at before the limit.
        let kept = match sums.kept {
            0 => 0,
            _ if self.reserved() && !self.frames.shares_files() => 0,
            kept => kept,
        };
        let queues = queues_of(sums.sockets, sums.pipes);
        Held {
            kept,
            all: sums.charged + queues + kept,
            queues,
        }
    }

    /// What a cell without a memory limit is asked by for `bytes` it copies
    /// of what its files share: what it copied and those (a source that
    /// holds much goes on), half as much again. So it is refused at twice
    /// what is left free and not at three times, as a page: a refusal here
    /// is an error the cell sees, and it still can write its pages, where a
    /// refusal ends it (design D3 of `finite-default-limits`).
    pub(super) fn copied_with(&mut self, bytes: u64) -> u64 {
        let copied = self.frames.copied(0) + bytes.div_ceil(FRAME_SIZE);
        copied + copied / 2
    }

    /// Before a cell without a memory limit copies a file block that others
    /// hold: whether it may, by all it copied, and counts it (design D3 of
    /// `finite-default-limits`).
    #[cold]
    #[inline(never)]
    pub(super) fn copy_block(&mut self) -> bool {
        let copied = self.copied_with(files::FILE_BLOCK);
        let given = self.services.can_store(files::FILE_BLOCK, copied);
        if given {
            self.frames.copied(files::FILE_BLOCK / FRAME_SIZE);
        }
        given
    }

    /// Before the cell changes a file block that is `shared`, if it counts
    /// file data others may count too: takes the frame set aside for its
    /// copy, or counts one (design D7 of `count-inherited-memory`), until
    /// [`end_copy`](Self::end_copy). `None` if nothing is to be copied, or
    /// for another cell.
    #[inline]
    pub(super) fn start_copy(
        &mut self,
        shared: impl Fn(&rhizo_fs::Tables) -> bool,
    ) -> Option<Copying> {
        if !self.frames.shares_files() || !self.fs.look(&shared) {
            return None;
        }
        self.services.make_room();
        let copied = self.fs.copied();
        let room = loop {
            match self.frames.start_file_copy() {
                Ok(()) => break Room::Pot,
                Err(true) => core::hint::spin_loop(),
                // Whoever took the last had let go of the block before.
                Err(false) if !self.fs.look(&shared) => return None,
                Err(false) if self.store(files::FILE_BLOCK) => break Room::Counted,
                Err(false) => break Room::None,
            }
        };
        Some(Copying { room, copied })
    }

    /// The change `copy` was for is done, or failed.
    pub(super) fn end_copy(&mut self, copy: Option<Copying>) {
        let Some(copy) = copy else { return };
        let made = self.fs.copied() != copy.copied;
        match copy.room {
            Room::Pot => self.frames.end_file_copy(made),
            Room::Counted if !made => self.frames.credit(files::FILE_BLOCK),
            _ => {}
        }
    }

    /// Makes the tables of the cell's files its own, which a copy of the cell
    /// may share, and counts them against its memory, if there is enough
    /// (change `bound-file-copies`).
    #[cold]
    #[inline(never)]
    pub(super) fn own_tables(&mut self) -> bool {
        let copies = self.fs.alone().map(|fs| fs.own_copies());
        let Some((lent, list)) = copies.and_then(|copies| self.take_copy(copies)) else {
            return false;
        };
        if let Some(fs) = self.fs.alone() {
            fs.own_lent(lent);
        }
        self.frames.credit(list);
        self.services.release();
        true
    }

    /// The error of call `sys`, with arguments `a`, on a cell that shares its
    /// tables, if it may change them and there is no memory to copy them.
    #[cold]
    #[inline(never)]
    pub(super) fn without_tables(&mut self, sys: Sys, a: [u64; 6]) -> Option<i64> {
        if !sys.changes_files(a) || self.own_tables() {
            return None;
        }
        // As a write without memory for a block.
        let file = self.fs.look(|t| t.kind(a[0] as u32)) == Ok(rhizo_fs::Kind::File);
        Some(match sys {
            Sys::Ftruncate if file => -files::ENOSPC,
            _ => -ENOMEM,
        })
    }

    /// Runs `op` on the cell's files. If it would copy what other cells
    /// share, the memory is asked for and held, and `op` runs once more,
    /// or twice: a volume's tables come first, then what is in them. Without
    /// it, `NoMemory`, and nothing changed.
    #[inline(always)]
    pub(super) fn copying<R>(
        &mut self,
        mut op: impl FnMut(&mut Self) -> rhizo_fs::Result<R>,
    ) -> rhizo_fs::Result<R> {
        let mut given = None;
        // One call of `op` in the code, so that it is inlined, and its
        // success looked at first: most calls copy nothing.
        loop {
            match op(self) {
                Ok(done) if given.is_none() => return Ok(done),
                Err(rhizo_fs::Error::NoMemory) if self.next_copies(&mut given) => {}
                done => {
                    if let Some(list) = given {
                        self.end_copies(list);
                    }
                    return done;
                }
            }
        }
    }

    /// Ends what is `given`, which was not enough, and gives what the last
    /// operation would copy. Returns whether it is given: `given` is then what
    /// it counts only until [`end_copies`](Self::end_copies).
    #[cold]
    #[inline(never)]
    pub(super) fn next_copies(&mut self, given: &mut Option<u64>) -> bool {
        if let Some(list) = *given {
            self.end_copies(list);
        }
        *given = self.give_copies();
        given.is_some()
    }

    /// What [`give_copies`](Self::give_copies) held and gave is over.
    #[cold]
    #[inline(never)]
    pub(super) fn end_copies(&mut self, list: u64) {
        self.fs.on(|t| t.end_grant());
        let back = self.fs.end_lend();
        self.frames.credit(back + list);
        self.services.release();
    }

    /// Holds and counts what the last operation would copy, for its next
    /// run.
    #[cold]
    #[inline(never)]
    pub(super) fn give_copies(&mut self) -> Option<u64> {
        let copies = self.fs.look(|t| t.copies());
        let (lent, list) = self.take_copy(copies)?;
        let counted = self.fs.on(|t| t.grant());
        self.frames.credit(counted);
        self.fs.lend(lent);
        Some(list)
    }

    /// After a change to the cell's files for which [`store`](Self::store)
    /// counted `most` (0 for none) when they held `before`: only what they
    /// hold more, or less, stays counted.
    pub(super) fn settle(&mut self, most: u64, was: Held) {
        let is = self.held();
        if is.kept > was.kept {
            (self.frames).gave_up_files((is.kept - was.kept) / files::FILE_BLOCK);
        }
        let (before, after) = (was.all, is.all);
        if after == before && most == 0 {
            return; // most calls: nothing to count
        }
        if is.queues != was.queues {
            return self.recount(most, 0, was, is);
        }
        if after < before {
            self.frames.credit(most + (before - after));
        } else if after - before <= most {
            self.frames.credit(most - (after - before));
        } else {
            self.frames.credit(most);
            let _ = self.frames.charge(after - before); // more than asked
        }
    }
}

/// Kernel memory a pipe counts against the cell's memory, from `pipe2` to
/// the close of its last end (design D2 of `meter-unmetered-memory`): the
/// most it buffers.
pub const PIPE_BYTES: u64 = rhizo_fs::PIPE_CAP as u64;

/// Kernel memory the files `fs` hold for their cell: file blocks and names,
/// each socket it holds at its full size (`rhizo_net::SOCKET_BYTES`) and
/// each pipe at its capacity ([`PIPE_BYTES`]).
pub fn files_hold(fs: &rhizo_fs::Tables) -> u64 {
    fs.charged() + queues_hold(fs)
}

/// [`files_hold`] by the files' `sums`.
pub fn sums_hold(sums: rhizo_fs::Sums) -> u64 {
    sums.charged + queues_of(sums.sockets, sums.pipes)
}

/// The part of [`files_hold`] that is for queues, which take it only as they
/// fill.
#[inline(always)]
pub fn queues_hold(fs: &rhizo_fs::Tables) -> u64 {
    queues_of(fs.socket_count().into(), fs.pipe_count().into())
}

#[inline(always)]
pub(super) fn queues_of(sockets: u64, pipes: u64) -> u64 {
    sockets * rhizo_net::SOCKET_BYTES + pipes * PIPE_BYTES
}

/// A copy of a file block about to be made ([`Context::start_copy`]).
#[derive(Clone, Copy)]
pub(super) struct Copying {
    room: Room,
    /// [`copied`](rhizo_fs::Fs::copied) before it.
    copied: u64,
}

/// Where its frame comes from.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Room {
    /// Set aside as the block was shared.
    Pot,
    /// Counted now against the cell's memory.
    Counted,
    /// Nowhere: the write fails.
    None,
}

impl Copying {
    pub(super) fn has_room(self) -> bool {
        self.room != Room::None
    }
}

/// What a cell's files hold ([`files_hold`]).
#[derive(Clone, Copy)]
pub(super) struct Held {
    pub(super) all: u64,
    pub(super) queues: u64,
    /// Of `all`, what they gave back and others hold.
    pub(super) kept: u64,
}
