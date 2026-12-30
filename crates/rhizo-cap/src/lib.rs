//! The cell hierarchy as plain data (design D1 to D4, D7 to D10, D19 and
//! D24 of `add-cell-hierarchy`): the ownership tree, the budgets children
//! carve from their parent, each cell's place in its domain, egress
//! policies, handles as grants with their rights, derivation, revocation
//! and exposure check, channels' queues, accelerator handles with their
//! budgets, and the bounds of every structure; and module policies (design
//! D3 of `add-cell-modules`).
//!
//! The crate never touches hardware, reads no clock and has no
//! dependencies: the kernel keeps one [`Tree`] and passes in what only it
//! knows (what a cell uses, fresh domain identifiers), so every operation
//! is tested on the host.
//!
//! **Domains.** A child of the host is a root, and a root with all its
//! descendants is a domain, the unit the host isolates. Each domain has an
//! identifier ([`Node::domain`]) that never changes while the domain lives
//! and is never 0, so other parts of the kernel key what they share by it
//! (0 is free for objects every domain shares). Inside its domain each cell
//! has its own number ([`Node::pid`], what `getpid` returns), counted from 1
//! for the root.
//!
//! **Failures.** Every operation checks and allocates before it changes
//! anything, so a refused or failed one leaves the tree as it was (design
//! D19).

#![cfg_attr(not(test), no_std)]

extern crate alloc;

mod channels;
pub mod egress;
mod ended;
mod grants;
pub mod limits;
pub mod modules;
mod tree;
pub mod walk;

pub use channels::{Channels, ROOM, Recv};
pub use egress::{Egress, Proto, Rule};
pub use ended::forgotten;
pub use grants::{
    AccelBudget, AccelTerms, AccelUse, Ask, CHECK_WORK_MAX, Gone, Grant, Grants, Object, Rights,
};
pub use tree::{
    Actor, Asked, Change, Ended, HOST, Kept, Label, Limits, Mode, NetBudget, Node, OnDeadline,
    OnParentEnd, Room, Spec, Standing, Touched, Tree, Waits,
};

#[cfg(test)]
mod tests;

/// Why an operation was refused. It changed nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    /// No such cell in the tree.
    NotFound,
    /// The identifier is in the tree already.
    Exists,
    /// The actor has no authority over the cell, or the request would
    /// widen a policy or a limit it may only narrow (`EACCES`).
    Denied,
    /// Deeper than [`limits::DEPTH_MAX`] below the host, or a derivation
    /// chain longer than [`limits::CHAIN_MAX`] (`EMLINK`).
    TooDeep,
    /// More than [`limits::CHILDREN_MAX`] children (`EMLINK`).
    TooManyChildren,
    /// The parent's free budget cannot hold the child's limits (`EDQUOT`).
    Budget,
    /// The parent's memory, socket or descendant limit is unlimited, so it
    /// may have no children (`EDQUOT`): a subtree holds at most what its
    /// root was given.
    Unlimited,
    /// The new parent is in the cell's own subtree (`EINVAL`).
    Cycle,
    /// A value outside its bounds (`EINVAL`).
    Invalid,
    /// Memory for the crate's own records ran out (`ENOMEM`).
    NoMemory,
    /// The domain has not that many cell numbers left (`ENOMEM`): it gives
    /// `i32::MAX` at most (change `bound-domain-numbers`).
    NoNumber,
    /// More than [`limits::HANDLES_MAX`] handles or
    /// [`limits::CHANNELS_MAX`] channel endpoints held by one cell
    /// (`EMFILE`).
    TooManyHandles,
    /// The peer's queue cannot take the message (`EAGAIN`, or block).
    Full,
    /// The peer endpoint is closed (`EPIPE`).
    Pipe,
    /// A message over [`limits::MESSAGE_MAX`] bytes (`EMSGSIZE`).
    TooBig,
    /// A message with more than [`limits::MESSAGE_HANDLES_MAX`] handles
    /// (`ETOOMANYREFS`).
    TooManyRefs,
    /// An exposure check that would pass its bound of work (`EMLINK`,
    /// design D10 of `park-idle-cells`).
    TooComplex,
    /// The cell is in the subtree of a kill, suspend or end walking it
    /// (`EAGAIN`, design D1 of `tree-in-parts`): try again once it is done.
    Closing,
    /// The cell is a process of a crew (`EBUSY`, design D11 of
    /// `add-cell-processes`): only its lead is moved, copied, given limits,
    /// policies or children, and holds or is named by handles.
    Process,
}

#[cfg(test)]
std::thread_local! {
    /// Test builds: the number of allocations to let through before the
    /// next one fails (`None`: never fail), to check that every operation
    /// leaves the tree unchanged when one of its allocations fails.
    static FAIL_IN: core::cell::Cell<Option<u32>> = const { core::cell::Cell::new(None) };
    /// Test builds: whether an allocation was made to fail.
    static FAILED: core::cell::Cell<bool> = const { core::cell::Cell::new(false) };
}

/// A place where the crate allocates: in test builds it may be made to fail.
fn alloc_point() -> Result<(), Error> {
    #[cfg(test)]
    if FAIL_IN.with(|f| match f.get() {
        Some(0) => {
            f.set(None);
            true
        }
        Some(n) => {
            f.set(Some(n - 1));
            false
        }
        None => false,
    }) {
        FAILED.with(|f| f.set(true));
        return Err(Error::NoMemory);
    }
    Ok(())
}

/// Room for `n` more items in `v`, or [`Error::NoMemory`].
fn reserve<T>(v: &mut alloc::vec::Vec<T>, n: usize) -> Result<(), Error> {
    alloc_point()?;
    v.try_reserve(n).map_err(|_| Error::NoMemory)
}

// Sorted indices of `(key, number)` pairs: the grants by holder, object
// and grantor, the channels by owner (change `index-grants-per-cell`),
// and `rhizo-net`'s endpoint sockets by grant (change `grant-gone-index`).

/// The entries of `index` under `key`.
pub fn under<K: Ord + Copy>(index: &[(K, u32)], key: K) -> &[(K, u32)] {
    let lo = index.partition_point(|e| e.0 < key);
    let n = index[lo..].partition_point(|e| e.0 == key);
    &index[lo..lo + n]
}

/// Adds `e` to `index`, which has room for it.
pub fn put<K: Ord + Copy>(index: &mut alloc::vec::Vec<(K, u32)>, e: (K, u32)) {
    debug_assert!(index.len() < index.capacity(), "room made beforehand");
    // Mostly the largest yet: new grants and sockets take fresh numbers.
    if index.last().is_none_or(|x| *x < e) {
        index.push(e);
        return;
    }
    let at = index.partition_point(|x| *x < e);
    index.insert(at, e);
}

/// Removes `e` from `index` (it frees no memory).
pub fn take<K: Ord + Copy>(index: &mut alloc::vec::Vec<(K, u32)>, e: (K, u32)) {
    if index.last() == Some(&e) {
        index.pop();
    } else if let Ok(at) = index.binary_search(&e) {
        index.remove(at);
    }
}
