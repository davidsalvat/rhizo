//! The account of a crew under what its processes do to the pages they share
//! (design D5 of `add-cell-processes`), for in-kernel tests.

use super::changes::{Adds, change_with, has_room, hold_live, hold_own, take_copy};
use super::fault::{resolve_write, short};
use super::frames::{may_take, may_take_page, sharing};
use super::*;
use rhizo_cell::MMAP_BASE;
use rhizo_cell::quota::{Meter, RESERVE};
use rhizo_hal::PhysicalMemory;

/// Page `page` of a [`lead_with_pages`]: `pages` of 4 KiB, then as many parts
/// of the 2 MiB page before them.
fn shared_page(pages: u64, page: u64) -> u64 {
    match page < pages {
        true => MMAP_BASE + LARGE_PAGE_SIZE + page * FRAME_SIZE,
        false => MMAP_BASE + (page - pages) * 21 * FRAME_SIZE,
    }
}

/// The frame that page `addr` of `pt` maps.
fn frame_at(pt: &PageTable<Format>, addr: u64) -> u64 {
    pt.translate(&DirectMap, addr).expect("mapped").phys & !(FRAME_SIZE - 1)
}

/// Frames `pt` takes: its tables, root included, and its pages.
fn frames_of(pt: &PageTable<Format>) -> u64 {
    let mut frames = pt.lower_half_tables(&DirectMap) as u64;
    pt.for_each_lower_leaf(&DirectMap, &mut |_, _, size, _| {
        frames += size.bytes() / FRAME_SIZE;
    });
    frames
}

/// A lead with a limit of `limit` frames, and its tables: a 2 MiB page, `clean`
/// or writable, and `pages` of 4 KiB after it ([`shared_page`]).
fn lead_with_pages(limit: u64, pages: u64, clean: bool) -> (Meter, PageTable<Format>) {
    let mut lead = Meter::family(Quota::NONE.frames());
    lead.set_limit(limit);
    let frames = &mut cell_frames(&lead);
    let pt = PageTable::<Format>::new(&mut DirectMap, &mut || frames.alloc()).expect("a root");
    let flags = PageFlags::USER | PageFlags::NO_EXECUTE;
    let mut map = |at, size, flags| {
        let page = match size {
            PageSize::Small => frames.alloc(),
            _ => frames.alloc_large(),
        };
        let (page, tables) = (page.expect("a page"), &mut || frames.alloc());
        pt.map(&mut DirectMap, tables, at, page, size, flags)
            .expect("mapped");
    };
    let kind = match clean {
        true => PageFlags::CLEAN,
        false => PageFlags::WRITABLE,
    };
    map(MMAP_BASE, PageSize::Large, flags | kind);
    for page in 0..pages {
        let at = shared_page(pages, page);
        map(at, PageSize::Small, flags | PageFlags::WRITABLE);
    }
    assert!(lead.start_crew());
    let frames = lead.account().expect("a crew's").frames();
    assert_eq!(frames, (frames_of(&pt), limit));
    (lead, pt)
}

/// Design D5 of `add-cell-processes`: processes of a crew fork, write the pages
/// they share and end, 4 KiB ones and parts of a 2 MiB one, in a random order.
/// After every step the crew's account counts exactly the frames gone from the
/// kernel, each reads what it wrote and nobody else's, and the limit holds: what
/// it refuses changes nothing. With no memory left for cells without a limit
/// the crew still takes what its limit has, to the last frame.
///
/// With a small limit the shared 2 MiB page is only ever split; with a large one
/// a process that wrote enough of its parts gets a whole copy.
pub fn a_crew_pays_for_its_copies() {
    let (splits, wholes, refused) = pays_for_copies::<700>(true);
    assert!(splits > 0 && wholes == 0 && refused > 0);
    let (splits, wholes, _) = pays_for_copies::<2_600>(false);
    assert!(splits > 0 && wholes > 0, "{splits} split, {wholes} whole");
}

/// The 2 MiB pages that were split and copied whole, and the steps the limit
/// refused.
fn pays_for_copies<const LIMIT: u64>(clean: bool) -> (u32, u32, u32) {
    const PAGES: u64 = 24;
    let at = |page| shared_page(PAGES, page);
    let mut crew = Vec::with_capacity(6);
    let mut took = Vec::with_capacity(LIMIT as usize);
    let (lead, pt) = lead_with_pages(LIMIT, PAGES, clean);
    let account = lead.account().expect("a crew's");
    let was = memory::free_bytes() + frames_of(&pt) * FRAME_SIZE;
    let gone = || (was - memory::free_bytes()) / FRAME_SIZE;
    let same = |step: &str| assert_eq!(account.frames(), (gone(), LIMIT), "{step}");
    let place = |pt: &PageTable<Format>, page| frame_at(pt, at(page));
    for page in 0..2 * PAGES {
        DirectMap.write_u64(place(&pt, page), 0);
    }
    // Each process: its meter, its tables and what it reads in each page.
    let first = lead.process().expect("a process");
    crew.push((first, pt, [0; 2 * PAGES as usize]));
    let mut random = 0x9e37_79b9_u64;
    let mut below = |n: usize| {
        random = random.wrapping_mul(0x5851_f42d_4c95_7f2d).wrapping_add(1);
        (random >> 33) as usize % n
    };
    let (mut refused, mut ended, mut splits, mut wholes) = (0, 0, 0, 0);
    for step in 1..=4_000 {
        let i = below(crew.len());
        match below(40) {
            0 if crew.len() < 6 => {
                let (meter, pt, reads) = &crew[i];
                let (meter, reads) = (meter.process().expect("a process"), *reads);
                match pt.fork_lower_half(&mut DirectMap, &mut cell_frames(&meter)) {
                    Ok(child) => crew.push((meter, child, reads)),
                    Err(_) => refused += 1,
                }
            }
            1 if crew.len() > 1 => {
                let (meter, pt, _) = crew.swap_remove(i);
                pt.destroy_lower_half(&mut DirectMap, &mut cell_frames(&meter));
                ended += 1;
            }
            _ => {
                let (meter, pt, reads) = &mut crew[i];
                let page = below(reads.len());
                let addr = at(page as u64);
                let t = pt.translate(&DirectMap, addr).expect("mapped");
                if t.flags.is_writable() || resolve_write(pt, &mut CellTlb::new(None), meter, addr)
                {
                    reads[page] = step;
                    DirectMap.write_u64(place(pt, page as u64), step);
                    let is = pt.translate(&DirectMap, addr).expect("mapped").size;
                    splits += u32::from((t.size, is) == (PageSize::Large, PageSize::Small));
                    wholes += u32::from((t.size, is) == (PageSize::Small, PageSize::Large));
                } else {
                    refused += 1;
                }
            }
        }
        same("a step");
        for (_, pt, reads) in &crew {
            let page = below(reads.len());
            let read = DirectMap.read_u64(place(pt, page as u64));
            assert_eq!(read, reads[page], "page {page} after step {step}");
        }
    }
    assert!(ended > 0);
    let (last, others) = crew.split_first().expect("a process");
    for (meter, pt, _) in others {
        pt.destroy_lower_half(&mut DirectMap, &mut cell_frames(meter));
    }
    same("one left");
    let (meter, pt, _) = last;
    let left = LIMIT - account.frames().0;
    // What cells without a limit may take goes; the crew's own does not.
    let mut held = u64::MAX;
    while cells_may_take(FRAME_SIZE) {
        let frame = memory::alloc_for_cell(1).expect("a frame");
        DirectMap.write_u64(frame, held);
        held = frame;
    }
    assert!(!may_take_page(&Meter::new(0, Quota::NONE.frames())));
    assert!(may_take(meter, left * FRAME_SIZE), "{left} left");
    assert!(!may_take(meter, (left + 1) * FRAME_SIZE), "{left} left");
    for _ in 0..left {
        assert!(may_take_page(meter), "{:?}", account.frames());
        took.push(cell_frames(meter).alloc().expect("set aside for it"));
    }
    assert_eq!(cell_frames(meter).metered(), Some((LIMIT, LIMIT)));
    assert_eq!(cell_frames(meter).alloc(), None, "past the limit");
    let told = short(meter).expect("refused");
    let mib = LIMIT as u16 / 256;
    assert_eq!((told.held, told.limit), (mib, mib));
    for frame in took {
        cell_frames(meter).free(frame, PageSize::Small);
    }
    while held != u64::MAX {
        let next = DirectMap.read_u64(held);
        memory::with_frames(|f| f.free_contiguous(held, 1));
        held = next;
    }
    memory::low(); // clears the mark
    let (free, used) = (memory::free_bytes(), account.frames().0);
    pt.destroy_lower_half(&mut DirectMap, &mut cell_frames(meter));
    assert_eq!(account.frames(), (0, LIMIT));
    assert_eq!(memory::free_bytes() - free, used * FRAME_SIZE);
    RESERVE.release(account.end());
    (splits, wholes, refused)
}

/// The same on every CPU at once: processes fork, write what they share and
/// end, each step beside the others' and beside pages and bytes that a process
/// takes with no lock held. The account never passes its limit, each reads
/// what it wrote, and at the end it counts the frames gone and no more. The
/// second time there is room for whole copies of the 2 MiB page.
pub fn a_crew_forks_and_ends_on_every_cpu() {
    let refused = on_every_cpu::<610>(true);
    assert!(refused > 0, "the limit was never reached");
    on_every_cpu::<5_000>(false);
}

/// Returns the steps the limit refused.
fn on_every_cpu<const LIMIT: u64>(clean: bool) -> u64 {
    const PAGES: u64 = 12;
    const ALL: usize = 2 * PAGES as usize;
    type Process = (Meter, PageTable<Format>, [u64; ALL]);
    type Start = [Option<Process>; rhizo_core::smp::MAX_CPUS];
    /// Steps of the processes that start as `arg`'s first one of this CPU;
    /// returns how many the limit refused.
    fn steps<const LIMIT: u64>(arg: u64) -> u64 {
        let cpu = crate::arch::cpu::index();
        // SAFETY: the boot CPU gives each CPU the place of its own number, and
        // waits for all before it looks at them again.
        let first = unsafe { (*(arg as *mut Start).cast::<Option<Process>>().add(cpu)).take() };
        let mut own = [first, None, None];
        let mut pages = [None; 8];
        let account_of = |m: &Meter| m.account().expect("a crew's").frames().0;
        let mut random = 0x9e37_79b9_u64 + cpu as u64;
        let mut below = |n: usize| {
            random = random.wrapping_mul(0x5851_f42d_4c95_7f2d).wrapping_add(1);
            (random >> 33) as usize % n
        };
        let mut refused = 0;
        for step in 1..=4_000_u64 {
            let mark = step << 8 | cpu as u64;
            let (i, free) = (below(3), own.iter().position(Option::is_none));
            let last = own.iter().flatten().count() == 1;
            let Some((meter, pt, reads)) = &mut own[i] else {
                continue;
            };
            assert!(account_of(meter) <= LIMIT, "CPU {cpu}, step {step}");
            match (below(16), free) {
                (0, Some(at)) => {
                    let (new, reads) = (meter.process().expect("a process"), *reads);
                    let frames = &mut cell_frames(&new);
                    let child = sharing(true, || pt.fork_lower_half(&mut DirectMap, frames));
                    match child {
                        Ok(child) => own[at] = Some((new, child, reads)),
                        Err(_) => refused += 1,
                    }
                }
                (1, _) if !last => {
                    let frames = &mut cell_frames(meter);
                    sharing(true, || pt.destroy_lower_half(&mut DirectMap, frames));
                    own[i] = None;
                }
                (2..=5, _) => {
                    let page = &mut pages[below(8)];
                    match page.take() {
                        Some(frame) => cell_frames(meter).free(frame, PageSize::Small),
                        None => *page = cell_frames(meter).alloc(),
                    }
                }
                (6 | 7, _) => {
                    let bytes = 1 + below(3 * FRAME_SIZE as usize) as u64;
                    match meter.charge(bytes) {
                        true => meter.credit(bytes),
                        false => refused += 1,
                    }
                }
                _ => {
                    let page = below(ALL);
                    let addr = shared_page(PAGES, page as u64);
                    assert_eq!(DirectMap.read_u64(frame_at(pt, addr)), reads[page]);
                    let writes = |pt: &PageTable<Format>| {
                        let t = pt.translate(&DirectMap, addr).expect("mapped");
                        t.flags.is_writable()
                            || resolve_write(pt, &mut CellTlb::new(None), meter, addr)
                    };
                    match sharing(true, || writes(pt)) {
                        true => {
                            reads[page] = mark;
                            DirectMap.write_u64(frame_at(pt, addr), mark);
                        }
                        false => refused += 1,
                    }
                }
            }
        }
        let meter = &own.iter().flatten().next().expect("a process").0;
        for frame in pages.into_iter().flatten() {
            cell_frames(meter).free(frame, PageSize::Small);
        }
        for (meter, pt, _) in own.iter().flatten() {
            let frames = &mut cell_frames(meter);
            sharing(true, || pt.destroy_lower_half(&mut DirectMap, frames));
        }
        refused
    }

    let (lead, pt) = lead_with_pages(LIMIT, PAGES, clean);
    let account = lead.account().expect("a crew's");
    let was = memory::free_bytes() + frames_of(&pt) * FRAME_SIZE;
    for page in 0..2 * PAGES {
        DirectMap.write_u64(frame_at(&pt, shared_page(PAGES, page)), 0);
    }
    let cpus = crate::smp::count();
    let mut start: Start = [const { None }; rhizo_core::smp::MAX_CPUS];
    for place in start.iter_mut().take(cpus) {
        let meter = lead.process().expect("a process");
        let child = pt
            .fork_lower_half(&mut DirectMap, &mut cell_frames(&meter))
            .expect("forked");
        *place = Some((meter, child, [0; ALL]));
    }
    let arg = &raw mut start as u64;
    for cpu in 1..cpus {
        crate::smp::post(cpu, steps::<LIMIT>, arg);
    }
    let refused = steps::<LIMIT>(arg) + (1..cpus).map(crate::smp::join).sum::<u64>();
    let gone = (was - memory::free_bytes()) / FRAME_SIZE;
    assert_eq!(account.frames(), (gone, LIMIT), "the processes ended");
    for page in 0..2 * PAGES {
        let read = DirectMap.read_u64(frame_at(&pt, shared_page(PAGES, page)));
        assert_eq!(read, 0, "page {page} of the lead");
    }
    pt.destroy_lower_half(&mut DirectMap, &mut cell_frames(&lead));
    assert_eq!(account.frames(), (0, LIMIT));
    RESERVE.release(account.end());
    refused
}

/// Design D5 of `add-cell-processes`, "only the exchange decides": where the
/// kernel looks at what the crew of cell `id` has left before it takes it,
/// another process takes the last frames in between. The change is then refused
/// and leaves nothing behind, or goes on without them, and the limit holds;
/// alone, the crew gets all of it. The cell has a crew's account meanwhile.
pub fn a_crew_counts_before_it_relies_on_a_look(host: &mut Host, id: u32) {
    const LIMIT: u64 = 40;
    const LEFT: u64 = 6;
    let own_files = host.change_files(id, |l| l.fs.mkdir(None, b"/own"));
    assert_eq!(own_files, Some(Ok(())), "its tables shared with none");
    let checked = host.with_live(id, |live| {
        let mut lead = Meter::family(Quota::NONE.frames());
        lead.set_limit(LIMIT);
        assert!(lead.start_crew() && lead.charge((LIMIT - LEFT) * FRAME_SIZE));
        let other = lead.process().expect("a process");
        let own = core::mem::replace(&mut live.frames, lead);
        // The other takes all but `leaves` frames.
        let takes = |leaves| {
            let more = other.left() - leaves;
            assert!(other.charge(more * FRAME_SIZE));
            more * FRAME_SIZE
        };
        let account = other.account().expect("a crew's");
        let before = memory::RESERVE.frames();
        let as_before = |what: &str| {
            assert_eq!(account.frames(), (LIMIT - LEFT, LIMIT), "{what}");
            assert_eq!(memory::RESERVE.frames(), before, "{what}: set aside");
        };

        // The memory of a copy, of which the limit pays for a part that does
        // not stay counted.
        let copies = rhizo_fs::Copies {
            bytes: 4 * FRAME_SIZE,
            names: FRAME_SIZE,
            list: 3 * FRAME_SIZE,
            ..Default::default()
        };
        let alone = take_copy(live, copies, memory::set_aside);
        assert_eq!(alone, Some((0, 3 * FRAME_SIZE)));
        assert_eq!(account.frames(), (LIMIT - LEFT + 4, LIMIT));
        assert_eq!(memory::RESERVE.frames(), before, "held, as it was promised");
        live.frames.credit(copies.bytes);
        memory::release_aside();
        as_before("a copy");
        let took = core::cell::Cell::new(0);
        let beside = |bytes, own, kept, holds| {
            took.set(takes(2));
            memory::set_aside(bytes, own, kept, holds)
        };
        assert_eq!(take_copy(live, copies, beside), None, "two frames of four");
        other.credit(took.get());
        as_before("a copy refused");

        // An entry of `/run/rhizo`, or any names a cell asked for.
        let dir = &b"/names"[..];
        let bytes = LEFT * FRAME_SIZE;
        assert!(has_room(live, bytes) && !has_room(live, bytes + FRAME_SIZE));
        let late = |_: &Fs| {
            took.set(takes(0));
            Adds::Names(bytes)
        };
        // Whatever else it needs is there: only the count refuses it.
        let made = change_with(live, memory::set_aside, late, |l| {
            l.fs.unasked(|t| t.mkdir(None, dir))
        });
        assert_eq!(made, Err(rhizo_fs::Error::NoMemory));
        assert_eq!(account.frames(), (LIMIT, LIMIT), "past the limit");
        other.credit(took.get());
        as_before("names refused");

        // What a cell holds as it leaves its files to a template.
        let bytes = 4 * FRAME_SIZE;
        for leaves in [LEFT, 1] {
            let looks = core::cell::Cell::new(0);
            took.set(0);
            let hold = |bytes, left| {
                if looks.replace(looks.get() + 1) == 0 {
                    took.set(takes(leaves));
                }
                hold_own(bytes, left)
            };
            let (aside, counted) = hold_live(&live.frames, bytes, hold).expect("there is memory");
            let rest = leaves.saturating_sub(bytes / FRAME_SIZE);
            assert!(!other.charge((rest + 1) * FRAME_SIZE), "what is held");
            assert_eq!(counted, bytes.min(leaves * FRAME_SIZE));
            let (used, limit) = account.frames();
            assert_eq!(used, LIMIT - leaves + counted / FRAME_SIZE);
            // The hold, and what the limit has left beside it.
            let held = before - LEFT + bytes / FRAME_SIZE + limit - used;
            assert_eq!(memory::RESERVE.frames(), held, "{leaves} left");
            live.frames.credit(counted);
            drop(aside);
            other.credit(took.get());
            as_before("a hold");
        }

        let lead = core::mem::replace(&mut live.frames, own);
        lead.credit((LIMIT - LEFT) * FRAME_SIZE);
        assert_eq!(other.end(), 0, "the lead is left");
        drop(other);
        assert_eq!(lead.end(), LIMIT);
        memory::RESERVE.release(LIMIT);
    });
    assert!(checked.is_some(), "live");
}
