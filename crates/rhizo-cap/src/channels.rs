//! Channels (design D10 of `add-cell-hierarchy`): two endpoints, each with
//! a receive queue bounded to [`QUEUE_MESSAGES_MAX`] messages and
//! [`QUEUE_BYTES_MAX`] bytes. A message holds at most [`MESSAGE_MAX`] bytes
//! and [`MESSAGE_HANDLES_MAX`] handles; the kernel copies bytes in and out
//! and no memory is ever shared.
//!
//! The room for both queues ([`ROOM`]) is reserved from the creator's
//! memory budget when the channel is made, so a send into a full queue
//! fails with [`Error::Full`] (`EAGAIN`, or the sender blocks), never
//! because of anyone's budget. Queues take heap memory only as messages
//! wait: the reservation is accounting, and the admission of reserved
//! roots (design D4) keeps that memory for them. A queue whose room no
//! memory limit counts, its creator's without one or ended, asks the
//! kernel before it takes more ([`Channels::set_memory`]).
//!
//! Who may use an endpoint is the grant table's business ([`Grants`]):
//! here an endpoint is a number, `2 * channel + side`.
//!
//! [`Grants`]: crate::Grants

use crate::limits::{MESSAGE_HANDLES_MAX, MESSAGE_MAX, QUEUE_BYTES_MAX, QUEUE_MESSAGES_MAX};
use crate::tree::Usage;
use crate::{Actor, Error, HOST, Tree, alloc_point, put, reserve, take, under};
use alloc::collections::VecDeque;
use alloc::vec::Vec;

/// One queued message: its length and how many handles it carries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Meta {
    len: u32,
    handles: u32,
}

/// Most handles one queue holds.
const QUEUE_HANDLES_MAX: usize = (QUEUE_MESSAGES_MAX * MESSAGE_HANDLES_MAX) as usize;

/// The memory a channel reserves from its creator: both queues full, their
/// bytes with the records of their messages and handles.
pub const ROOM: u64 = 2
    * (QUEUE_BYTES_MAX as u64
        + QUEUE_MESSAGES_MAX as u64 * core::mem::size_of::<Meta>() as u64
        + QUEUE_HANDLES_MAX as u64 * 4);

/// The messages one endpoint receives, oldest first.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
struct Queue {
    bytes: VecDeque<u8>,
    messages: VecDeque<Meta>,
    handles: VecDeque<u32>,
}

impl Queue {
    /// Whether it takes a message of `len` bytes.
    fn fits(&self, len: usize) -> bool {
        self.messages.len() < QUEUE_MESSAGES_MAX as usize
            && self.bytes.len() + len <= QUEUE_BYTES_MAX as usize
    }

    /// Room for one more message of `bytes` bytes and `handles` handles.
    fn room(&mut self, bytes: usize, handles: usize) -> Result<(), Error> {
        grow(&mut self.bytes, bytes, QUEUE_BYTES_MAX as usize)?;
        grow(&mut self.messages, 1, QUEUE_MESSAGES_MAX as usize)?;
        // Most messages carry no handle: they skip that queue.
        if handles != 0 {
            grow(&mut self.handles, handles, QUEUE_HANDLES_MAX)?;
        }
        Ok(())
    }

    /// The bytes [`room`](Self::room) takes: the new buffers whole, as the
    /// old ones go only once they are copied.
    #[inline(always)]
    fn more(&self, bytes: usize, handles: usize) -> u64 {
        let more = grown(&self.bytes, bytes, QUEUE_BYTES_MAX as usize)
            + grown(&self.messages, 1, QUEUE_MESSAGES_MAX as usize) * size_of::<Meta>()
            + grown(&self.handles, handles, QUEUE_HANDLES_MAX) * 4;
        more as u64
    }
}

/// How many items `q` grows to for `n` more, by doubling but never past
/// `max`; 0 if it has room.
#[inline(always)]
fn grown<T>(q: &VecDeque<T>, n: usize, max: usize) -> usize {
    match q.len() + n <= q.capacity() {
        true => 0,
        false => (q.capacity() * 2).max(q.len() + n).min(max),
    }
}

/// Room in `q` for `n` more items ([`grown`]), or [`Error::NoMemory`] with
/// `q` unchanged.
fn grow<T>(q: &mut VecDeque<T>, n: usize, max: usize) -> Result<(), Error> {
    let want = grown(q, n, max);
    if want == 0 {
        return Ok(());
    }
    alloc_point()?;
    q.try_reserve_exact(want - q.len())
        .map_err(|_| Error::NoMemory)
}

/// How queues ask for the memory they grow by: `take` sets that many bytes
/// aside for the heap to take next, unless others need them, given how many
/// the queues of the same creator may hold in all, and `done` gives back
/// what it did not take.
#[derive(Debug, Clone, Copy)]
struct Memory {
    take: fn(u64, u64) -> bool,
    done: fn(),
}

/// Part of no channel's state.
impl PartialEq for Memory {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

impl Eq for Memory {}

/// Who counts the room of a channel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Counts {
    /// No memory limit: its queues ask before they grow.
    Asks,
    /// Its owner's memory limit, or nobody for the host's.
    Owner,
    /// Its owner's module budget: a module made it and ended.
    Budget,
    /// Nobody can since its creator ended: it takes no more messages.
    Shut,
}

/// A channel: the cell charged its [`ROOM`], its creator until that one ends
/// ([`HOST`] for the host), how it is counted, the queue of each endpoint,
/// and which endpoints are still open.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Channel {
    owner: u32,
    counts: Counts,
    queues: [Queue; 2],
    open: [bool; 2],
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Slot {
    Used(Channel),
    /// A free slot, and the next free one.
    Free(u32),
}

/// No channel.
const NIL: u32 = u32::MAX;

/// What a receive found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Recv {
    /// The oldest message: its full length (`MSG_TRUNC`: the buffer got
    /// what fits, the rest is dropped) and the number of handles written.
    Message { len: usize, handles: usize },
    /// Nothing queued (`EAGAIN`, or the receiver blocks).
    Empty,
    /// Nothing queued and the peer closed: end of file.
    End,
}

/// The kernel's channels.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Channels {
    slots: Vec<Slot>,
    free: u32,
    /// Channel numbers sorted by owner: derived from the slots, so a
    /// cell's channels cost their number, not the table's (change
    /// `index-grants-per-cell`).
    by_owner: Vec<(u32, u32)>,
    /// How many channels each cell made that ended since it last asked
    /// ([`take_ended`](Self::take_ended)), sorted by cell. It has room for
    /// the creator of every live channel, so that one ends without asking
    /// for memory.
    ended: Vec<(u32, u32)>,
    memory: Memory,
}

impl Default for Channels {
    fn default() -> Self {
        Self::new()
    }
}

impl Channels {
    pub const fn new() -> Self {
        Self {
            slots: Vec::new(),
            free: NIL,
            by_owner: Vec::new(),
            ended: Vec::new(),
            memory: Memory {
                take: |_, _| true,
                done: || (),
            },
        }
    }

    /// How queues that no memory limit counts ask before they grow: `take`
    /// says whether they may take that many bytes, those of all the
    /// channels of their creator holding at most the second number, and sets
    /// them aside, in one step against other CPUs, until `done`.
    pub fn set_memory(&mut self, take: fn(u64, u64) -> bool, done: fn()) {
        self.memory = Memory { take, done };
    }

    /// Channel `ch`'s room is counted in its creator's memory limit: its
    /// queues need not ask, whatever other domains took.
    pub fn counted(&mut self, ch: u32) {
        if let Some(c) = self.get_mut(ch) {
            c.counts = Counts::Owner;
        }
    }

    fn get(&self, ch: u32) -> Option<&Channel> {
        match self.slots.get(ch as usize) {
            Some(Slot::Used(c)) => Some(c),
            _ => None,
        }
    }

    fn get_mut(&mut self, ch: u32) -> Option<&mut Channel> {
        match self.slots.get_mut(ch as usize) {
            Some(Slot::Used(c)) => Some(c),
            _ => None,
        }
    }

    /// The creator of channel `ch` ([`HOST`] for the host), if it lives.
    pub fn owner(&self, ch: u32) -> Option<u32> {
        self.get(ch).map(|c| c.owner)
    }

    /// The two endpoints of channel `ch`.
    pub fn endpoints(ch: u32) -> [u32; 2] {
        [2 * ch, 2 * ch + 1]
    }

    /// Makes a channel for `by`, both endpoints open and empty, and
    /// returns its number. A cell must have [`ROOM`] free in its memory
    /// budget (it uses `usage(cell)` itself), which the kernel then charges
    /// to it until the channel ends ([`counted`](Self::counted) if within a
    /// limit); the host's channels are charged to nobody.
    pub fn create(&mut self, tree: &Tree, by: Actor, usage: Usage) -> Result<u32, Error> {
        let owner = match by {
            Actor::Host => HOST,
            Actor::Cell(c) => {
                tree.whole(c)?;
                let free = tree.free_budget(c, usage(c)).ok_or(Error::NotFound)?;
                if free.memory < ROOM {
                    return Err(Error::Budget);
                }
                c
            }
        };
        let channel = Channel {
            owner,
            counts: match owner {
                HOST => Counts::Owner,
                _ => Counts::Asks,
            },
            queues: Default::default(),
            open: [true; 2],
        };
        reserve(&mut self.by_owner, 1)?;
        reserve(&mut self.ended, self.by_owner.len() + 1)?;
        let ch = if self.free != NIL {
            let ch = self.free;
            let Slot::Free(next) = self.slots[ch as usize] else {
                unreachable!("the free list holds free slots");
            };
            self.free = next;
            self.slots[ch as usize] = Slot::Used(channel);
            ch
        } else {
            // Endpoint numbers stay within `u32`.
            if self.slots.len() >= (NIL >> 1) as usize {
                return Err(Error::NoMemory);
            }
            reserve(&mut self.slots, 1)?;
            self.slots.push(Slot::Used(channel));
            (self.slots.len() - 1) as u32
        };
        put(&mut self.by_owner, (owner, ch));
        Ok(ch)
    }

    /// Sends one message from endpoint `end` to its peer: `bytes` and the
    /// handles `handles` (numbers the kernel gives the handles in flight).
    /// Refused, changing nothing: over [`MESSAGE_MAX`] bytes
    /// ([`Error::TooBig`]) or [`MESSAGE_HANDLES_MAX`] handles
    /// ([`Error::TooManyRefs`]), to a closed peer or on a channel that is
    /// [`shut`](Self::shut) ([`Error::Pipe`]), into
    /// a peer's queue that cannot take it ([`Error::Full`]), or one that has
    /// to grow and may not ([`Error::NoMemory`]).
    pub fn send(&mut self, end: u32, bytes: &[u8], handles: &[u32]) -> Result<(), Error> {
        let c = self.get_mut(end >> 1).ok_or(Error::NotFound)?;
        let side = (end & 1) as usize;
        if !c.open[side] {
            return Err(Error::NotFound);
        }
        if bytes.len() > MESSAGE_MAX as usize {
            return Err(Error::TooBig);
        }
        if handles.len() > MESSAGE_HANDLES_MAX as usize {
            return Err(Error::TooManyRefs);
        }
        if !c.open[side ^ 1] || c.counts == Counts::Shut {
            return Err(Error::Pipe);
        }
        let mut q = &mut c.queues[side ^ 1];
        if !q.fits(bytes.len()) {
            return Err(Error::Full);
        }
        if q.more(bytes.len(), handles.len()) != 0 {
            q = self.make_room(end ^ 1, bytes.len(), handles.len())?;
        }
        // Nothing fails from here.
        q.bytes.extend(bytes);
        if !handles.is_empty() {
            q.handles.extend(handles);
        }
        q.messages.push_back(Meta {
            len: bytes.len() as u32,
            handles: handles.len() as u32,
        });
        Ok(())
    }

    /// Room in the queue of endpoint `end` for a message of `bytes` bytes and
    /// `handles` handles, asked for if no memory limit counts it; that queue.
    #[cold]
    #[inline(never)]
    fn make_room(&mut self, end: u32, bytes: usize, handles: usize) -> Result<&mut Queue, Error> {
        let memory = self.memory;
        let c = self.get(end >> 1).ok_or(Error::NotFound)?;
        let more = c.queues[(end & 1) as usize].more(bytes, handles);
        let (asks, owner) = (c.counts == Counts::Asks, c.owner);
        let holds = u64::from(self.owned(owner)) * ROOM;
        if asks && !(memory.take)(more, holds) {
            return Err(Error::NoMemory);
        }
        let c = self.get_mut(end >> 1).ok_or(Error::NotFound)?;
        let q = &mut c.queues[(end & 1) as usize];
        let room = q.room(bytes, handles);
        if asks {
            (memory.done)();
        }
        room.map(|()| q)
    }

    /// Receives the oldest message queued on endpoint `end`: as much of it
    /// as fits in `buf`, and its handles into `handles`.
    pub fn recv(
        &mut self,
        end: u32,
        buf: &mut [u8],
        handles: &mut [u32; MESSAGE_HANDLES_MAX as usize],
    ) -> Result<Recv, Error> {
        let mut at = 0;
        self.recv_with(end, buf.len(), handles, &mut |piece| {
            buf[at..at + piece.len()].copy_from_slice(piece);
            at += piece.len();
            true
        })
    }

    /// [`recv`](Self::recv), handing `take` at most `max` bytes of the
    /// message in pieces, in order, until it returns `false` (the caller's
    /// memory faulted). The message is taken whole either way.
    pub fn recv_with(
        &mut self,
        end: u32,
        max: usize,
        handles: &mut [u32; MESSAGE_HANDLES_MAX as usize],
        take: &mut dyn FnMut(&[u8]) -> bool,
    ) -> Result<Recv, Error> {
        let c = self.get_mut(end >> 1).ok_or(Error::NotFound)?;
        let side = (end & 1) as usize;
        if !c.open[side] {
            return Err(Error::NotFound);
        }
        let peer_open = c.open[side ^ 1] && c.counts != Counts::Shut;
        let q = &mut c.queues[side];
        let Some(m) = q.messages.pop_front() else {
            return Ok(if peer_open { Recv::Empty } else { Recv::End });
        };
        let (len, h) = (m.len as usize, m.handles as usize);
        let n = len.min(max);
        let (a, b) = q.bytes.as_slices();
        let k = n.min(a.len());
        if (k == 0 || take(&a[..k])) && n > k {
            take(&b[..n - k]);
        }
        q.bytes.drain(..len);
        if h > 0 {
            for (out, v) in handles.iter_mut().zip(q.handles.drain(..h)) {
                *out = v;
            }
        }
        Ok(Recv::Message { len, handles: h })
    }

    /// Whether endpoint `end` is open (`None`: no such channel).
    pub fn is_open(&self, end: u32) -> Option<bool> {
        Some(self.get(end >> 1)?.open[(end & 1) as usize])
    }

    /// Whether nothing more comes to endpoint `end` and what it sends is
    /// refused: its peer closed, or the channel is [`shut`](Self::shut).
    pub fn is_over(&self, end: u32) -> bool {
        self.get(end >> 1)
            .is_none_or(|c| !c.open[(end & 1 ^ 1) as usize] || c.counts == Counts::Shut)
    }

    /// Whether the queue of endpoint `end` has room for another message
    /// (of any size up to what is left of its bytes).
    pub fn has_room(&self, end: u32) -> bool {
        self.queued(end)
            .is_some_and(|(m, b)| m < QUEUE_MESSAGES_MAX as usize && b < QUEUE_BYTES_MAX as usize)
    }

    /// Whether the queue of endpoint `end` takes a message of `len` bytes.
    pub fn fits(&self, end: u32, len: usize) -> bool {
        self.get(end >> 1)
            .is_some_and(|c| c.queues[(end & 1) as usize].fits(len))
    }

    /// The first word, little endian, of the oldest message queued on
    /// endpoint `end`: 0 for what a shorter one lacks.
    pub fn first_word(&self, end: u32) -> Option<u32> {
        let q = &self.get(end >> 1)?.queues[(end & 1) as usize];
        let mut word = [0; 4];
        let len = q.messages.front()?.len as usize;
        for (w, b) in word.iter_mut().zip(q.bytes.iter().take(len)) {
            *w = *b;
        }
        Some(u32::from_le_bytes(word))
    }

    /// The length of the oldest message queued on endpoint `end`, if any.
    pub fn peek(&self, end: u32) -> Option<usize> {
        let q = &self.get(end >> 1)?.queues[(end & 1) as usize];
        q.messages.front().map(|m| m.len as usize)
    }

    /// The number of messages and bytes queued on endpoint `end`.
    pub fn queued(&self, end: u32) -> Option<(usize, usize)> {
        let q = &self.get(end >> 1)?.queues[(end & 1) as usize];
        Some((q.messages.len(), q.bytes.len()))
    }

    /// The messages queued on endpoint `end`, oldest first, without the
    /// handles they carry (a snapshot keeps bytes only, design D13).
    pub fn messages(&self, end: u32) -> Vec<Vec<u8>> {
        let Some(c) = self.get(end >> 1) else {
            return Vec::new();
        };
        let q = &c.queues[(end & 1) as usize];
        let mut at = 0;
        q.messages
            .iter()
            .map(|m| {
                let bytes = q.bytes.range(at..at + m.len as usize).copied().collect();
                at += m.len as usize;
                bytes
            })
            .collect()
    }

    /// How many channels cell `cell` made that still live: each holds
    /// [`ROOM`] of its memory.
    pub fn owned(&self, cell: u32) -> u32 {
        under(&self.by_owner, cell).len() as u32
    }

    /// Cell `old` came back as `new` (a resume, design D13): the channels
    /// it made are charged to it under its new identifier.
    pub fn rekey(&mut self, old: u32, new: u32) {
        if old == new {
            return;
        }
        self.give(old, new, &mut |_, _| {});
        let n = self.take_ended(old);
        self.add_ended(new, n);
    }

    /// Makes `new` the owner of each channel of `old`, another cell, and
    /// hands it to `told` with its number. Returns how many they were.
    fn give(&mut self, old: u32, new: u32, told: &mut dyn FnMut(&mut Channel, u32)) -> u32 {
        let mut n = 0;
        // Each entry out of the index and back under `new`: it has the
        // room.
        while let Some(&(_, ch)) = under(&self.by_owner, old).first() {
            take(&mut self.by_owner, (old, ch));
            put(&mut self.by_owner, (new, ch));
            if let Some(c) = self.get_mut(ch) {
                c.owner = new;
                told(c, ch);
            }
            n += 1;
        }
        n
    }

    /// Cell `old` ended, and its limit goes back to cell `to`, which counts
    /// its live channels from now on: within its module budget if `budget`
    /// ([`in_budget`](Self::in_budget)), or else among its own (change
    /// `channels-outlive-their-creator`). Returns how many they are. Nobody
    /// counts any more those that ended before.
    pub fn hand_on(&mut self, old: u32, to: u32, budget: bool) -> u32 {
        self.take_ended(old);
        self.give(old, to, &mut |c, _| {
            c.counts = match budget {
                true => Counts::Budget,
                false => Counts::Owner,
            }
        })
    }

    /// Cell `old` ended and nobody can count its channels: they take no more
    /// messages, and what waits can be read. Each is told to `told`.
    pub fn shut(&mut self, old: u32, told: &mut dyn FnMut(u32)) {
        self.take_ended(old);
        self.give(old, HOST, &mut |c, ch| {
            c.counts = Counts::Shut;
            told(ch);
        });
    }

    /// How many live channels count in the module budget of cell `cell`.
    pub fn in_budget(&self, cell: u32) -> u32 {
        let of = under(&self.by_owner, cell).iter();
        of.filter(|&&(_, ch)| self.get(ch).is_some_and(|c| c.counts == Counts::Budget))
            .count() as u32
    }

    /// `n` channels of cell `cell` ended. The host takes nothing back.
    fn add_ended(&mut self, cell: u32, n: u32) {
        if cell == HOST || n == 0 {
            return;
        }
        match self.ended.binary_search_by_key(&cell, |e| e.0) {
            Ok(at) => self.ended[at].1 += n,
            Err(_) => put(&mut self.ended, (cell, n)),
        }
    }

    /// How many channels cell `cell` made have ended since the last call.
    pub fn take_ended(&mut self, cell: u32) -> u32 {
        match self.ended.binary_search_by_key(&cell, |e| e.0) {
            Ok(at) => self.ended.remove(at).1,
            Err(_) => 0,
        }
    }

    /// Whether channels cell `cell` made have ended since it last asked.
    pub fn has_ended(&self, cell: u32) -> bool {
        !under(&self.ended, cell).is_empty()
    }

    /// Whether no cell has channels that ended to ask about.
    pub fn none_ended(&self) -> bool {
        self.ended.is_empty()
    }

    /// Closes endpoint `end` (its last holder let it go): the messages
    /// queued on it are dropped, each handle they carried told to `gone`;
    /// its peer reads what is queued for it, then end of file, and its
    /// sends fail with [`Error::Pipe`]. Once both endpoints are closed the
    /// channel ends, and its creator, whose [`ROOM`] comes back, is
    /// returned.
    pub fn close(&mut self, end: u32, gone: &mut dyn FnMut(u32)) -> Option<u32> {
        let c = self.get_mut(end >> 1)?;
        let side = (end & 1) as usize;
        if !c.open[side] {
            return None;
        }
        c.open[side] = false;
        let q = core::mem::take(&mut c.queues[side]);
        q.handles.into_iter().for_each(&mut *gone);
        if c.open[side ^ 1] {
            return None;
        }
        let (owner, budget) = (c.owner, c.counts == Counts::Budget);
        self.slots[(end >> 1) as usize] = Slot::Free(self.free);
        self.free = end >> 1;
        take(&mut self.by_owner, (owner, end >> 1));
        // Its module budget is looked at when it is needed.
        self.add_ended(owner, u32::from(!budget));
        Some(owner)
    }
}
