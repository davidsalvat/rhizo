//! The kernel's sockets (spec `networking`): their lock, and what a cell's
//! sockets become when it forks, is suspended or resumed. Each cell has a
//! loopback network of its own, numbered by its identifier (design D5 of
//! `add-cell-hierarchy`), with the egress policy its node in the tree holds
//! (design D7): `None` unless the host gives it one.

use super::*;
use rhizo_net::MANY_CLOSING;

/// The sockets of every cell (spec `networking`), each in its cell's own
/// loopback network.
pub(super) static NET: Global<Net> = Global::new(Net::new());

/// Whether a network has an egress policy other than `None`, set under the
/// sockets' lock: until one has, a cell's end takes no lock for its network
/// when it holds no socket.
static POLICIES: AtomicBool = AtomicBool::new(false);

/// What a channel's queue takes to grow is set aside for it, its creator's
/// channels holding at most `holds` bytes (`rhizo_cap::Channels::set_memory`).
pub(super) fn queue_may_take(bytes: u64, holds: u64) -> bool {
    #[cfg(feature = "ktest")]
    if REFUSED_IN.fetch_sub(1, Ordering::Relaxed) == 1 {
        return false;
    }
    memory::set_aside_within(|| image::set_aside(bytes, 0, 0, holds.div_ceil(FRAME_SIZE)))
}

/// The how many-th ask of [`queue_may_take`] from now is refused.
#[cfg(feature = "ktest")]
pub static REFUSED_IN: core::sync::atomic::AtomicI64 = core::sync::atomic::AtomicI64::new(0);

impl Host {
    /// Sets the egress policy of cell `id` (and, narrowed with it, of its
    /// descendants), as the host (design D7 of `add-cell-hierarchy`): a
    /// root's freely, another cell's within its parent's. Connections the
    /// new policies deny are reset. `false` if refused (no such cell, or a
    /// child asking for more than its parent has).
    #[cfg_attr(
        not(any(feature = "ktest", feature = "bench-cell")),
        allow(dead_code, reason = "used by in-kernel tests and benchmarks")
    )]
    pub fn set_egress(&mut self, id: u32, egress: rhizo_cap::Egress) -> bool {
        let ceiling = egress.clone();
        self.set_policy(id, egress, ceiling, rhizo_cap::Actor::Host)
            .is_ok()
    }

    /// Gives the network of cell `id`, which has no children, the egress
    /// policy its node now holds (after a placement).
    pub(super) fn sync_networks(&self, id: u32) {
        self.sync_networks_of(&[id]);
    }

    /// Gives the networks of `cells`, in ascending order, the egress
    /// policies their nodes now hold: connections a narrowed policy denies
    /// are reset. Some thousands at a time, other CPUs using the sockets in
    /// between; only an end can come between, as every change of the tree
    /// takes the host (design D3 of `share-narrowed-policies`).
    pub(super) fn sync_networks_of(&self, cells: &[u32]) {
        let tree = self.tree.get();
        let egress = |c| tree.get(c).map(|n| n.egress());
        let none = cells
            .iter()
            .all(|&c| egress(c).is_none_or(|e| *e == rhizo_cap::Egress::None));
        if none && !POLICIES.load(Ordering::Acquire) {
            return; // nothing to set, nothing to clear
        }
        for cells in cells.chunks(4096) {
            with_net(|net| {
                net.set_egresses(cells, |c| egress(c).cloned());
                POLICIES.store(net.has_policies(), Ordering::Release);
            });
        }
    }

    /// Gives the networks of copies `ids` the egress policy they have in the
    /// tree (their source's, design D7), if any: until a network has a
    /// policy, no source has one.
    #[inline(always)]
    pub(super) fn enter_networks(&self, ids: &[u32]) {
        if POLICIES.load(Ordering::Acquire) {
            self.enter_policed(ids);
        }
    }

    /// [`enter_networks`](Self::enter_networks) once a network has a policy.
    #[inline(never)]
    fn enter_policed(&self, ids: &[u32]) {
        let source = ids.first().and_then(|&id| self.tree.get().get(id));
        if source.is_some_and(|n| *n.egress() != rhizo_cap::Egress::None) {
            self.sync_networks_of(ids);
        }
    }

    /// Whether every network's policy is the one its cell has in the tree
    /// (a cell that ended has none in its network until its node goes).
    #[cfg(feature = "ktest")]
    pub fn networks_follow(&self) -> bool {
        let tree = self.tree.get();
        with_net(|net| {
            net.policed()
                .all(|(c, e)| tree.get(*c).is_some_and(|n| n.egress() == e))
        })
    }
}

/// Set, under the sockets' lock, when a change woke waiters that nobody
/// drained yet: the scheduler takes the lock to drain them only then, not
/// at every take and give-back of a cell (design D2 of
/// `add-socket-wait-queues`).
pub(super) static WOKEN: AtomicBool = AtomicBool::new(false);

/// Cells that wait for a file lock on a volume that may be free now (design
/// D2 of `add-file-locks`), until the scheduler wakes them as it does those
/// a socket woke. Its lock is taken last, with no other inside. A cell is in
/// it once, in memory of the kernel's reserve, as `nudged` is.
static FREED: Global<BTreeSet<u32>> = Global::new(BTreeSet::new());

/// Whether there are any: a wake-up by a socket, as most are, takes no lock
/// for them.
static ANY_FREED: AtomicBool = AtomicBool::new(false);

/// Cell `cell` is one of them ([`rhizo_fs::Lock::freed`]).
pub(super) fn lock_freed(cell: u32) {
    FREED.with(|f| f.insert(cell));
    ANY_FREED.store(true, Ordering::Release);
    WOKEN.store(true, Ordering::Release);
}

/// Whether there may be any.
#[inline(always)]
pub(super) fn any_freed() -> bool {
    ANY_FREED.load(Ordering::Acquire)
}

/// Takes them out.
pub(super) fn take_freed() -> BTreeSet<u32> {
    // Unset first: one that comes meanwhile is taken now or next time.
    ANY_FREED.swap(false, Ordering::AcqRel);
    FREED.with(core::mem::take)
}

/// The sockets as a system call reaches them (design D1 of
/// `split-sockets-lock`): locked the first time the call uses them, until
/// the call ends, with their change count then, and the grant table for a
/// call that moves handles (module `handles`); a call that uses no socket
/// never waits for another CPU's socket calls.
#[derive(Default)]
pub(super) struct CallNet(pub(super) Option<CallState>);

/// A cell takes memory set aside for it, or `more` bytes are to be: while
/// they, and the kernel's reserve, are not there, connections still closing
/// give way. What a cell closed no longer counts in its limit, so without
/// this the memory it still takes would be missing for another's.
///
/// A call that holds the sockets already did so when it took them: since
/// then no other CPU could close anything, and the call lets go what it
/// closed only at its end.
///
/// May be called with a cell's lock, the host's, [`SHARING`] or the KV
/// blocks' ([`accel`]), which nobody takes while holding the sockets; not
/// with a volume's, which is taken last (a call that holds the sockets
/// counts the volumes its cell owns).
#[inline(always)]
pub(super) fn closing_gives_way(more: u64) {
    if MANY_CLOSING.load(Ordering::Relaxed) {
        trim(more);
    }
}

/// The sockets' lock is let go after each step, for the other CPUs.
#[cold]
#[inline(never)]
fn trim(more: u64) {
    while !NET.is_held_here() && MANY_CLOSING.load(Ordering::Relaxed) && !cells_may_take(more) {
        with_net(|net| net.trim_closing());
    }
}

/// The sockets' lock for a system call, which keeps it to its end: whatever
/// memory it takes meanwhile is there, as for [`closing_gives_way`].
#[inline(always)]
pub(super) fn lock_net() -> rhizo_core::sync::Guard<'static, Net> {
    let net = NET.lock();
    if MANY_CLOSING.load(Ordering::Relaxed) {
        return trimmed(net);
    }
    net
}

/// `net` once the kernel is not short, let go after each step as in [`trim`].
#[cold]
#[inline(never)]
fn trimmed(
    mut net: rhizo_core::sync::Guard<'static, Net>,
) -> rhizo_core::sync::Guard<'static, Net> {
    while MANY_CLOSING.load(Ordering::Relaxed) && !cells_may_take(0) {
        net.trim_closing();
        drop(net);
        net = NET.lock();
    }
    net
}

/// Runs `f` on the sockets, noting woken waiters for [`wake_woken`].
pub(super) fn with_net<R>(f: impl FnOnce(&mut Net) -> R) -> R {
    NET.with(|net| {
        let r = f(net);
        if net.has_woken() {
            WOKEN.store(true, Ordering::Release);
        }
        r
    })
}

/// [`with_net`] for a change no system call makes (a cell's sockets
/// released, a host operation on handles), noted for the workloads'
/// latencies as a call's change is: the cells it wakes count from it.
/// Kept off [`with_net`], which every scheduling step may take.
pub(super) fn with_net_noted<R>(f: impl FnOnce(&mut Net) -> R) -> R {
    with_net(|net| {
        let changes = net.changes();
        let r = f(net);
        if prof::on() && net.changes() != changes {
            prof::net_changed(now_ns());
        }
        r
    })
}

/// The files of copy `id` of a cell with `fs`: its sockets in the copy's
/// own network (design D5 of `add-cell-hierarchy`: listeners and bound
/// sockets bound again there, connections reset). A socket that cannot be
/// made reads as reset.
#[inline]
pub(super) fn fork_files(child: Fs, id: u32) -> Fs {
    match child.has_sockets() {
        true => fork_sockets(child, id),
        false => child,
    }
}

/// [`fork_files`] for `cell`, a copy with its source's threads. Those that
/// wait on descriptors make their calls again: the source waits on its own
/// sockets, and the copy is on the wait queue of none of its new ones. Every
/// other wait stays as it was, and only a copy with sockets is looked at.
#[inline]
pub(super) fn fork_cell_files(child: Fs, cell: &mut Cell) -> Fs {
    match child.has_sockets() {
        true => fork_waiting(child, cell),
        false => child,
    }
}

#[cold]
#[inline(never)]
fn fork_waiting(child: Fs, cell: &mut Cell) -> Fs {
    cell.threads.wake_io();
    fork_sockets(child, cell.id)
}

/// Not inlined: most copies have no sockets, and none pays for its frame.
#[inline(never)]
fn fork_sockets(mut child: Fs, id: u32) -> Fs {
    with_net(|net| child.map_sockets(|h| net.fork(h, id).unwrap_or(u32::MAX)));
    child
}

/// Sets the host's deny floor (`rhizo_net::Net::set_floor`, protocol
/// version 4's `floor`): `deny` beyond the card's gateway and name servers,
/// which are always in it, and the endpoints `carved` out. Connections it
/// now denies are reset. `false` if it holds too many rules.
#[cfg_attr(
    not(feature = "control"),
    allow(dead_code, reason = "used by the control kernel")
)]
pub fn set_floor(deny: &[rhizo_net::Rule], carved: &[rhizo_net::Rule]) -> bool {
    with_net(|net| net.set_floor(deny, carved)).is_ok()
}

/// Sets the destinations carved out of the floor for builder cells only
/// (`rhizo_net::Net::set_index`, the `index` rules of protocol version 6's
/// `floor`, design D5 of `add-cell-modules`). `false` if they are too many.
#[cfg_attr(
    not(feature = "control"),
    allow(dead_code, reason = "used by the control kernel")
)]
pub fn set_index(index: &[rhizo_net::Rule]) -> bool {
    with_net(|net| net.set_index(index)).is_ok()
}

/// Cell `id` is a builder (`run --builder`): the index rules are carved
/// out of its floor. Its snapshots, resumed or copied, are no builders.
#[cfg_attr(
    not(feature = "control"),
    allow(dead_code, reason = "used by the control kernel")
)]
pub fn set_builder(id: u32) {
    with_net(|net| net.set_builder(id));
}

/// Sockets open in the kernel.
#[cfg_attr(
    not(feature = "ktest"),
    allow(dead_code, reason = "used by in-kernel tests")
)]
pub fn open_sockets() -> usize {
    with_net(|net| net.open())
}

/// Whether connections through the network card are still open or
/// closing (`smoltcp` keeps a closed connection until its peer has
/// acknowledged the close).
#[cfg_attr(
    not(feature = "ktest"),
    allow(dead_code, reason = "used by in-kernel tests")
)]
pub fn wire_busy() -> bool {
    with_net(|net| net.wire_busy())
}

/// What the network card's sockets are, connections still closing too.
#[cfg_attr(
    not(feature = "ktest"),
    allow(dead_code, reason = "used by in-kernel tests")
)]
pub fn wire_sockets() -> usize {
    with_net(|net| net.wire_sockets())
}

/// The network card's connections open in both directions.
#[cfg(feature = "ktest")]
pub fn wire_connected() -> usize {
    with_net(|net| net.wire_connected())
}

/// Sets how long connections through the network card wait for an answer
/// before they give up, from now on (`rhizo_net::Net::set_wire_timeout`).
#[cfg_attr(
    not(feature = "ktest"),
    allow(dead_code, reason = "used by in-kernel tests")
)]
pub fn set_wire_timeout(ns: u64) {
    with_net(|net| net.set_wire_timeout(ns));
}

/// Closes the connections parked for `snapshot`, which the host drops
/// without resuming it (spec `networking`, design D3 of
/// `keep-tcp-across-suspend`); resumed later, it finds them reset. A
/// snapshot loaded from bytes parked nothing.
#[cfg_attr(
    not(feature = "ktest"),
    allow(dead_code, reason = "used by in-kernel tests")
)]
pub fn close_parked(snapshot: &Snapshot) {
    if snapshot.origin() != 0 && snapshot.has_sockets() {
        with_net(|net| net.unpark(snapshot.origin()));
    }
}

/// Releases the sockets `fs` of cell `id` holds (it ended or was
/// suspended), leaving their wait queues first. Its network's policy goes
/// when `network_ends`; a suspended cell's stays for its resume
/// ([`resume_network`]), or until its snapshot is dropped
/// ([`forget_network`]).
pub(super) fn release_sockets(fs: &Fs, id: u32, network_ends: bool) {
    let policies = POLICIES.load(Ordering::Acquire);
    let policy = network_ends && policies;
    if fs.has_sockets() || policies {
        with_net_noted(|net| {
            for h in fs.sockets() {
                net.forget(h, id);
                net.release(h);
            }
            if policy {
                net.drop_network(id);
                POLICIES.store(net.has_policies(), Ordering::Release);
            } else {
                net.wire_orphan(id);
            }
        });
    }
}

/// How many networks have an egress policy other than `None`.
#[cfg(feature = "ktest")]
pub fn network_policies() -> usize {
    with_net(|net| net.policies())
}

/// Whether a network has an egress policy other than `None`.
pub(super) fn has_policies() -> bool {
    POLICIES.load(Ordering::Acquire)
}

/// Suspended cell `old` was resumed as `new`: its network's policy follows.
pub(super) fn resume_network(old: u32, new: u32) {
    with_net(|net| net.rename_network(old, new));
}

/// Cell `id` is gone for good (a dropped snapshot, a cascade): its
/// network's policy goes. Nothing to do while no network has one.
pub(super) fn forget_network(id: u32) {
    if POLICIES.load(Ordering::Acquire) {
        with_net(|net| {
            net.drop_network(id);
            POLICIES.store(net.has_policies(), Ordering::Release);
        });
    }
}

/// `fs` with its sockets replaced by indices into the records returned, for
/// a snapshot of cell `id`; its connections are parked in the kernel as
/// `id`'s (design D1 of `keep-tcp-across-suspend`).
pub(super) fn export_sockets(fs: &Fs, id: u32) -> (Fs, Vec<rhizo_net::Record>) {
    let mut records = Vec::new();
    if !fs.has_sockets() {
        return (fs.clone(), records);
    }
    let mut out = fs.clone();
    with_net(|net| {
        out.map_sockets(|h| {
            let record = net.export(h, id).unwrap_or(rhizo_net::Record {
                family: rhizo_net::Family::Inet,
                ty: rhizo_net::Type::Stream,
                state: rhizo_net::Saved::Reset,
                local: None,
                opts: rhizo_net::Options::default(),
                parked: None,
            });
            records.push(record);
            (records.len() - 1) as u32
        });
    });
    (out, records)
}

/// Makes the sockets of cell `id` from its snapshot's records, in its
/// network, and points its descriptors and Unix socket names at them:
/// suspended cell `back`, resumed, takes back what it parked (spec
/// `networking`, "Loaded cells take no parked socket"); one loaded from
/// bytes or copied from a template takes nothing parked, whatever its
/// records say. A socket that cannot be made at all is left out: its
/// descriptor reads as reset.
pub(super) fn import_sockets(
    fs: &mut Fs,
    records: &[rhizo_net::Record],
    id: u32,
    back: Option<u32>,
) {
    if records.is_empty() {
        return;
    }
    let mut handles = Vec::with_capacity(records.len());
    let mut renamed = Vec::new();
    with_net(|net| {
        for r in records {
            let made = match back {
                Some(owner) => net.adopt(r, owner, id),
                None => net.import(r, id),
            };
            let made = made.or_else(|_| {
                let reset = rhizo_net::Record {
                    state: rhizo_net::Saved::Reset,
                    local: None,
                    parked: None,
                    ..r.clone()
                };
                net.import(&reset, id)
            });
            let (h, name) = made.unwrap_or((u32::MAX, None));
            handles.push(h);
            renamed.extend(name);
        }
    });
    fs.map_sockets(|i| handles.get(i as usize).copied().unwrap_or(u32::MAX));
    // A name keeps working only if its socket came back with the cell.
    if fs.socket_names().next().is_some() {
        fs.map_socket_names(|n| renamed.iter().find(|r| r.0 == n).map_or(0, |r| r.1));
    }
}

// A new cell's file tables start with its default socket quota (so making
// a live cell copies no tables), and with the server ends of its own
// connections it holds at most an eighth of the kernel's sockets (S21).
const _: () = assert!(rhizo_cell::quota::SOCKETS_DEFAULT as usize == rhizo_fs::SOCKETS_DEFAULT);
const _: () = assert!(2 * rhizo_fs::SOCKETS_DEFAULT <= rhizo_net::SOCKETS_MAX / 8);
