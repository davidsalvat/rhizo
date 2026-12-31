//! Channel endpoints as sockets (design D9 and D10 of `add-cell-hierarchy`).
//!
//! The kernel's [`Channels`] live here, with the sockets: an endpoint a
//! cell holds is a connected `AF_UNIX` `SOCK_SEQPACKET` socket, one per
//! grant, which file descriptions share as they share any socket. So an
//! endpoint is polled, waited on and woken, released and copied through
//! the paths every socket takes: a message wakes only the wait queues of
//! the sockets holding its endpoint (design D1 of `add-socket-wait-queues`).
//!
//! The sockets on one endpoint form a list (through [`State::Endpoint`]);
//! the endpoint closes with the last of them, and the handles still queued
//! on it are released. A handle in flight is a socket too: a message
//! carries the sockets the kernel made for the grants it moves, each with
//! the reference the receiver's descriptor takes over. Grants themselves
//! are the kernel's business ([`rhizo_cap::Grants`]): a socket names its
//! grant, the grants whose last socket closed are handed back
//! ([`Net::take_dropped`]), and a grant revoked or gone makes its sockets
//! read as closed ([`Net::grant_gone`]).
//!
//! Cell handles (task 2.5) add three things here. Each cell's inbox is a
//! listening sequenced-packet socket where channels opened to it wait
//! ([`Net::inbox`], [`Net::deliver`]). An endpoint the kernel holds for a
//! cell, no socket on it, carries the cell's output to an observer
//! ([`Net::tell`]) or takes a sender's messages as its standard input
//! ([`Net::take_input`]), never making the cell wait. And a channel a cell
//! made gives its reserved room back when it ends ([`Net::take_refunds`]).

use super::*;
use rhizo_cap::limits::{
    INBOX_MAX, MESSAGE_HANDLES_MAX, MESSAGE_MAX, QUEUE_BYTES_MAX, QUEUE_MESSAGES_MAX,
};
use rhizo_cap::{Error as CapError, Recv};

/// What the kernel has to do after a call ([`Net::take_after`]): something
/// whatever cell called ...
pub(crate) const NOW: u8 = 1;
/// ... and room of channels that ended to give back, each to its creator.
pub(crate) const ROOM: u8 = 2;

/// No socket.
pub(crate) const NO_SOCKET: Handle = Handle::MAX;

/// A request a cell sent on its kernel endpoint ([`Net::take_request`]):
/// the cell, its endpoint's rights, the message, and the endpoint sockets
/// it carried, each with a reference the taker releases.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Request {
    pub cell: u32,
    pub rights: u8,
    pub bytes: Vec<u8>,
    pub handles: Vec<Handle>,
}

/// The standard input of a cell, which takes whole messages
/// ([`Net::take_input`]).
pub trait Input {
    /// Whether it has room for `len` bytes, and the memory for them; `true`
    /// if it takes no input.
    fn has_room(&mut self, len: usize) -> bool;
    /// Takes `bytes`, which it has room for; `false` if it takes no input
    /// (none from the host, or closed).
    fn push(&mut self, bytes: &[u8]) -> bool;
}

impl Net {
    /// The kernel's channels.
    pub fn channels(&self) -> &Channels {
        &self.channels
    }

    /// The kernel's channels, to make one (`Channels::create`).
    pub fn channels_mut(&mut self) -> &mut Channels {
        &mut self.channels
    }

    /// A new socket, with one reference, holding endpoint `end` for grant
    /// `grant` with its `rights`. `Invalid` if the endpoint is closed.
    pub fn endpoint(&mut self, end: u32, grant: u32, rights: Rights) -> Result<Handle> {
        if self.channels.is_open(end) != Some(true) {
            return Err(Error::Invalid);
        }
        let i = end as usize;
        if self.ends.len() <= i {
            self.ends.resize(i + 1, NO_SOCKET);
        }
        self.by_grant.try_reserve(1).map_err(|_| Error::TooMany)?;
        let mut s = Socket::new(
            Family::Unix,
            Type::SeqPacket,
            Options::default(),
            self.caller_net(),
        );
        s.state = State::Endpoint {
            end,
            grant,
            rights,
            next: self.ends[i],
        };
        let h = self.insert(s)?;
        self.ends[i] = h;
        rhizo_cap::put(&mut self.by_grant, (grant, h));
        #[cfg(test)]
        self.check().expect("the sockets by grant");
        Ok(h)
    }

    /// The endpoint `h` holds, its grant and the grant's rights; `None`
    /// for any other socket (an endpoint that reads as closed included).
    pub fn endpoint_of(&self, h: Handle) -> Option<(u32, u32, Rights)> {
        match self.get(h).ok()?.state {
            State::Endpoint {
                end, grant, rights, ..
            } => Some((end, grant, rights)),
            _ => None,
        }
    }

    /// The sockets holding endpoint `end`, the newest first.
    fn holders(&self, end: u32) -> impl Iterator<Item = Handle> + '_ {
        let mut at = self.ends.get(end as usize).copied().unwrap_or(NO_SOCKET);
        core::iter::from_fn(move || {
            let h = at;
            match self.get(h).map(|s| &s.state) {
                Ok(&State::Endpoint { next, .. }) => {
                    at = next;
                    Some(h)
                }
                _ => None,
            }
        })
    }

    /// The grants of the sockets holding endpoint `end`, the newest first.
    pub fn end_grants(&self, end: u32) -> impl Iterator<Item = u32> + '_ {
        self.holders(end)
            .filter_map(|h| self.endpoint_of(h).map(|(_, g, _)| g))
    }

    /// Wakes the waiters of every socket holding endpoint `end`.
    fn touch_end(&mut self, end: u32) {
        let mut at = self.ends.get(end as usize).copied().unwrap_or(NO_SOCKET);
        while let Ok(&State::Endpoint { next, .. }) = self.get(at).map(|s| &s.state) {
            self.touch(at);
            at = next;
        }
    }

    /// The live endpoint of `h` and its rights: `Ok(None)` if it reads as
    /// closed (revoked, or copied with its cell), `NotConn` if `h` is a
    /// sequenced-packet socket not connected to any.
    fn end_of(&self, h: Handle) -> Result<Option<(u32, Rights)>> {
        match self.get(h)?.state {
            State::Endpoint { end, rights, .. } => Ok(Some((end, rights))),
            State::Reset { .. } => Ok(None),
            _ => Err(Error::NotConn),
        }
    }

    /// Sends one message on endpoint socket `h`: `data` and the endpoint
    /// sockets `handles` (each reference passes to the message), waking the
    /// peer's waiters. Refused, changing nothing: without the send right
    /// (or the carry right, with handles) `Access`; a full peer queue
    /// `Again`; a closed peer `Pipe`; `MsgSize` past 64 KiB; `TooManyRefs`
    /// past 16 handles.
    pub fn send_message(&mut self, h: Handle, data: &[u8], handles: &[Handle]) -> Result<()> {
        self.look(h);
        let Some((end, rights)) = self.end_of(h)? else {
            return Err(Error::Pipe);
        };
        if !rights.contains(Rights::SEND)
            || (!handles.is_empty() && !rights.contains(Rights::CARRY))
        {
            return Err(Error::Access);
        }
        let sent = self.channels.send(end, data, handles);
        // A request on a kernel endpoint, or a turn on an accelerator
        // session: the kernel answers it after the call, and its queue's
        // room wakes the sender as any peer's does.
        if !self.held.is_empty()
            && sent.is_ok()
            && let Some(x) = self
                .held
                .iter()
                .find(|x| x.end == end ^ 1 && (x.kernel != 0 || x.session))
        {
            if x.session {
                if !self.turns.contains(&x.end) {
                    self.turns.push(x.end);
                }
            } else if !self.asked.contains(&x.cell) {
                let cell = x.cell;
                self.asked.push(cell);
            }
            self.after |= NOW;
            return Ok(());
        }
        // Input for a cell, to an endpoint the kernel holds: never waits
        // for it (what does not fit is dropped), and the cell is woken to
        // take it.
        if !self.held.is_empty()
            && let Some(x) = self.held.iter().find(|x| x.end == end ^ 1 && x.input)
            && matches!(sent, Ok(()) | Err(CapError::Full))
        {
            let cell = x.cell;
            if sent.is_ok() && !self.inputs.contains(&cell) {
                self.inputs.push(cell);
            }
            self.changes += 1;
            self.woken.push(cell);
            return Ok(());
        }
        sent.map_err(|e| match e {
            CapError::Full => Error::Again,
            CapError::Pipe => Error::Pipe,
            CapError::TooBig => Error::MsgSize,
            CapError::TooManyRefs => Error::TooManyRefs,
            CapError::NoMemory => Error::NoMemory,
            _ => Error::Invalid,
        })?;
        self.touch_end(end ^ 1);
        Ok(())
    }

    /// Receives the oldest message queued on endpoint socket `h`: at most
    /// `max` bytes handed to `take` in pieces (the rest of the message is
    /// dropped), its handles (sockets, each with a reference for the
    /// receiver) into `handles`, waking the peer's waiters for room if the
    /// queue had none for a largest message.
    /// `Again` when nothing is queued; [`Recv::End`] once the peer closed
    /// and its messages were read, or when `h` reads as closed; `Access`
    /// without the receive right.
    pub fn recv_message(
        &mut self,
        h: Handle,
        max: usize,
        handles: &mut [u32; MESSAGE_HANDLES_MAX as usize],
        take: &mut dyn FnMut(&[u8]) -> bool,
    ) -> Result<Recv> {
        self.look(h);
        let Some((end, rights)) = self.end_of(h)? else {
            return Ok(Recv::End);
        };
        if !rights.contains(Rights::RECEIVE) {
            return Err(Error::Access);
        }
        // A sender waits only on a queue without room for a largest
        // message: only then may this receive have made room it waits for.
        let tight = self.channels.queued(end).is_some_and(|(m, b)| {
            m >= QUEUE_MESSAGES_MAX as usize || b + MESSAGE_MAX as usize > QUEUE_BYTES_MAX as usize
        });
        match self.channels.recv_with(end, max, handles, take) {
            Ok(Recv::Empty) => Err(Error::Again),
            Ok(r @ Recv::Message { .. }) => {
                if tight {
                    self.touch_end(end ^ 1);
                }
                let held = self.held.iter().find(|x| x.end == end ^ 1);
                let (kernel, session) = held.map_or((false, false), |x| (x.kernel != 0, x.session));
                // A reply of the kernel comes from no other cell.
                if !kernel {
                    self.received();
                }
                // A turn may have waited for this room.
                if session
                    && self.channels.peek(end ^ 1).is_some()
                    && !self.turns.contains(&(end ^ 1))
                {
                    self.turns.push(end ^ 1);
                    self.after |= NOW;
                }
                Ok(r)
            }
            Ok(Recv::End) => Ok(Recv::End),
            Err(_) => Err(Error::Invalid),
        }
    }

    /// The `poll` events of endpoint `end`: `IN` with a message queued or
    /// a closed peer, `OUT` while the peer's queue has room or once the
    /// peer closed (a send fails at once), `HUP` once it closed. A channel
    /// nobody counts any more is as one whose peer closed.
    pub(crate) fn end_events(&self, end: u32) -> u32 {
        let queued = self.channels.queued(end).map_or(0, |(m, _)| m);
        if self.channels.is_over(end) {
            return IN | OUT | HUP | RDHUP;
        }
        (if queued > 0 { IN } else { 0 })
            | if self.channels.has_room(end ^ 1) {
                OUT
            } else {
                0
            }
    }

    /// Grant `grant` was revoked, or left the table with its holder or
    /// object: its sockets read as closed from now on (reads 0, writes
    /// `EPIPE`), and its endpoint closes if no other socket holds it. The
    /// endpoints the kernel held through it, a cell handle, close: its
    /// observe streams end. Its sockets are found by index, in the order of
    /// their handles (change `grant-gone-index`); it allocates nothing.
    pub fn grant_gone(&mut self, grant: u32) {
        let mut i = 0;
        while let Some(x) = self.held.get(i) {
            if x.grant == grant {
                self.unhold(i);
            } else {
                i += 1;
            }
        }
        // One at a time: closing an endpoint may release sockets in flight,
        // which leave the index as they close.
        while let Some(&(_, h)) = rhizo_cap::under(&self.by_grant, grant).first() {
            rhizo_cap::take(&mut self.by_grant, (grant, h));
            let Ok(&State::Endpoint { end, next, .. }) = self.get(h).map(|s| &s.state) else {
                continue;
            };
            if let Ok(s) = self.get_mut(h) {
                s.state = State::Reset { pending: false };
                s.eof = true;
            }
            self.touch(h);
            self.leave_end(h, end, next);
        }
        #[cfg(test)]
        self.check().expect("the sockets by grant");
    }

    /// Checks that the endpoint sockets by grant are those a scan of every
    /// socket finds (change `grant-gone-index`).
    pub fn check(&self) -> core::result::Result<(), &'static str> {
        let mut scanned: Vec<(u32, Handle)> = (0..self.sockets.len() as Handle)
            .filter_map(|h| match self.get(h).ok()?.state {
                State::Endpoint { grant, .. } => Some((grant, h)),
                _ => None,
            })
            .collect();
        scanned.sort_unstable();
        if scanned != self.by_grant {
            return Err("an endpoint socket off the index by grant");
        }
        Ok(())
    }

    /// Whether grants wait to be dropped ([`take_dropped`](Self::take_dropped)).
    pub fn has_dropped(&self) -> bool {
        !self.dropped.is_empty()
    }

    /// The grants whose last socket closed since the last call: their
    /// holders let them go, and the kernel drops them from its table.
    pub fn take_dropped(&mut self) -> Vec<u32> {
        core::mem::take(&mut self.dropped)
    }

    /// Takes socket `h`, followed by `next`, off the list of endpoint
    /// `end`. With its last socket the endpoint closes: its peer's waiters
    /// are woken, and the handles queued on it are released (one level at
    /// a time, so nested messages never recurse deeper).
    pub(crate) fn leave_end(&mut self, h: Handle, end: u32, next: Handle) {
        let i = end as usize;
        if self.ends[i] == h {
            self.ends[i] = next;
        } else {
            let mut at = self.ends[i];
            while let Ok(Socket {
                state: State::Endpoint { next: n, .. },
                ..
            }) = self.get_mut(at)
            {
                if *n == h {
                    *n = next;
                    break;
                }
                at = *n;
            }
        }
        if self.ends[i] != NO_SOCKET {
            return;
        }
        self.close_end(end);
    }

    /// Closes endpoint `end`, which no socket holds any more: its peer's
    /// waiters are woken, the handles queued on it are released (one level
    /// at a time, so nested messages never recurse deeper), and a channel
    /// that ends gives its creator's room back ([`take_refunds`]).
    ///
    /// [`take_refunds`]: Self::take_refunds
    fn close_end(&mut self, end: u32) {
        let orphans = &mut self.orphans;
        if self.channels.close(end, &mut |x| orphans.push(x)).is_some() {
            self.after |= ROOM;
        }
        self.touch_end(end ^ 1);
        self.drain_orphans();
        // The kernel's endpoint on the other side goes with its observer,
        // and with its input sender once what it sent was taken.
        if !self.held.is_empty()
            && let Some(i) = self.held.iter().position(|x| x.end == end ^ 1)
            && (!self.held[i].input || self.channels.peek(end ^ 1).is_none())
        {
            self.unhold(i);
        }
    }

    /// Cell handle `grant` was dropped (unlinked, or gone with its
    /// holder): what was opened through it stays open until its
    /// descriptors close, as a sender's close takes back nothing it sent
    /// (design D9), but no longer goes with the grant, whose number may
    /// name another one from now on.
    pub fn forget_grant(&mut self, grant: u32) {
        for x in self.held.iter_mut().filter(|x| x.grant == grant) {
            x.grant = u32::MAX;
        }
    }

    /// Releases the sockets of handles left in closed queues, unless a
    /// release up the stack is draining them already.
    #[inline]
    pub(crate) fn drain_orphans(&mut self) {
        if !self.orphans.is_empty() && !self.draining {
            self.draining = true;
            while let Some(x) = self.orphans.pop() {
                self.release(x);
            }
            self.draining = false;
        }
    }

    /// Ends channel `ch` where no socket holds its endpoints yet (making
    /// one failed half way): its room comes back to its creator
    /// ([`take_refunds`](Self::take_refunds)), as when any channel ends.
    pub fn drop_channel(&mut self, ch: u32) {
        for end in Channels::endpoints(ch) {
            let held = self.ends.get(end as usize).is_some_and(|&h| h != NO_SOCKET);
            if self.channels.is_open(end) == Some(true) && !held {
                self.close_end(end);
            }
        }
    }

    /// The inbox of cell `cell` (design D10): a listening sequenced-packet
    /// socket in its network, made at its first use and held by the kernel
    /// (one reference) until the cell ends ([`cell_ended`]); channels
    /// opened to the cell wait there to be accepted.
    ///
    /// [`cell_ended`]: Self::cell_ended
    pub fn inbox(&mut self, cell: u32) -> Result<Handle> {
        if let Some(&(_, h)) = self.inboxes.iter().find(|i| i.0 == cell) {
            return Ok(h);
        }
        self.inboxes.try_reserve(1).map_err(|_| Error::TooMany)?;
        let mut s = Socket::new(Family::Unix, Type::SeqPacket, Options::default(), cell);
        s.state = State::Listening {
            backlog: INBOX_MAX as usize,
            queue: VecDeque::new(),
        };
        let h = self.insert(s)?;
        self.inboxes.push((cell, h));
        Ok(h)
    }

    /// Queues endpoint socket `h` (its reference passes to the queue) on
    /// the inbox of cell `cell`, waking its waiters. `ConnRefused`,
    /// changing nothing, past [`INBOX_MAX`] channels waiting.
    pub fn deliver(&mut self, cell: u32, h: Handle) -> Result<()> {
        let inbox = self.inbox(cell)?;
        let State::Listening { backlog, queue } = &mut self.get_mut(inbox)?.state else {
            return Err(Error::Invalid);
        };
        if queue.len() >= *backlog {
            return Err(Error::ConnRefused);
        }
        queue.try_reserve(1).map_err(|_| Error::TooMany)?;
        queue.push_back(h);
        self.touch(inbox);
        Ok(())
    }

    /// The kernel holds endpoint `end` for cell `cell`, through the cell
    /// handle `grant`: it sends the cell's output there when `observe`
    /// ([`tell`](Self::tell)) and takes what arrives there as the cell's
    /// standard input when `input` ([`take_input`](Self::take_input)).
    /// What the peer sends to it never waits for the cell, nor what it
    /// sends for an observer: what does not fit is dropped, so nothing
    /// flows back to the cell (design D8).
    pub fn hold(
        &mut self,
        end: u32,
        cell: u32,
        grant: u32,
        observe: bool,
        input: bool,
    ) -> Result<()> {
        if self.channels.is_open(end) != Some(true) {
            return Err(Error::Invalid);
        }
        self.held.try_reserve(1).map_err(|_| Error::TooMany)?;
        self.held.push(Held {
            end,
            cell,
            grant,
            observe,
            input,
            kernel: 0,
            session: false,
            serial: 0,
        });
        Ok(())
    }

    /// The kernel serves endpoint `end` as cell `cell`'s kernel endpoint
    /// with `rights` (`rhizo_control::cell::kernel`, design D10 of
    /// `add-cell-hierarchy`): what the peer sends there are requests
    /// ([`take_request`](Self::take_request)), answered there
    /// ([`answer`](Self::answer)). `Invalid` if the endpoint is closed or
    /// `rights` is none.
    pub fn serve(&mut self, end: u32, cell: u32, rights: u8) -> Result<()> {
        if self.channels.is_open(end) != Some(true) || rights == 0 {
            return Err(Error::Invalid);
        }
        self.held.try_reserve(1).map_err(|_| Error::TooMany)?;
        self.asked.try_reserve(1).map_err(|_| Error::TooMany)?;
        self.held.push(Held {
            end,
            cell,
            grant: u32::MAX,
            observe: false,
            input: false,
            kernel: rights,
            session: false,
            serial: 0,
        });
        Ok(())
    }

    /// Whether the kernel serves endpoint `end` as a kernel endpoint.
    pub fn serves(&self, end: u32) -> bool {
        !self.held.is_empty() && self.held.iter().any(|x| x.end == end && x.kernel != 0)
    }

    /// The rights of the kernel endpoint the kernel serves for cell
    /// `cell`, 0 for none.
    pub fn kernel_rights(&self, cell: u32) -> u8 {
        self.held
            .iter()
            .find(|x| x.cell == cell && x.kernel != 0)
            .map_or(0, |x| x.kernel)
    }

    /// Whether requests wait on some cell's kernel endpoint, or turns on
    /// an accelerator session.
    pub fn has_requests(&self) -> bool {
        !self.asked.is_empty() || !self.turns.is_empty()
    }

    /// Whether turns wait on some accelerator session.
    pub fn has_turns(&self) -> bool {
        !self.turns.is_empty()
    }

    /// The kernel holds endpoint `end` as the kernel's end of an
    /// accelerator session cell `cell` opened through its accelerator
    /// handle `grant` (change `add-accelerators`, design D4): what the peer
    /// sends there are turns ([`take_turn`](Self::take_turn)), answered
    /// there ([`answer_turn`](Self::answer_turn)). The session ends with
    /// the peer, the cell or the handle. `Invalid` if the endpoint is
    /// closed.
    pub fn hold_session(&mut self, end: u32, cell: u32, grant: u32) -> Result<SessionEnd> {
        if self.channels.is_open(end) != Some(true) {
            return Err(Error::Invalid);
        }
        self.held.try_reserve(1).map_err(|_| Error::TooMany)?;
        self.turns.try_reserve(1).map_err(|_| Error::TooMany)?;
        self.serials += 1;
        self.held.push(Held {
            end,
            cell,
            grant,
            observe: false,
            input: false,
            kernel: 0,
            session: true,
            serial: self.serials,
        });
        Ok(SessionEnd {
            number: end,
            serial: self.serials,
        })
    }

    /// The kernel holds endpoint `end` as the kernel's end of a session of
    /// cell `cell` under accelerator handle `grant` that a loaded snapshot
    /// recorded (change `add-accelerators`, design D10): open already, so
    /// its first turn is no opening, and the turns queued at `end` (those
    /// its snapshot kept) waiting for the kernel. `Invalid` if `end` is
    /// closed.
    pub fn restore_session(&mut self, end: u32, cell: u32, grant: u32) -> Result<SessionEnd> {
        let held = self.hold_session(end, cell, grant)?;
        if self.channels.peek(end).is_some() {
            // Room reserved by `hold_session`.
            self.turns.push(end);
            self.after |= NOW;
        }
        Ok(held)
    }

    /// The kernel holds endpoint `to` as the kernel's end of a session of
    /// cell `cell` forked from the session it holds at `from` (change
    /// `add-accelerators`, design D6): under the same handle, the turns
    /// already queued at `to` waiting for the kernel. `Invalid` if `from`
    /// is no session or `to` is closed.
    pub fn fork_session(&mut self, from: SessionEnd, to: u32, cell: u32) -> Result<SessionEnd> {
        let Some(&x) = self.held.iter().find(|x| x.is(from)) else {
            return Err(Error::Invalid);
        };
        let held = self.hold_session(to, cell, x.grant)?;
        if self.channels.peek(to).is_some() {
            // Room reserved by `hold_session`.
            self.turns.push(to);
            self.after |= NOW;
        }
        Ok(held)
    }

    /// The kernel's ends of the open sessions on accelerator handle
    /// `grant`.
    pub fn sessions_of(&self, grant: u32) -> impl Iterator<Item = SessionEnd> + '_ {
        self.held
            .iter()
            .filter(move |x| x.session && x.grant == grant)
            .map(Held::session_end)
    }

    /// The session the kernel holds at endpoint `number` now.
    pub fn session_at(&self, number: u32) -> Option<SessionEnd> {
        self.held
            .iter()
            .find(|x| x.session && x.end == number)
            .map(Held::session_end)
    }

    /// The cell and the accelerator handle of the session the kernel holds
    /// at `end`; `None` once it ended (its grant is none once the handle
    /// was dropped, [`forget_grant`](Self::forget_grant)).
    pub fn session(&self, end: SessionEnd) -> Option<(u32, u32)> {
        self.session_near(end, &mut 0)
    }

    /// [`session`](Self::session), looked for first at `near`, where it was
    /// found last: a session moves only when another one ends, so asking for
    /// each of many costs one walk, not one each.
    pub fn session_near(&self, end: SessionEnd, near: &mut usize) -> Option<(u32, u32)> {
        if !self.held.get(*near).is_some_and(|x| x.is(end)) {
            *near = self.held.iter().position(|x| x.is(end))?;
        }
        let x = &self.held[*near];
        Some((x.cell, x.grant))
    }

    /// The next accelerator session to look at: its kernel's end. One with
    /// a turn queued, or an answer read while turns are, since it was last
    /// named here. The turns stay queued ([`take_turn`](Self::take_turn)).
    /// `None` once there is no other.
    pub fn next_session(&mut self) -> Option<SessionEnd> {
        while !self.turns.is_empty() {
            let end = self.turns.remove(0);
            if let Some(held) = self.session_at(end) {
                return Some(held);
            }
        }
        None
    }

    /// How many turns are queued on the accelerator session the kernel
    /// holds at `end`.
    pub fn turns(&self, end: SessionEnd) -> usize {
        self.channels.queued(end.number).map_or(0, |q| q.0)
    }

    /// Takes the oldest turn queued on the accelerator session the kernel
    /// holds at `end` (looked for as [`session_near`](Self::session_near)
    /// does): the message, any handles it carried released, and whether
    /// more are queued. Taking it wakes the sender's waiters for room.
    ///
    /// Only once its answer fits: `longest` gives the bytes of the longest
    /// one, from the turn's first word. Nobody but the kernel writes to
    /// that queue, so an answer given before the next turn is taken fits.
    ///
    /// `Again` if none is queued, `TooMany` while its answer has no room
    /// (or the kernel no memory for the message), `Pipe` once the session
    /// ended.
    pub fn take_turn(
        &mut self,
        end: SessionEnd,
        near: &mut usize,
        longest: impl Fn(u32) -> usize,
    ) -> Result<(Vec<u8>, bool)> {
        self.session_near(end, near).ok_or(Error::Pipe)?;
        let end = end.number;
        let word = self.channels.first_word(end).ok_or(Error::Again)?;
        let len = self.channels.peek(end).ok_or(Error::Again)?;
        let mut bytes = Vec::new();
        if !self.channels.fits(end ^ 1, longest(word)) || bytes.try_reserve_exact(len).is_err() {
            return Err(Error::TooMany);
        }
        let mut hs = [0; MESSAGE_HANDLES_MAX as usize];
        let got = self.channels.recv_with(end, len, &mut hs, &mut |piece| {
            bytes.extend_from_slice(piece);
            true
        });
        if let Ok(Recv::Message { handles, .. }) = got {
            hs[..handles].iter().for_each(|&h| self.release(h));
        }
        self.touch_end(end ^ 1);
        Ok((bytes, self.channels.peek(end).is_some()))
    }

    /// Answers on the accelerator session the kernel holds at `end`:
    /// `bytes`, one message, waking the cell's waiters. An answer that
    /// cannot be queued ends the session, and the cell reads what it had,
    /// then end of file: it never waits for one that was lost. `Pipe` once
    /// the session ended, whoever has its number now.
    pub fn answer_turn(&mut self, end: SessionEnd, bytes: &[u8]) -> Result<()> {
        let held = self.held.iter().position(|x| x.is(end));
        let held = held.ok_or(Error::Pipe)?;
        if self.channels.send(end.number, bytes, &[]).is_err() {
            self.unhold(held);
            return Err(Error::Pipe);
        }
        self.touch_end(end.number ^ 1);
        Ok(())
    }

    /// The oldest request on a kernel endpoint, of each asker in turn: the
    /// cell, its endpoint's rights, the message, and the sockets
    /// it carried, each with the reference the message held. Taking it
    /// wakes the cell's waiters for room. `None` once none waits.
    pub fn take_request(&mut self) -> Option<Request> {
        while let Some(&cell) = self.asked.first() {
            let x = self.held.iter().find(|x| x.cell == cell && x.kernel != 0);
            let Some(&Held { end, kernel, .. }) = x else {
                self.asked.remove(0);
                continue;
            };
            let Some(len) = self.channels.peek(end) else {
                self.asked.remove(0);
                continue;
            };
            let mut bytes = Vec::new();
            if bytes.try_reserve_exact(len).is_err() {
                return None;
            }
            let mut hs = [0; MESSAGE_HANDLES_MAX as usize];
            let got = self.channels.recv_with(end, len, &mut hs, &mut |piece| {
                bytes.extend_from_slice(piece);
                true
            });
            let handles = match got {
                Ok(Recv::Message { handles, .. }) => hs[..handles].to_vec(),
                _ => Vec::new(),
            };
            // The next is another's, if others wait.
            match self.channels.peek(end) {
                None => _ = self.asked.remove(0),
                Some(_) => self.asked.rotate_left(1),
            }
            self.touch_end(end ^ 1);
            return Some(Request {
                cell,
                rights: kernel,
                bytes,
                handles,
            });
        }
        None
    }

    /// Answers on cell `cell`'s kernel endpoint: `bytes`, one message, with
    /// the endpoint sockets `handles` (each reference passes to the
    /// message), waking the cell's waiters. A reply finds room unless the
    /// cell left more replies unread than its queue holds: it is then
    /// dropped, its sockets released, and `Again` returned; `Pipe` once
    /// the cell's end closed.
    pub fn answer(&mut self, cell: u32, bytes: &[u8], handles: &[Handle]) -> Result<()> {
        let x = self.held.iter().find(|x| x.cell == cell && x.kernel != 0);
        let sent = match x {
            Some(x) => self.channels.send(x.end, bytes, handles).map(|()| x.end),
            None => Err(CapError::Pipe),
        };
        match sent {
            Ok(end) => {
                self.touch_end(end ^ 1);
                Ok(())
            }
            Err(e) => {
                for &h in handles {
                    self.release(h);
                }
                Err(match e {
                    CapError::Full => Error::Again,
                    _ => Error::Pipe,
                })
            }
        }
    }

    /// Whether the kernel holds an endpoint for some cell's observers.
    pub fn observed(&self) -> bool {
        self.held.iter().any(|x| x.observe)
    }

    /// Sends `bytes`, one message, to every observer of cell `cell` whose
    /// queue has room (the others miss it); an endpoint whose observer
    /// went is closed.
    pub fn tell(&mut self, cell: u32, bytes: &[u8]) {
        let mut i = 0;
        while let Some(&x) = self.held.get(i) {
            if x.cell != cell || !x.observe {
                i += 1;
                continue;
            }
            match self.channels.send(x.end, bytes, &[]) {
                Ok(()) => {
                    self.touch_end(x.end ^ 1);
                    i += 1;
                }
                Err(CapError::Pipe | CapError::NotFound) => self.unhold(i),
                Err(_) => i += 1,
            }
        }
    }

    /// The kernel lets go of held endpoint `held[i]`: its peer reads what
    /// is queued, then end of file.
    fn unhold(&mut self, i: usize) {
        let x = self.held.swap_remove(i);
        if x.session {
            self.turns.retain(|&e| e != x.end);
        }
        if self.channels.is_open(x.end) == Some(true) {
            self.close_end(x.end);
        }
    }

    /// Whether input waits for some cell ([`take_input`](Self::take_input)).
    pub fn has_input(&self) -> bool {
        !self.inputs.is_empty()
    }

    /// Whether input waits for cell `cell`.
    pub fn input_for(&self, cell: u32) -> bool {
        self.inputs.contains(&cell)
    }

    /// The cells input waits for.
    pub fn input_cells(&self) -> &[u32] {
        &self.inputs
    }

    /// Hands `to` the messages waiting as cell `cell`'s standard input,
    /// oldest first, each whole and only while it has room for it. What is
    /// left waits for the next call. A cell handed some is among the
    /// [woken](Self::drain_woken): it may have been left out when the message
    /// woke it. If the cell takes no input, the
    /// endpoints held for its input close, and their senders' writes fail
    /// with `EPIPE`.
    pub fn take_input(&mut self, cell: u32, to: &mut impl Input) {
        let (mut left, mut handed) = (false, false);
        let mut buf = Vec::new();
        let mut i = 0;
        while let Some(&x) = self.held.get(i) {
            if x.cell != cell || !x.input {
                i += 1;
                continue;
            }
            let mut refused = false;
            while let Some(len) = self.channels.peek(x.end) {
                if !to.has_room(len) || buf.try_reserve(len).is_err() {
                    left = true;
                    break;
                }
                buf.clear();
                let mut hs = [0; MESSAGE_HANDLES_MAX as usize];
                let got = self.channels.recv_with(x.end, len, &mut hs, &mut |piece| {
                    buf.extend_from_slice(piece);
                    true
                });
                if got.is_err() {
                    break;
                }
                if !to.push(&buf) {
                    refused = true;
                    break;
                }
                handed = true;
                self.touch_end(x.end ^ 1);
            }
            // Refused, or its sender went and everything it sent was taken.
            let done = self.channels.is_over(x.end) && self.channels.peek(x.end).is_none();
            if refused || done {
                self.unhold(i);
            } else {
                i += 1;
            }
        }
        if handed {
            self.woken.push(cell);
        }
        if !left {
            self.inputs.retain(|&c| c != cell);
        }
    }

    /// Cell `cell` ended: `last` goes to each of its observers that has
    /// room before the endpoints the kernel held for it close (its
    /// observers read end of file once they read what was queued, its
    /// input senders' writes fail with `EPIPE`), and its inbox closes with
    /// the channels waiting there. Those it made stay its own until its limit
    /// goes back to another cell (`Channels::hand_on`) or to nobody
    /// ([`shut_channels`](Self::shut_channels)).
    pub fn cell_ended(&mut self, cell: u32, last: &[u8]) {
        self.tell(cell, last);
        let mut i = 0;
        while let Some(x) = self.held.get(i) {
            if x.cell == cell {
                self.unhold(i);
            } else {
                i += 1;
            }
        }
        self.inputs.retain(|&c| c != cell);
        self.asked.retain(|&c| c != cell);
        if let Some(i) = self.inboxes.iter().position(|x| x.0 == cell) {
            let (_, h) = self.inboxes.swap_remove(i);
            self.release(h);
        }
    }

    /// Cell `cell` ended and nobody can count the channels it made: a send
    /// on them fails with `Pipe`, one that waits for room too, and what
    /// waits is read before end of file.
    pub fn shut_channels(&mut self, cell: u32) {
        let mut shut = Vec::new();
        self.channels.shut(cell, &mut |ch| shut.push(ch));
        for end in shut.into_iter().flat_map(Channels::endpoints) {
            self.touch_end(end);
        }
    }

    /// Cell `cell` was suspended (design D13 of `add-cell-hierarchy`): the
    /// endpoints the kernel held for its observers and input close (its
    /// observers read end of file without a last word, its input senders'
    /// writes fail with `EPIPE`); its inbox stays, and channels opened to
    /// it wait there, up to their bound, until it is resumed. Its
    /// kernel endpoint (change `keep-kernel-endpoint`) and its accelerator
    /// sessions stay held with their parked ends, and its requests and
    /// turns wait (change `add-accelerators`, design D10): they end with
    /// those ends, if its snapshot is dropped.
    pub fn cell_suspended(&mut self, cell: u32) {
        let mut i = 0;
        while let Some(x) = self.held.get(i) {
            if x.cell == cell && !x.session && x.kernel == 0 {
                self.unhold(i);
            } else {
                i += 1;
            }
        }
        self.inputs.retain(|&c| c != cell);
        self.asked.retain(|&c| c != cell);
    }

    /// Suspended cell `old` was resumed as `new`: its inbox, its kernel
    /// endpoint with the requests waiting there, its accelerator sessions
    /// and the channels it made follow it, with the room of those that ended
    /// meanwhile.
    pub fn rekey_cell(&mut self, old: u32, new: u32) {
        for x in self.held.iter_mut().filter(|x| x.cell == old) {
            x.cell = new;
            if x.kernel != 0 && self.channels.peek(x.end).is_some() {
                self.asked.push(new);
            }
        }
        if let Some(i) = self.inboxes.iter().position(|x| x.0 == old) {
            let h = self.inboxes[i].1;
            self.inboxes[i].0 = new;
            if let Ok(s) = self.get_mut(h) {
                s.net = new;
            }
        }
        self.channels.rekey(old, new);
    }

    /// How many channels cell `cell` made have ended since the last call:
    /// the room each reserved comes back to it ([`rhizo_cap::ROOM`]).
    pub fn take_refunds(&mut self, cell: u32) -> u32 {
        self.channels.take_ended(cell)
    }

    /// Whether channels of some cell ended since it last took its refunds.
    pub fn has_refunds(&self) -> bool {
        !self.channels.none_ended()
    }

    /// The calling cell received a message or a channel from another cell.
    pub(crate) fn received(&mut self) {
        self.received = true;
        self.after |= NOW;
    }

    /// Whether the kernel has something to do after the call of cell `cell`
    /// that holds the sockets: grants handed back ([`take_dropped`]), channel room to
    /// give back ([`take_refunds`]), a message or channel received
    /// ([`take_received`]). One test after each call that reached the
    /// sockets. While room waits for another cell, a look for this one's.
    ///
    /// [`take_dropped`]: Self::take_dropped
    /// [`take_refunds`]: Self::take_refunds
    /// [`take_received`]: Self::take_received
    pub fn take_after(&mut self, cell: u32) -> bool {
        if self.after == 0 {
            return false;
        }
        self.room_after(cell)
    }

    /// Whether [`take_after`](Self::take_after) has anything to look for.
    #[inline]
    pub fn has_after(&self) -> bool {
        self.after != 0
    }

    /// [`take_after`](Self::take_after) once something was left to do.
    #[cold]
    #[inline(never)]
    fn room_after(&mut self, cell: u32) -> bool {
        let now = self.after & NOW != 0;
        self.after = if self.has_refunds() { ROOM } else { 0 };
        now || self.channels.has_ended(cell)
    }

    /// Whether the calling cell received a message or a channel from
    /// another cell since the last call: it may now hold a secret (its
    /// sticky bit, design D22 of `add-cell-hierarchy`).
    pub fn take_received(&mut self) -> bool {
        core::mem::take(&mut self.received)
    }
}
