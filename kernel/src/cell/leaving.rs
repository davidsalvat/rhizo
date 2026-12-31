//! A cell that joins another domain takes copies of its files, as of its
//! pages (change `copy-files-on-move`).

use super::*;
use rhizo_fs::{BLOCK, Leaving, Next, Templates};

/// What came of [`Host::own_files`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Owned {
    /// The cell shares nothing of its files, but what templates hold.
    All,
    /// It was told to stop before.
    Part,
    /// There is no memory for the rest. What is copied stays so.
    NoMemory,
}

impl Host {
    /// [`own_files`](Self::own_files) of `id` to the end; `false` without
    /// memory for them.
    pub(super) fn own_all_files(&mut self, id: u32) -> bool {
        self.own_files(id, &mut Leaving::default(), || false) == Owned::All
    }

    /// Whether live cell `id` shares anything of its files but what every
    /// cell starts with, no template counted.
    #[cfg(feature = "ktest")]
    pub fn files_shared(&mut self, id: u32) -> Option<bool> {
        self.with_live(id, |l| {
            let base = no_files();
            let mut templates = Templates::new(alloc::vec![&base], &[]);
            let mut at = Leaving::default();
            loop {
                match l.fs.sole().next_shared(&mut at, &mut templates) {
                    Some(Next::More) => {}
                    found => return l.fs.sole().is_shared() || found.is_some(),
                }
            }
        })
    }

    /// Goes on from `at` with the copies cell `id`, which does not run, takes
    /// of what it shares of its files, until `late`. Not inlined: an end that
    /// promotes no cell does without its stack.
    #[inline(never)]
    pub(super) fn own_files(
        &mut self,
        id: u32,
        at: &mut Leaving,
        late: impl Fn() -> bool,
    ) -> Owned {
        // A template's stay until nobody shares them. A suspended cell has
        // its own, and is not live.
        if self.templates.iter().any(|(c, ..)| c.id == id) {
            return Owned::All;
        }
        let Some((mut live, wake)) = self.take_cell(id) else {
            return match self.with_live(id, |_| ()) {
                Some(()) => Owned::NoMemory, // for a parked cell's tables
                None => Owned::All,
            };
        };
        if live.fs.one().is_none() {
            self.requeue(live, wake);
            return Owned::NoMemory;
        }
        // What new cells start with is as a template's, which never ends.
        let base = no_files();
        let there = self.templates.iter().map(|(_, fs, _)| fs);
        let there = there.chain([&base]).collect();
        let mut templates = Templates::new(there, &self.published.files);
        let done = own_files(&mut live, &base, at, &mut templates, late);
        self.requeue(live, wake);
        done
    }
}

/// [`Host::own_files`] of `live`; `base`: what new cells start with.
fn own_files(
    live: &mut Live,
    base: &Fs,
    at: &mut Leaving,
    templates: &mut Templates<'_>,
    late: impl Fn() -> bool,
) -> Owned {
    if templates.have_all(live.fs.sole()) {
        if !live.fs.sole().shares_with(base) {
            live.fs.sole_mut().inherit();
        }
    } else {
        let done = own_changed(live, base, at, templates, late);
        if done != Owned::All {
            return done;
        }
    }
    if live.frames.shares_files() {
        live.frames.part_files(live.fs.sole().blocks_shared());
    }
    Owned::All
}

/// [`own_files`] of a cell that has files `templates` do not.
fn own_changed(
    live: &mut Live,
    base: &Fs,
    at: &mut Leaving,
    templates: &mut Templates<'_>,
    late: impl Fn() -> bool,
) -> Owned {
    // Its limit refuses none of what it gets, only the kernel's memory does.
    if live.fs.sole().is_shared() {
        let c = live.fs.sole().own_copies();
        if !image::cell_may_hold(c.bytes, live.frames.copied()) {
            return Owned::NoMemory;
        }
        live.fs.sole_mut().own();
        live.frames.bring(c.names);
    }
    // All blocks fit before one is copied. For a cell with a limit they are
    // set aside.
    if !live.frames.shares_files() && *at == Leaving::default() {
        let blocks = live.fs.sole().blocks_to_copy(templates);
        let holds = match is_limited(live) {
            true => 0,
            false => live.frames.copied() + blocks,
        };
        if blocks > 0 && !image::cell_may_hold(blocks * BLOCK as u64, holds) {
            return Owned::NoMemory;
        }
    }
    while let Some(next) = live.fs.sole().next_shared(at, templates) {
        let own = match next {
            Next::Record => changes::change(live, |l| l.fs.sole_mut().own_record(at)).is_ok(),
            Next::Block(true) => own_block(live, at),
            Next::Block(false) => take_block(live, at),
            Next::More => true,
        };
        if !own {
            return Owned::NoMemory;
        }
        if late() {
            return Owned::Part; // it went on, by one at least
        }
    }
    // What it left to templates, or is public. An end that promotes it may
    // come while this CPU holds memory.
    let bits = memory::beside(|| {
        let bytes = live.fs.sole().held_cost(base);
        let (_aside, counted) = changes::hold_live(&live.frames, bytes, changes::hold_own)?;
        let bits = live.fs.sole_mut().inherit_held(base);
        live.frames.credit(counted);
        Some(bits)
    });
    let Some(bits) = bits else {
        return Owned::NoMemory;
    };
    let names = live.fs.sole_mut().count_inherited(at);
    live.frames.bring(names + bits);
    Owned::All
}

fn is_limited(live: &Live) -> bool {
    live.frames.is_limited()
}

/// Copies the block at `at`, which the cell did not count and does from now
/// on: its limit refuses none of what it gets, only the kernel's memory does.
fn take_block(live: &mut Live, at: &Leaving) -> bool {
    let holds = match is_limited(live) {
        true => 0,
        false => live.frames.counted(),
    };
    if !image::cell_may_hold(BLOCK as u64, holds) {
        return false;
    }
    live.fs.sole_mut().own_block(at);
    live.frames.bring(rhizo_fs::BLOCK_COST);
    true
}

/// Copies the block at `at` out of what is set aside for it, as a write of
/// the cell would.
fn own_block(live: &mut Live, at: &Leaving) -> bool {
    if !live.frames.shares_files() {
        // Counted already. Without a limit it holds what it copies besides.
        let holds = if is_limited(live) {
            0
        } else {
            live.frames.copied() + 1
        };
        if !image::cell_may_hold(BLOCK as u64, holds) {
            return false;
        }
        live.frames.set_copied(holds);
        live.fs.sole_mut().own_block(at);
        return true;
    }
    let aside = loop {
        match live.frames.start_file_copy() {
            Ok(()) => break true,
            Err(true) => core::hint::spin_loop(),
            Err(false) if live.frames.charge(BLOCK as u64) => break false,
            Err(false) => return false,
        }
    };
    let made = live.fs.sole_mut().own_block(at);
    match aside {
        true => live.frames.end_file_copy(made),
        false if !made => live.frames.credit(BLOCK as u64),
        false => {}
    }
    true
}
