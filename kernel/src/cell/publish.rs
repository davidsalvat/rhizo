//! Content shared across domains (design D21 of `add-cell-hierarchy`):
//! templates the host publishes, copies into other domains that share only
//! public objects, and cells that leave their domain.

use super::*;
use rhizo_cap::{Actor, Error as CapError};

/// What the host published, and the memory of dropped templates that other
/// domains may still share.
#[derive(Debug, Default)]
pub(super) struct Published {
    /// Templates published at some time, with the file pages their
    /// publication pins (`None` once withdrawn: copies made before may
    /// still be in other domains).
    templates: Vec<(u32, Option<Vec<rhizo_fs::Page>>)>,
    /// The tables of templates that were published and are dropped, held
    /// until no other cell shares their memory (item 12 of design D12).
    held: Vec<u64>,
    /// Templates with a copy in another domain, published or not.
    copied: Vec<u32>,
    /// What cells share of the files of both kinds, once dropped, held as
    /// long as they do.
    pub(super) files: Vec<rhizo_fs::HeldFiles>,
}

/// Why [`Host::publish`] refused.
#[cfg_attr(
    not(any(feature = "ktest", feature = "control")),
    allow(dead_code, reason = "used by in-kernel tests and the control kernel")
)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refused {
    /// There is no such template.
    NoTemplate,
    /// The cell it was made of may hold a secret (it reached the network
    /// card), and the host did not attest that it holds none (design D22).
    MayHoldSecret,
    /// Forks of its cell share its pages, and memory cannot hold copies.
    NoMemory,
}

/// A copy of `pt`'s user half that shares only the frames `public` names
/// (design D21 of `add-cell-hierarchy`), its frames counted by `meter`;
/// `None` if they do not fit it or memory.
fn full_copy(
    pt: &PageTable<Format>,
    meter: &Meter,
    public: &mut impl FnMut(u64) -> bool,
) -> Option<PageTable<Format>> {
    #[cfg(feature = "ktest")]
    COPIES_LEFT
        .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_sub(1))
        .ok()?;
    let copy = pt.copy_lower_half(&mut DirectMap, &mut cell_frames(meter), public);
    #[cfg(feature = "ktest")]
    COPIED.fetch_add(meter.used(), Ordering::Relaxed);
    copy.ok()
}

/// Frames that private copies took.
#[cfg(feature = "ktest")]
pub static COPIED: AtomicU64 = AtomicU64::new(0);

/// Cells whose private copies are made before one is refused.
#[cfg(feature = "ktest")]
pub static COPIES_LEFT: AtomicU64 = AtomicU64::new(u64::MAX);

impl Host {
    /// Publishes template `id` (spec `control-plane`, publishing
    /// templates): its copies may then go into any domain sharing its
    /// frames, its files are public, and the pages of their executables
    /// and libraries are loaded now and kept until it is withdrawn and
    /// unmapped (design D21). Refused for a template whose cell reached the
    /// network card, unless the host attests (`attested`) that it holds no
    /// secret (design D22). Publishing it again changes nothing.
    #[cfg_attr(
        not(any(feature = "ktest", feature = "control")),
        allow(dead_code, reason = "used by in-kernel tests and the control kernel")
    )]
    pub fn publish(&mut self, id: u32, attested: bool) -> Result<(), Refused> {
        match self.may_publish(id, attested) {
            None => return Err(Refused::NoTemplate),
            Some(false) => return Err(Refused::MayHoldSecret),
            Some(true) => {}
        }
        if self.is_published(id) {
            return Ok(());
        }
        // Its pages go to other domains, which no family reaches into.
        if self.aside_family(id).is_some() && !self.unshare(id, Needs::Open) {
            return Err(Refused::NoMemory);
        }
        let Some((_, fs, _)) = self.templates.iter_mut().find(|(c, ..)| c.id == id) else {
            return Err(Refused::NoTemplate);
        };
        let pinned = publish_files(fs);
        let templates = &mut self.published.templates;
        match templates.iter_mut().find(|(t, _)| *t == id) {
            Some((_, pages)) => *pages = Some(pinned), // withdrawn before
            None => templates.push((id, Some(pinned))),
        }
        Ok(())
    }

    /// Withdraws template `id` (spec `control-plane`): later copies outside
    /// its domain are full copies, and its public pages go once unmapped;
    /// copies made before keep sharing, and its memory stays until the
    /// last of them ends. Returns whether it was published.
    #[cfg_attr(
        not(any(feature = "ktest", feature = "control")),
        allow(dead_code, reason = "used by in-kernel tests and the control kernel")
    )]
    pub fn withdraw(&mut self, id: u32) -> bool {
        let found = self.published.templates.iter_mut().find(|(t, _)| *t == id);
        match found.and_then(|(_, pages)| pages.take()) {
            Some(pages) => {
                withdraw_pages(&pages);
                true
            }
            None => false,
        }
    }

    /// Whether template `id` is published now.
    pub(super) fn is_published(&self, id: u32) -> bool {
        let found = self.published.templates.iter().find(|(t, _)| *t == id);
        found.is_some_and(|(_, pages)| pages.is_some())
    }

    /// The memory of template `id`, whose tables are at `root`, goes: at
    /// once, unless it was ever published and another cell still shares
    /// it, which then keeps it until none does (item 12 of design D12: no
    /// copy in one domain is ever the sole owner of a frame another domain
    /// shared, so no copy's write cost tells another copy's end).
    /// `meter` counts it, of a template that has something set aside.
    /// Returns whether its files stay as those pages do: also if a copy of it
    /// went to another domain, whose pages are its own.
    pub(super) fn end_template_memory(
        &mut self,
        id: u32,
        root: u64,
        meter: Option<&Meter>,
    ) -> bool {
        self.withdraw(id);
        let pt = PageTable::<Format>::from_root(root);
        let copied = self.published.copied.iter().position(|&t| t == id);
        copied.map(|at| self.published.copied.swap_remove(at));
        let published = self.published.templates.iter().position(|(t, _)| *t == id);
        if let Some(at) = published {
            self.published.templates.swap_remove(at);
            if still_shared(&pt, &mut cached_frames()) {
                self.published.held.push(root);
                return true;
            }
        }
        match meter {
            Some(m) => sharing(true, || {
                space::destroy(pt, &mut DirectMap, &mut cell_frames(m))
            }),
            None => destroy_shared(pt),
        }
        copied.or(published).is_some()
    }

    /// Cells left `domain` for another: each may be a copy of any template
    /// there, or that template. One that left before was marked then.
    pub(super) fn cells_left(&mut self, domain: u32) {
        for i in 0..self.templates.len() {
            let template = &self.templates[i].0;
            if template.domain == domain {
                self.copied_out(template.id);
            }
        }
    }

    /// A copy of template `id` is in another domain.
    pub(super) fn copied_out(&mut self, id: u32) {
        if !self.published.copied.contains(&id) {
            self.published.copied.push(id);
        }
    }

    /// Frees the memory and the files of the dropped templates held that no
    /// cell shares any more: called whenever cells end.
    pub(super) fn release_held(&mut self) {
        self.release_held_files();
        if self.published.held.is_empty() {
            return;
        }
        let mut cached = cached_frames();
        self.published.held.retain(|&root| {
            let pt = PageTable::<Format>::from_root(root);
            let held = still_shared(&pt, &mut cached);
            if !held {
                destroy_shared(pt);
            }
            held
        });
    }

    /// [`release_held`](Self::release_held) of the files alone.
    pub(super) fn release_held_files(&mut self) {
        self.published.files.retain_mut(|f| f.are_shared());
    }

    /// Frees every held template's memory, whatever still shares it (the
    /// host goes).
    pub(super) fn drop_held(&mut self) {
        for root in core::mem::take(&mut self.published.held) {
            let pt = PageTable::<Format>::from_root(root);
            destroy_shared(pt);
        }
    }

    /// Gives cell `id` (live or a template) private copies of every page it
    /// shares, public objects' excepted, before it leaves its domain
    /// (design D21): it then shares nothing with its old domain. `false`,
    /// changing nothing, if its memory quota or the machine cannot hold
    /// them. A suspended cell's snapshot moves when it is resumed.
    pub(super) fn unshare(&mut self, id: u32, whose: Needs) -> bool {
        self.unshare_all(&mut [id], whose, |_| Ok(())).is_ok()
    }

    /// Gives every cell of `id`'s subtree private copies of the pages it
    /// shares, and then of its files (change `copy-files-on-move`), before the
    /// subtree moves into another domain (design D21), at the cost
    /// of `by`, who asked. Refused before anything is copied if one of them,
    /// or memory, cannot hold the pages, or if `ready` refuses (design D6 of
    /// `count-inherited-memory`). `ready` is asked only if there are pages to
    /// copy: files alone are copied before the caller asks it. Files that do
    /// not fit refuse it too, with what was copied by then left as it is.
    pub(super) fn unshare_subtree(
        &mut self,
        id: u32,
        by: Actor,
        ready: impl FnOnce(&mut Self) -> Result<(), CapError>,
    ) -> Result<(), CapError> {
        let mut cells = self.tree.get().subtree(id)?;
        let whose = self.needs_of(by);
        self.at_cost_of(by, |h| {
            h.unshare_all(&mut cells, whose, ready)?;
            let cells = h.tree.get().subtree(id)?;
            let own = cells.iter().all(|&id| h.own_all_files(id));
            own.then_some(()).ok_or(CapError::NoMemory)
        })
    }

    /// [`unshare_subtree`](Self::unshare_subtree) of `cells`, whose list it
    /// uses up; `whose` as in [`frame_list`]. Those copied before a refusal
    /// stay so.
    fn unshare_all(
        &mut self,
        cells: &mut [u32],
        whose: Needs,
        ready: impl FnOnce(&mut Self) -> Result<(), CapError>,
    ) -> Result<(), CapError> {
        let mut public = self.public_frames(whose).ok_or(CapError::NoMemory)?;
        // Cells with a limit come first: what one copies into comes back with
        // its old pages, for the next. The rest is taken for good.
        let (mut limited, mut copies) = (0, 0);
        let (mut most, mut total) = (0, 0);
        for i in 0..cells.len() {
            let id = cells[i];
            let Some((more, comes_back)) = self.copy_needs(id, &mut public)? else {
                continue;
            };
            cells[copies] = id;
            if comes_back {
                cells.swap(limited, copies);
                limited += 1;
                most = more.max(most);
            } else {
                total += more;
            }
            copies += 1;
        }
        if copies == 0 {
            return Ok(());
        }
        let mut aside = CopyRoom::default();
        // Without room for the rest, only its own turn tells whether it still
        // shares: not if it shared with the cells before it alone.
        if !aside.up_to(most.max(total), fit) && !aside.up_to(most, fit) {
            return Err(CapError::NoMemory);
        }
        ready(self)?;
        for &cell in &cells[..copies] {
            if !self.copy_shared(cell, &mut aside, &mut public) {
                return Err(CapError::NoMemory);
            }
        }
        Ok(())
    }

    /// The frames to set aside for private copies of what cell `id` shares,
    /// besides those its limit has, and whether as many come back with its old
    /// pages; `None` if it shares nothing. Refused if its limit cannot hold
    /// them, or memory its page tables.
    fn copy_needs(
        &mut self,
        id: u32,
        public: &mut impl FnMut(u64) -> bool,
    ) -> Result<Option<(u64, bool)>, CapError> {
        if let Some((cell, ..)) = self.templates.iter().find(|(c, ..)| c.id == id) {
            let (shared, need, tables) = needs(cell.root, true, public);
            let Some(meter) = self.aside_family(id) else {
                return Ok(shared.then_some((need, false)));
            };
            let own = meter.room_for(need, tables).ok_or(CapError::NoMemory)?;
            return Ok(Some((need - own, limited(meter))));
        }
        let Some((mut live, wake)) = self.take_cell(id) else {
            // Suspended, or gone; or parked, and memory cannot hold its tables.
            return match self.with_live(id, |_| ()) {
                Some(()) => Err(CapError::NoMemory),
                None => Ok(None),
            };
        };
        let need = live_needs(&mut live, public);
        let comes_back = limited(&live.frames);
        self.requeue(live, wake);
        let need = need.ok_or(CapError::NoMemory)?;
        Ok(need.map(|(all, own)| (all - own, comes_back)))
    }

    /// Private copies of what cell `id` shares, out of `aside`; `false`,
    /// changing nothing, if it needs more by now than there is.
    fn copy_shared(
        &mut self,
        id: u32,
        aside: &mut CopyRoom,
        public: &mut impl FnMut(u64) -> bool,
    ) -> bool {
        if let Some((cell, ..)) = self.templates.iter_mut().find(|(c, ..)| c.id == id) {
            let old = PageTable::<Format>::from_root(cell.root);
            let (shared, need, tables) = needs(cell.root, true, public);
            let copy = |used: &Meter| sharing(true, || full_copy(&old, used, public));
            let held = self.held_aside.iter_mut().map(|h| (h.0, &mut h.1));
            if let Some((_, meter)) = held.into_iter().find(|h| h.0 == id && h.1.is_family()) {
                let Some(own) = meter.room_for(need, tables) else {
                    return false;
                };
                return aside.up_to(need - own, fit)
                    && aside.replace(meter, (need, own), copy, |new, meter| {
                        let old = PageTable::<Format>::from_root(cell.root);
                        cell.root = new.root();
                        leave_family(old, meter);
                    });
            }
            if !shared {
                return true; // those it shared with have their own by now
            }
            if !aside.up_to(need, fit) {
                return false;
            }
            let Some((new, _)) = aside.copy(need, copy) else {
                return false;
            };
            cell.root = new.root();
            destroy_shared(old);
            return true;
        }
        let Some((mut live, wake)) = self.take_cell(id) else {
            return self.with_live(id, |_| ()).is_none(); // gone
        };
        let done = unshare_live(&mut live, aside, public);
        self.requeue(live, wake);
        done
    }

    /// Tells whether a frame is of a public object (design D21), as they
    /// are now: those [`public_frames`] names, and every page of a template
    /// published now. `None` without room for their list, `whose` as in
    /// [`frame_list`].
    pub(super) fn public_frames(&self, whose: Needs) -> Option<impl FnMut(u64) -> bool + use<>> {
        self.published_frames(whose)
            .map(|list| public_frames(Some(list)))
    }

    /// What a list that `by` asks for may come from.
    pub(super) fn needs_of(&self, by: Actor) -> Needs {
        match by {
            Actor::Cell(by) if self.is_limited(by) => Needs::Limited,
            _ => Needs::Open,
        }
    }

    /// Whether `child`, a copy of template `template` that has not run, maps
    /// public pages only (design D6 of `count-inherited-memory`, which lists
    /// what could change that): the template is published now, and nothing
    /// was wiped in the copy.
    fn maps_public_only(&self, child: &Live, template: u32) -> bool {
        let only = self.is_published(template) && child.demand.wx.wiped().is_empty();
        #[cfg(feature = "ktest")]
        assert!(
            !only
                || self.public_frames(Needs::Limited).is_none_or(|mut public| {
                    needs(child.cell.root, true, &mut |_| true)
                        == needs(child.cell.root, true, &mut public)
                }),
            "a page of a published template's copy is not public"
        );
        only
    }

    /// [`public_frames`](Self::public_frames) for private copies of what
    /// `child` maps, a copy of template `template` that has not run: none is
    /// looked up if it [maps public pages only](Self::maps_public_only).
    /// `None` without room for their list.
    pub(super) fn public_frames_for(
        &self,
        child: &Live,
        template: u32,
        whose: Needs,
    ) -> Option<impl FnMut(u64) -> bool + use<>> {
        let list = match self.maps_public_only(child, template) {
            true => None,
            false => Some(self.published_frames(whose)?),
        };
        Some(public_frames(list))
    }

    /// The pages of every template published now, and the read-only ones of the
    /// executables kept loaded.
    fn published_frames(&self, whose: Needs) -> Option<Vec<u64>> {
        frame_list(whose, |mut f| {
            for (cell, ..) in &self.templates {
                if self.is_published(cell.id) {
                    PageTable::<Format>::from_root(cell.root)
                        .for_each_lower_leaf(&DirectMap, &mut |_, phys, _, _| f(phys));
                }
            }
            each_image_frame(&mut f);
        })
    }
}

fn limited(meter: &Meter) -> bool {
    meter.is_limited()
}

/// Whether cells may take `frames` more, which are then set aside.
fn fit(frames: u64) -> bool {
    admit(frames * FRAME_SIZE)
}

/// Whether another cell may reach what private copies of the pages at `root`
/// would copy, the most frames these take, and how many of them are tables that
/// its 2 MiB pages may not need, under [`SHARING`] if `locked`.
fn needs(root: u64, locked: bool, public: &mut impl FnMut(u64) -> bool) -> (bool, u64, u64) {
    let pt = PageTable::<Format>::from_root(root);
    sharing(locked, || pt.copy_needs(&DirectMap, &KernelFrames, public))
}

/// The frames private copies of what `live` shares take at most, and how many
/// of them its limit has set aside; `Some(None)` if it shares nothing, `None`
/// if its limit cannot hold them. Its pages still in a snapshot are restored
/// first.
fn live_needs(live: &mut Live, public: &mut impl FnMut(u64) -> bool) -> Option<Option<(u64, u64)>> {
    let pt = PageTable::<Format>::from_root(live.cell.root);
    if let Some(lazy) = live.demand.lazy.as_mut()
        && !lazy.finish(&pt, &live.frames)
    {
        return None;
    }
    live.demand.lazy = None;
    let (shared, need, tables) = needs(live.cell.root, live.shares, public);
    if !shared {
        return Some(None);
    }
    Some(Some((need, live.frames.room_for(need, tables)?)))
}

/// [`Host::unshare`] for `live`, out of the scheduler (taken, or not yet
/// run): private copies of every page it shares that `public` does not
/// name, out of `aside` and of what its limit leaves. `false`, changing
/// nothing, if its memory quota or the machine cannot hold them.
pub(super) fn unshare_live(
    live: &mut Live,
    aside: &mut CopyRoom,
    public: &mut impl FnMut(u64) -> bool,
) -> bool {
    let Some(need) = live_needs(live, public) else {
        return false;
    };
    let Some((need, own)) = need else {
        return true;
    };
    if !aside.up_to(need - own, fit) {
        return false;
    }
    let old = PageTable::<Format>::from_root(live.cell.root);
    let shares = live.shares;
    let mut keeps = false;
    let public = &mut |phys| {
        let public = public(phys);
        keeps |= public;
        public
    };
    let copy = |used: &Meter| sharing(shares, || full_copy(&old, used, public));
    let done = aside.replace(&mut live.frames, (need, own), copy, |new, meter| {
        live.cell.root = new.root();
        // Its old translations go before its old frames do.
        user::flush_user(live.cell.root, live.tag);
        live.clean = flushed_by_kernel_on(crate::arch::cpu::index());
        #[cfg(feature = "ktest")]
        held_by(crate::arch::cpu::index(), live.tag, live.cell.id);
        let old = PageTable::<Format>::from_root(old.root());
        match meter.is_family() {
            true => leave_family(old, meter),
            false => sharing(shares, || {
                space::destroy(old, &mut DirectMap, &mut KernelFrames)
            }),
        }
    });
    live.shares &= !done;
    live.shares_public |= done && keeps;
    done
}

/// Gives back `old`, the tables of a cell that has private copies now, by its
/// `meter`, which then is of no family (design D6 of
/// `count-inherited-memory`).
fn leave_family(old: PageTable<Format>, meter: &mut Meter) {
    sharing(true, || {
        space::destroy(old, &mut DirectMap, &mut cell_frames(meter))
    });
    meter.leave_family();
}

/// Whether another cell may still reach a page of `pt` that no cache of
/// the kernel holds (a page a cache holds never tells a cell another's
/// end).
fn still_shared(pt: &PageTable<Format>, cached: &mut impl FnMut(u64) -> bool) -> bool {
    sharing(true, || pt.shares(&DirectMap, &KernelFrames, cached))
}

/// Tells whether a cache of the kernel holds a frame. Without room for their
/// list it tells of none, and a template is held until another cell ends.
fn cached_frames() -> impl FnMut(u64) -> bool {
    let list = frame_list(Needs::Limited, |mut f| each_image_frame(&mut f));
    public_frames(Some(list.unwrap_or_default()))
}

/// Frees `pt`, whose tables and pages other cells may share.
fn destroy_shared(pt: PageTable<Format>) {
    sharing(true, || {
        space::destroy(pt, &mut DirectMap, &mut KernelFrames)
    });
}
