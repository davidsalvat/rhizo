//! The signals section (format version 22, design D11 of `add-signals`): a
//! cell's signal state ([`Signals`]) and its timer, between the handles and
//! the tree. Empty for a cell with neither, which most are.
//!
//! ```text
//! head     timer's time left in ns (u64::MAX: not armed), its interval,
//!          signals pending on the cell, the set of signals whose action is
//!          not the default                                   (4 x u64)
//!          thread entries u32, queued signals u32            (8 bytes)
//! actions  per signal of the set, lowest first: handler, flags, restorer,
//!          mask                                              (4 x u64)
//! threads  per entry: tid u32, the call it waits in u8 (0 none of these,
//!          1 a sleep, 2 `rt_sigsuspend`, 3 `rt_sigtimedwait`, 4 one on
//!          descriptors not made again since the last resume), 1 if it has
//!          a saved mask u8, 1 if it has an alternate stack u8, a zero byte;
//!          then mask, pending, stack address and size, saved mask, and two
//!          words of the call: a sleep's `remaining`, or
//!          `rt_sigtimedwait`'s set and `info`               (64 bytes)
//! infos    per standard signal pending on the cell or a thread, lowest
//!          first: code i32, pid u32, address u64             (16 bytes)
//! queued   per real-time signal, in the order sent: number u32, tid u32
//!          (0: the cell), then its information as above      (24 bytes)
//! ```

use crate::{Machine, u64_at};
use alloc::boxed::Box;
use alloc::vec::Vec;
use rhizo_cell::USER_END;
use rhizo_cell::signals::{
    Action, AltStack, Blocking, Info, NSIG, Queued, RT_QUEUED_MAX, SA_KEPT, SA_RESTORER, SIG_DFL,
    SIG_IGN, SIGRTMIN, SS_DISABLE, Signals, ThreadSignals, UNBLOCKABLE, bit, realtime, valid,
};

const HEAD: usize = 5 * 8;
const ACTION: usize = 4 * 8;
const ENTRY: usize = 8 * 8;
const INFO: usize = 16;
const QUEUED: usize = 24;

/// The signals of `set`, lowest first.
fn each(set: u64) -> impl Iterator<Item = u8> {
    (1..=NSIG).filter(move |&sig| set & bit(sig) != 0)
}

/// Appends the section of `signals` and the timer due in `left` ns
/// (`u64::MAX`: not armed), its length first.
#[inline]
pub(crate) fn encode(signals: Option<&Signals>, left: u64, out: &mut Vec<u8>) {
    out.extend_from_slice(&[0; 8]);
    if let Some(s) = signals {
        encode_state(s, left, out);
    }
}

/// [`encode`] after a length of 0, written over. Out of the way of the
/// cells without any.
#[cold]
#[inline(never)]
fn encode_state(s: &Signals, left: u64, out: &mut Vec<u8>) {
    let at = out.len() - 8;
    // Every field named, here and below: a new one is decided here.
    let Signals {
        actions,
        pending,
        infos,
        queued,
        threads,
        interval,
    } = s;
    let mut put = |words: &[u64]| {
        for w in words {
            out.extend_from_slice(&w.to_le_bytes());
        }
    };
    let info = |&Info { code, pid, addr }: &Info| [code as u32 as u64 | (pid as u64) << 32, addr];
    let set = (1..=NSIG)
        .filter(|&sig| s.action(sig) != Action::default())
        .fold(0, |set, sig| set | bit(sig));
    let counts = threads.len() as u64 | (queued.len() as u64) << 32;
    put(&[left, *interval, *pending, set, counts]);
    for a in each(set).map(|sig| actions[usize::from(sig - 1)]) {
        let Action {
            handler,
            flags,
            restorer,
            mask,
        } = a;
        put(&[handler, flags, restorer, mask]);
    }
    let mut any = *pending;
    for t in threads {
        let &ThreadSignals {
            tid,
            mask,
            pending,
            stack: AltStack { sp, flags, size },
            saved,
            blocking,
        } = t;
        let (call, a, b) = match blocking {
            Blocking::None => (0, 0, 0),
            Blocking::Sleep { remaining } => (1, remaining, 0),
            Blocking::Suspend => (2, 0, 0),
            Blocking::TimedWait { set, info } => (3, set, info),
            Blocking::Again => (4, 0, 0),
        };
        let on = flags & SS_DISABLE == 0;
        let kinds = call | (saved.is_some() as u64) << 8 | (on as u64) << 16;
        put(&[tid as u64 | kinds << 32, mask, pending]);
        put(&[sp, size, saved.unwrap_or(0), a, b]);
        any |= pending;
    }
    for sig in each(any) {
        put(&info(&infos[usize::from(sig - 1)]));
    }
    for Queued { sig, tid, info: i } in queued {
        put(&[*sig as u64 | (*tid as u64) << 32]);
        put(&info(i));
    }
    let len = (out.len() - at - 8) as u64;
    out[at..at + 8].copy_from_slice(&len.to_le_bytes());
}

/// The bytes decoding `b`, a section without its length, takes in memory:
/// the record, its entries and queue, and a number for each entry while
/// they are checked. Nothing for an empty one.
pub(crate) fn decode_room(b: &[u8]) -> u64 {
    if b.len() < HEAD {
        return 0;
    }
    let entries = (b.len() / ENTRY) as u64;
    Signals::BYTES + entries * (Signals::THREAD_BYTES + 4) + queue_room()
}

const fn queue_room() -> u64 {
    RT_QUEUED_MAX as u64 * Signals::QUEUED_BYTES
}

/// Decodes `b`, a section without its length, of a snapshot for `machine`
/// whose threads `known` tells: the record and the timer's time left;
/// `Some((None, u64::MAX))` for an empty one. `None` for anything
/// [`encode`] does not write of a record the system calls can make.
pub(crate) fn decode(
    b: &[u8],
    machine: Machine,
    known: impl Fn(u32) -> bool,
) -> Option<(Option<Box<Signals>>, u64)> {
    if b.is_empty() {
        return Some((None, u64::MAX));
    }
    if b.len() < HEAD {
        return None;
    }
    let (counts, set) = (u64_at(b, 32), u64_at(b, 24));
    let (entries, queued) = (counts as u32 as usize, (counts >> 32) as usize);
    // Counts are at most 32-bit: these products cannot overflow a 64-bit
    // usize. What is allocated below is in the bytes.
    let threads_at = HEAD + set.count_ones() as usize * ACTION;
    let infos_at = threads_at + entries * ENTRY;
    if queued > RT_QUEUED_MAX || b.len() < infos_at + queued * QUEUED {
        return None;
    }
    const STANDARD: u64 = bit(SIGRTMIN) - 1;
    let maskable = |mask: u64| mask & UNBLOCKABLE == 0;
    let mut s = Signals::boxed();
    s.interval = u64_at(b, 8);
    for (i, sig) in each(set).enumerate() {
        let w = |n: usize| u64_at(b, HEAD + i * ACTION + n * 8);
        let action = Action {
            handler: w(0),
            flags: w(1),
            restorer: w(2),
            mask: w(3),
        };
        let handled = action.handler != SIG_DFL && action.handler != SIG_IGN;
        let restores = action.flags & SA_RESTORER != 0;
        // As `rt_sigaction` refuses them.
        if action == Action::default()
            || action.handler >= USER_END
            || action.restorer >= USER_END
            || action.flags & !SA_KEPT != 0
            || !maskable(action.mask)
            || (!restores && (action.restorer != 0 || machine == Machine::X86_64 && handled))
        {
            return None;
        }
        s.set_action(sig, action)?; // none for `SIGKILL` and `SIGSTOP`
    }
    s.pending = u64_at(b, 16);
    if s.pending & !STANDARD != 0 {
        return None;
    }
    let mut pending = s.pending;
    s.threads.reserve_exact(entries);
    for i in 0..entries {
        let at = threads_at + i * ENTRY;
        let w = |n: usize| u64_at(b, at + n * 8);
        let blocking = match (b[at + 4], w(6), w(7)) {
            (0, 0, 0) => Blocking::None,
            (1, remaining, 0) => Blocking::Sleep { remaining },
            (2, 0, 0) => Blocking::Suspend,
            (3, set, info) if maskable(set) => Blocking::TimedWait { set, info },
            (4, 0, 0) => Blocking::Again,
            _ => return None,
        };
        let saved = match (b[at + 5], w(5)) {
            (0, 0) => None,
            (1, mask) if maskable(mask) => Some(mask),
            _ => return None,
        };
        let stack = match (b[at + 6], w(3), w(4)) {
            (0, 0, 0) => ThreadSignals::new(0).stack,
            (1, sp, size) if sp < USER_END && size <= USER_END - sp => {
                AltStack { sp, flags: 0, size }
            }
            _ => return None,
        };
        let entry = ThreadSignals {
            tid: w(0) as u32,
            mask: w(1),
            pending: w(2),
            stack,
            saved,
            blocking,
        };
        if b[at + 7] != 0
            || !known(entry.tid)
            || !maskable(entry.mask)
            || entry.pending & !STANDARD != 0
        {
            return None;
        }
        pending |= entry.pending;
        s.threads.push(entry);
    }
    // One entry a thread, found by sorting: comparing every pair is
    // quadratic in a count only the file's size bounds.
    let mut tids: Vec<u32> = s.threads.iter().map(|t| t.tid).collect();
    tids.sort_unstable();
    if tids.windows(2).any(|w| w[0] == w[1]) {
        return None;
    }
    let queued_at = infos_at + pending.count_ones() as usize * INFO;
    if b.len() != queued_at + queued * QUEUED {
        return None;
    }
    let info = |at: usize| Info {
        code: u64_at(b, at) as u32 as i32,
        pid: (u64_at(b, at) >> 32) as u32,
        addr: u64_at(b, at + 8),
    };
    for (i, sig) in each(pending).enumerate() {
        s.infos[usize::from(sig - 1)] = info(infos_at + i * INFO);
    }
    s.queued.reserve_exact(queued);
    for i in 0..queued {
        let at = queued_at + i * QUEUED;
        let (sig, tid) = (u64_at(b, at) as u32, (u64_at(b, at) >> 32) as u32);
        let sig = u8::try_from(sig)
            .ok()
            .filter(|&s| valid(s) && realtime(s))?;
        if tid != 0 && !known(tid) {
            return None;
        }
        s.queued.push(Queued {
            sig,
            tid,
            info: info(at + 8),
        });
    }
    Some((Some(s), u64_at(b, 0)))
}
