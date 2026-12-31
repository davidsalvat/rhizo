//! What each cell uses, read in parts (change `show-cell-usage`, design D1
//! to D3).

use super::*;
use rhizo_control::part::Part;
use rhizo_control::{Body, CpuTime, Error, OpenUse, UsageInfo};
use rhizo_sched::{Count, Counts};

/// How long one part, or one look at the counts to free, may take.
pub const PART_NS: u64 = 5_000_000;
/// Memory looked for before an entry is added to the counts: more than the
/// nodes one may add take.
const COUNT_ROOM: usize = 16 << 10;

/// The CPU time counted of a cell under the numbers it had before, of the
/// counts that started at `start`: of no use once others go on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Kept {
    count: Count,
    start: u64,
}

impl Kept {
    /// What was counted before, `was`, and this.
    #[must_use]
    pub fn after(mut self, was: Option<Kept>) -> Self {
        if let Some(was) = was.filter(|w| w.start == self.start) {
            self.count.ns += was.count.ns;
            self.count.since = was.count.since;
        }
        self
    }
}

/// A cell to read into a part.
#[derive(Debug, Clone, Copy)]
pub struct Asked {
    /// The kernel's number of it.
    pub cell: u32,
    pub memory_limit: u64,
    /// The bytes of its snapshot, if it is suspended.
    pub suspended: Option<u64>,
    /// Its CPU time under the numbers it had before.
    pub before: Option<Kept>,
}

/// A part of the table being read.
pub struct Usages {
    part: Part<UsageInfo>,
    from: u64,
    /// When the counts that go on started.
    start: Option<u64>,
    /// The model sessions of live cells, in the order of these.
    sessions: Vec<accel::Contexts>,
}

impl Usages {
    /// The rows of the cells the host numbers from `first` on.
    pub fn new(host: &mut Host, first: u32) -> Result<Self, Error> {
        let from = now_ns();
        Ok(Self {
            part: Part::new(Some(first)),
            from,
            start: host.locked(|s| s.sched.counting(from)),
            sessions: accel::contexts().ok_or(Error::NoMemory)?,
        })
    }

    /// Reads host cell `id`, above those before, if it is `asked` about.
    /// `false`: it is left for the next part, as this one is full or its
    /// time is over. A part has one row at least, or got further.
    pub fn read(&mut self, host: &mut Host, id: u32, asked: Option<Asked>) -> Result<bool, Error> {
        if !self.part.rows.is_empty() && now_ns() - self.from >= PART_NS {
            self.part.stop();
            return Ok(false);
        }
        // `None`: it ended meanwhile on another CPU.
        let row = asked.and_then(|a| self.row(host, id, &a));
        let heap = row.map(|_| 0);
        self.part.offer(id, heap, || row.expect("shown"))
    }

    /// This part with its time over (in-kernel tests).
    #[cfg(feature = "ktest")]
    pub fn late(mut self) -> Self {
        self.from -= PART_NS;
        self
    }

    fn row(&self, host: &mut Host, id: u32, asked: &Asked) -> Option<UsageInfo> {
        let before = asked.before.filter(|b| self.start == Some(b.start));
        let (count, memory, open) = match asked.suspended {
            Some(bytes) => (before.map(|b| b.count), bytes, None),
            None => {
                let (count, memory, mut open) = host.look_at(asked.cell)?;
                let mine = |c: &accel::Contexts| c.cell.cmp(&asked.cell);
                if let Ok(i) = self.sessions.binary_search_by(mine) {
                    open.sessions = self.sessions[i].sessions;
                    open.tokens = self.sessions[i].tokens;
                }
                let count = count.map(|c| match before {
                    Some(b) => Count {
                        ns: b.count.ns + c.ns,
                        since: b.count.since,
                    },
                    None => c,
                });
                (count, memory, Some(open))
            }
        };
        Some(UsageInfo {
            cell: id,
            cpu: count.map(|c| CpuTime {
                ns: c.ns,
                counted_ns: now_ns().saturating_sub(c.since),
            }),
            memory,
            memory_limit: asked.memory_limit,
            open,
        })
    }

    /// The reply; `end` is above every number there is.
    pub fn body(self, end: u32, left_out: u32) -> Body {
        self.part.body(end, left_out)
    }
}

impl Host {
    /// A question about live cell `id`, read where it is: its CPU time
    /// counted ([`Scheduler::count`]), the bytes of its memory quota, what
    /// it has open but for its sessions. Its entry in the counts is made
    /// while no CPU can end the cell, which takes it out.
    fn look_at(&mut self, id: u32) -> Option<(Option<Count>, u64, OpenUse)> {
        let room = count_room();
        let count = |s: &mut Shared| s.sched.count(id, now_ns(), room);
        let found = self.working(|s| {
            let read = s.sched.find_mut(id).map(|l| read(l))?;
            Some((count(s), read))
        });
        let (count, (memory, open)) = match found {
            Some(found) => found,
            None => {
                let (mut live, wake) = self.take_cell(id)?;
                let read = read(&mut live);
                let count = self.locked(count);
                self.requeue(live, wake);
                (count, read)
            }
        };
        Some((count, memory, open))
    }

    /// A question about the CPU time of cell `id` (in-kernel tests).
    #[cfg(feature = "ktest")]
    pub fn count_cpu(&mut self, id: u32) -> Option<Count> {
        self.look_at(id)?.0
    }

    /// Whether cell `id` is counted; no more from now on (in-kernel tests).
    #[cfg(feature = "ktest")]
    pub fn uncount(&mut self, id: u32) -> bool {
        self.locked(|s| s.sched.uncount(id).is_some())
    }

    /// Stops the counts, as ten minutes without a question do (in-kernel
    /// tests).
    #[cfg(feature = "ktest")]
    pub fn stop_counts(&mut self) {
        self.locked(|s| s.sched.counting(u64::MAX));
    }

    /// Goes on counting a cell that is now live cell `id`, whose time under
    /// the numbers it had before is `before`. `false`: that is of no use, as
    /// those counts stopped or memory has no room for its entry.
    pub fn count_on(&mut self, id: u32, before: &Kept) -> bool {
        let (now, room) = (now_ns(), count_room());
        // No question: the counts stop as if the cell had not been resumed.
        self.locked(|s| room && s.sched.count_on(id, now, before.start))
    }

    /// Keeps the CPU time counted of cell `id`, which is suspended, for
    /// [`left_counts`](Self::left_counts); short of memory it is lost.
    pub(super) fn keep_count(&mut self, id: u32, count: Count) {
        let start = self.locked(|s| s.sched.counts_start());
        if let Some(start) = start
            && self.left_counts.try_reserve(1).is_ok()
        {
            self.left_counts.push((id, Kept { count, start }));
        }
    }

    /// Takes the CPU time counted of the cells suspended since the last
    /// call.
    pub fn left_counts(&mut self) -> Vec<(u32, Kept)> {
        core::mem::take(&mut self.left_counts)
    }

    /// Frees counts that stopped, `most` ns at most: those in `old`, or the
    /// scheduler's once there are none, outside its lock.
    pub fn free_counts(&mut self, old: &mut Option<Counts>, most: u64) {
        if old.is_none() {
            *old = self.locked(|s| s.sched.stopped_counts());
        }
        let Some(counts) = old else { return };
        let from = now_ns();
        while counts.next().is_some() {
            if now_ns() - from >= most {
                return;
            }
        }
        *old = None;
    }
}

/// Whether memory has room for one more entry in the counts, whose map
/// cannot fail to grow.
fn count_room() -> bool {
    let mut room: Vec<u8> = Vec::new();
    room.try_reserve_exact(COUNT_ROOM).is_ok()
}

/// The bytes `live` counts against its memory quota, and what it has open.
/// Takes no lock: the caller may hold the host's.
fn read(live: &mut Live) -> (u64, OpenUse) {
    let limits = live.fs.alone().map(|fs| fs.limits());
    let open = live
        .fs
        .look(|t| open_use(t, limits.unwrap_or_else(|| t.limits())));
    (live.frames.counted() * FRAME_SIZE, open)
}

fn open_use(fs: &Tables, (descriptors, sockets): (usize, usize)) -> OpenUse {
    let small = |n: usize| u32::try_from(n).unwrap_or(u32::MAX);
    OpenUse {
        files: fs.holds_apart(),
        descriptors: small(fs.descriptor_count()),
        descriptor_limit: small(descriptors),
        sockets: fs.socket_count(),
        socket_limit: small(sockets),
        sessions: 0,
        tokens: Some(0),
    }
}
