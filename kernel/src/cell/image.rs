//! Executables kept loaded (change `add-image-cache`): the page tables
//! of each loaded image, copied for every cell spawned from it.

use super::*;

/// Executables kept loaded (design D3 of `add-image-cache`).
const KEPT_IMAGES: usize = 4;

/// Executables loaded once and copied by every later spawn of them (spec
/// `cells`, design D1 of `add-image-cache`): each a hierarchy holding only
/// its segments, never run, whose tables and pages are only read once it is
/// here. Its frames are the kernel's, taken like a cell's (never from the
/// reserve) and given back before any cell is refused memory (D4), but
/// for those [`spare`] keeps.
static IMAGES: Global<Images<KEPT_IMAGES>> = Global::new(Images::new());

/// Whether the image kept at `root` may go: not while cells map more of it
/// than its end would free (design D1 of `keep-mapped-images`). They would
/// go on holding those pages, which would no longer be public: a cell of it
/// that changes domain would then need a copy of them.
fn spare(root: u64) -> bool {
    surplus(root) == 0
}

/// Frames of the image kept at `root` that cells map beyond those its end
/// would free.
fn surplus(root: u64) -> u64 {
    let pt = PageTable::<Format>::from_root(root);
    // One lock for the whole walk, which counts every page.
    let (shared, own) =
        SHARED.with(|refs| pt.shared_and_own(&DirectMap, |phys, size| refs.is_shared(phys, size)));
    shared.saturating_sub(own) / FRAME_SIZE
}

/// What `Refs::dropped` must reach before an image that [`drop_spare`] left
/// can be [`spare`]: 0 once an image was added. Only used under the
/// [`IMAGES`] lock.
static NEXT_LOOK: AtomicU64 = AtomicU64::new(0);

/// Drops the [`spare`] images. A cell that lets go of a page takes it from
/// what cells map and adds it to what the image's end would free, so an
/// image with a surplus of `n` frames is not spare before `n / 2` were let
/// go: until then nothing is walked, and a cell whose allocations fail in a
/// loop costs no walk each (design D3 of `keep-mapped-images`).
fn drop_spare(images: &mut Images<KEPT_IMAGES>) {
    let dropped = SHARED.with(|refs| refs.dropped);
    if dropped < NEXT_LOOK.load(Ordering::Relaxed) {
        return;
    }
    let mut least = u64::MAX;
    images.take_spare(
        |root| {
            let surplus = surplus(root);
            if surplus > 0 {
                least = least.min(surplus);
            }
            surplus == 0
        },
        |root| {
            space::destroy(
                PageTable::<Format>::from_root(root),
                &mut DirectMap,
                &mut ImageFrames,
            );
        },
    );
    NEXT_LOOK.store(dropped.saturating_add(least.div_ceil(2)), Ordering::Relaxed);
}

/// Drops every [`spare`] image kept loaded and every file page kept whose
/// dropping frees memory (design D3 of `close-cross-cell-leaks`). Pages
/// that cells map stay kept. Whoever is short of memory tries again after
/// it, whatever it dropped: another CPU may have dropped it all while this
/// one waited for the locks.
#[cfg_attr(
    not(feature = "ktest"),
    allow(dead_code, reason = "also used by in-kernel tests")
)]
pub fn drop_images() {
    IMAGES.with(drop_spare);
    PAGES.with(|pages| pages.trim(&mut ImageFrames));
}

/// Whether CPU 1 gets a frame from [`KernelFrames`] when its first try
/// finds none and this CPU, which holds the lock of what is kept loaded as
/// one that drops it does, frees `spare` before CPU 1 can look for more.
/// Called with no frame free but `spare`, and nothing left to drop.
#[cfg(feature = "ktest")]
pub fn takes_what_another_cpu_drops(spare: u64) -> bool {
    fn take(_: u64) -> u64 {
        KernelFrames.alloc().unwrap_or(0)
    }
    IMAGES.with(|_| {
        memory::LOW.store(false, Ordering::Relaxed);
        crate::smp::post(1, take, 0);
        // Set by the try that finds none, with the allocator's lock held.
        while !memory::LOW.load(Ordering::Relaxed) {
            core::hint::spin_loop();
        }
        KernelFrames.free(spare, PageSize::Small);
    });
    let taken = crate::smp::join(1);
    if taken != 0 {
        KernelFrames.free(taken, PageSize::Small);
    }
    taken != 0
}

/// The executables kept loaded, in order of use, the most recent last.
#[cfg(feature = "ktest")]
pub fn kept_images() -> Vec<rhizo_cell::images::Key> {
    IMAGES.with(|images| images.keys().collect())
}

#[cfg(feature = "ktest")]
impl super::Host {
    /// What memory holds at `at` of cell `id`, past the CPU's translations;
    /// with `flush`, they are dropped before it runs again.
    pub fn look(&mut self, id: u32, at: &[u64], flush: bool) {
        #[cfg(target_arch = "x86_64")]
        shout(format_args!(
            "look entered with {:x?}",
            crate::arch::cpu::last_user_cr3()
        ));
        for other in id.saturating_sub(12)..id + 40 {
            if let Some((root, tag, clean)) =
                self.with_live(other, |l| (l.cell.root, l.tag, l.clean))
            {
                shout(format_args!(
                    "look live {other}: root={root:#x} tag={tag} clean={clean:#x}"
                ));
            }
        }
        let said = self.with_live(id, |live| {
            let pt = PageTable::<Format>::from_root(live.cell.root);
            let mut out = alloc::format!(
                "look cell={id} root={:#x} tag={} clean={:#x}",
                live.cell.root,
                live.tag,
                live.clean
            );
            out += &alloc::format!(
                " now={} reports={} blocks={} last={:x?}",
                super::now_ns(),
                crate::balloon::REPORTS.load(core::sync::atomic::Ordering::Relaxed),
                crate::balloon::reported(),
                crate::balloon::LAST
            );
            for t in live.cell.threads.iter() {
                out += &alloc::format!(
                    " tid={} wait={:?} done={} pc={:#x} gpr={:x?}",
                    t.tid,
                    t.wait,
                    t.done,
                    t.regs.pc,
                    t.regs.gpr
                );
            }
            #[cfg(target_arch = "x86_64")]
            {
                use core::sync::atomic::Ordering::Relaxed;
                if let Some([now, before]) = user::HELD_BY.get(live.tag as usize) {
                    out += &alloc::format!(
                        " tag_held_by={:#x} before={:#x}",
                        now.load(Relaxed),
                        before.load(Relaxed)
                    );
                }
                if flush {
                    let n = user::SWITCHED.load(Relaxed);
                    out += &alloc::format!(" switches={n}:");
                    for i in n.saturating_sub(256)..n {
                        let s = user::SWITCHES[i as usize % 256].load(Relaxed);
                        let kind = if s >> 62 & 1 == 1 { 'F' } else { 'k' };
                        out += &alloc::format!(" {:x}{kind}", s & !(1 << 62));
                    }
                }
            }
            for &at in at {
                let mut wrong = 0;
                let mut first = None;
                for i in 0..512 {
                    let virt = at + i * 8;
                    let Some(t) = pt.translate(&DirectMap, virt) else {
                        out += &alloc::format!(" unmapped {virt:#x}");
                        break;
                    };
                    let mut word = [0; 8];
                    rhizo_hal::PhysicalMemory::read_bytes(&DirectMap, t.phys, &mut word);
                    let word = u64::from_le_bytes(word);
                    if i == 0 || virt % FRAME_SIZE == 0 {
                        let used = memory::with_frames(|f| f.is_allocated(t.phys));
                        out += &alloc::format!(
                            " {virt:#x}->{:#x} {:?} used={used:?}",
                            t.phys,
                            t.flags
                        );
                    }
                    if word != 0 {
                        wrong += 1;
                        first = first.or(Some((i * 8, word)));
                    }
                }
                out += &alloc::format!(" words_not_zero={wrong} first={first:x?};");
            }
            // Every page of its program and stack: what it sees from this
            // CPU against what memory holds.
            #[cfg(target_arch = "x86_64")]
            {
                out += &alloc::format!(
                    " cpu={} cpus={:#x} calls={}",
                    crate::arch::cpu::index(),
                    live.cpus,
                    user::CALLS[id as usize % 64].load(core::sync::atomic::Ordering::Relaxed)
                );
                let mut seen = alloc::vec![0u8; FRAME_SIZE as usize];
                let mut held = alloc::vec![0u8; FRAME_SIZE as usize];
                // As they are, then the tag flushed, then everything.
                use rhizo_hal::PhysicalMemory;
                use user::Drops;
                // As they are, then with more and more dropped.
                for pass in ["kept", "page", "tag", "all"] {
                    let drops = match pass {
                        "page" => Drops::Page,
                        "tag" => Drops::Tag,
                        _ => Drops::Nothing,
                    };
                    if pass == "all" {
                        crate::arch::cpu::flush_all();
                    }
                    let (mut pages, mut differ) = (0, 0);
                    let ranges = [0x20_0000..0x22_0000, 0x7fff_fffd_f000..0x7fff_ffff_f000u64];
                    for virt in ranges.into_iter().flat_map(|r| r.step_by(4096)) {
                        let Some(t) = pt.translate(&DirectMap, virt) else {
                            continue;
                        };
                        pages += 1;
                        let (root, tag) = (live.cell.root, live.tag);
                        user::as_cell(root, tag, drops, virt, &mut seen, None);
                        DirectMap.read_bytes(t.phys, &mut held);
                        if let Some(i) = seen.iter().zip(&held).position(|(a, b)| a != b) {
                            differ += 1;
                            let i = i & !15;
                            shout(format_args!(
                                "look {pass} DIFFERS {virt:#x}->{:#x} at {i:#x}: sees {:x?} holds {:x?}",
                                t.phys,
                                &seen[i..i + 16],
                                &held[i..i + 16]
                            ));
                            find(&seen, "the page it sees");
                            if pass == "kept" && t.flags.is_writable() {
                                let mark = *b"rhizo-mark-page!";
                                user::as_cell(root, tag, drops, virt, &mut seen, Some(mark));
                                user::as_cell(root, tag, drops, virt, &mut seen, None);
                                shout(format_args!("look marked: sees {:x?}", &seen[..16]));
                                find(&seen, "the page marked");
                            }
                        }
                        if pass == "kept" {
                            out += &alloc::format!(" [{virt:#x} {:#x}]", t.phys);
                        }
                    }
                    out += &alloc::format!(" {pass}: pages={pages} differ={differ};");
                }
            }
            // The top of its stack: its arguments.
            let top = 0x7fff_ffff_e000;
            if let Some(t) = pt.translate(&DirectMap, top) {
                let mut words = [0; 256];
                rhizo_hal::PhysicalMemory::read_bytes(&DirectMap, t.phys + 4096 - 256, &mut words);
                let shown: alloc::string::String = words
                    .iter()
                    .map(|&b| if b.is_ascii_graphic() { b as char } else { '.' })
                    .collect();
                out += &alloc::format!(" stack {top:#x}->{:#x} {shown}", t.phys);
            }
            if flush {
                live.clean = 0;
            }
            out
        });
        crate::cell::shout(format_args!("{}", said.unwrap_or_default()));
    }
}

/// Prints which frames hold the bytes of `page`.
#[cfg(all(feature = "ktest", target_arch = "x86_64"))]
fn find(page: &[u8], what: &str) {
    let mut found = 0;
    let mut held = alloc::vec![0u8; FRAME_SIZE as usize];
    for at in (0x10_0000..180 << 20).step_by(4096) {
        rhizo_hal::PhysicalMemory::read_bytes(&DirectMap, at, &mut held);
        if held == page {
            let used = memory::with_frames(|f| f.is_allocated(at));
            shout(format_args!("look {what} is {at:#x} used={used:?}"));
            found += 1;
        }
    }
    shout(format_args!("look {what}: {found} frames"));
}

/// The frames of the stack of each cell looked at so, to tell whose a
/// frame was.
#[cfg(feature = "ktest")]
impl super::Host {
    pub fn stack_frames(&mut self, id: u32) -> alloc::string::String {
        self.with_live(id, |live| {
            let pt = PageTable::<Format>::from_root(live.cell.root);
            let mut out = alloc::format!("cell {id} root {:#x} tag {}:", live.cell.root, live.tag);
            for virt in (0x7fff_fffd_f000..0x7fff_ffff_f000u64).step_by(4096) {
                if let Some(t) = pt.translate(&DirectMap, virt) {
                    out += &alloc::format!(" {virt:x}={:x}", t.phys);
                }
            }
            out
        })
        .unwrap_or_default()
    }
}

/// Prints a line on the console.
#[cfg(feature = "ktest")]
pub fn shout(line: core::fmt::Arguments<'_>) {
    use rhizo_hal::Console;
    crate::arch::console::BootConsole.write_bytes(alloc::format!("{line}\n").as_bytes());
}

/// Panics if a read-only page of an executable kept loaded is not in use,
/// or does not hold its file's bytes.
#[cfg(feature = "ktest")]
pub fn check_kept_images(when: &str) {
    let mut wrong = None;
    IMAGES.with(|images| {
        for (key, root) in images.keys().zip(images.roots()) {
            // SAFETY: a key is the address and length of a `'static` image.
            let data = unsafe { core::slice::from_raw_parts(key.0 as *const u8, key.1 as usize) };
            let Ok(image) = Image::parse(data, user::MACHINE) else {
                continue;
            };
            let pt = PageTable::<Format>::from_root(root);
            for s in image.segments().filter(|s| !s.flags.is_writable()) {
                let mut at = 0;
                while at < s.file_size {
                    let virt = s.vaddr + at;
                    let n = (FRAME_SIZE - virt % FRAME_SIZE).min(s.file_size - at);
                    let file = &data[(s.file_offset + at) as usize..][..n as usize];
                    let mut page = [0; FRAME_SIZE as usize];
                    let page = &mut page[..n as usize];
                    let t = pt.translate(&DirectMap, virt);
                    let phys = t.map_or(0, |t| t.phys);
                    if phys != 0 {
                        rhizo_hal::PhysicalMemory::read_bytes(&DirectMap, phys, page);
                    }
                    let used = memory::with_frames(|f| f.is_allocated(phys)) == Some(true);
                    if !used || page != file {
                        let i = page.iter().zip(file).position(|(a, b)| a != b);
                        wrong = wrong.or(Some((key, virt, phys, used, i)));
                    }
                    at += n;
                }
            }
        }
    });
    if let Some((key, virt, phys, used, i)) = wrong {
        panic!(
            "{when}: image {key:x?} at {virt:#x}, frame {phys:#x}, in use {used}, wrong from {i:?}"
        );
    }
}

/// The read-only pages of the executables kept loaded, sorted: frames of
/// public objects, which copies into other domains share (design D21 of
/// `add-cell-hierarchy`). Gathered on demand, by the rare operations that
/// need them.
pub(super) fn image_frames() -> Vec<u64> {
    let mut frames = Vec::new();
    IMAGES.with(|images| {
        for root in images.roots() {
            PageTable::<Format>::from_root(root).for_each_lower_leaf(
                &DirectMap,
                &mut |_, phys, _, flags| {
                    if !flags.is_writable() && !flags.contains(PageFlags::COPY_ON_WRITE) {
                        frames.push(phys);
                    }
                },
            );
        }
    });
    frames.sort_unstable();
    frames
}

/// Sets memory aside for a copy a cell is about to make, dropping the images
/// kept loaded if that is what it takes ([`memory::set_aside`]).
pub(super) fn set_aside(bytes: u64, counted: u64, holds: u64) -> bool {
    memory::set_aside(bytes, counted, holds) || {
        drop_images();
        memory::after_report(|| memory::set_aside(bytes, counted, holds).then_some(())).is_some()
    }
}

/// Whether cells may take `bytes` more, dropping the images kept loaded if
/// that is what it takes (design D4 of `add-image-cache`). Not inlined:
/// its callers keep the shape they had before the wait for a report.
#[inline(never)]
pub(crate) fn cells_may_take(bytes: u64) -> bool {
    cell_may_hold(bytes, 0)
}

/// [`cells_may_take`], for a cell without a memory limit that would then
/// hold `holds` frames (design D2 of `finite-default-limits`).
#[inline(never)]
pub(crate) fn cell_may_hold(bytes: u64, holds: u64) -> bool {
    memory::cell_may_hold(bytes, holds) || {
        drop_images();
        memory::after_report(|| memory::cell_may_hold(bytes, holds).then_some(())).is_some()
    }
}

/// A space of its own holding the segments of the executable `data`, parsed
/// as `image` (design D2 of `add-image-cache`): a copy of the space kept
/// for it, loaded first if it is not kept yet.
pub(super) fn image_space(
    data: &'static [u8],
    image: &Image,
) -> Result<PageTable<Format>, ElfError> {
    let key = (data.as_ptr() as u64, data.len() as u64);
    if let Some(pt) = IMAGES.with(|images| copy_image(images, key, image)) {
        return Ok(pt);
    }
    // Loaded outside the lock: loading may drop the images kept.
    let loaded = rhizo_cell::load::<Format>(image, &mut DirectMap, &mut KernelFrames)?;
    sync_code(&loaded, image);
    IMAGES
        .with(|images| {
            if images.get(key).is_some() {
                // Another CPU loaded it meanwhile.
                space::destroy(loaded, &mut DirectMap, &mut ImageFrames);
            } else if let Some(old) = images.insert(key, loaded.root(), spare) {
                space::destroy(
                    PageTable::<Format>::from_root(old),
                    &mut DirectMap,
                    &mut ImageFrames,
                );
            }
            NEXT_LOOK.store(0, Ordering::Relaxed);
            copy_image(images, key, image)
        })
        .ok_or(ElfError::OutOfMemory)
}

/// A copy of the space kept for `key`: its read-only pages shared, its
/// tables and writable pages the copy's own. Short of frames for that, the
/// kept space itself, taken out, with every other [`spare`] image dropped:
/// a spawn never needs more memory than a load. `None` if `key` is not kept.
fn copy_image(
    images: &mut Images<KEPT_IMAGES>,
    key: images::Key,
    image: &Image,
) -> Option<PageTable<Format>> {
    let kept = PageTable::<Format>::from_root(images.get(key)?);
    if let Ok(copy) = kept.clone_lower_half(&mut DirectMap, &mut ImageFrames, image.span()) {
        return Some(copy);
    }
    images.remove(key);
    drop_spare(images);
    Some(kept)
}

/// The frames of [`KernelFrames`] for work under the [`IMAGES`] lock: an
/// allocation that fails does not try to drop images.
#[derive(Debug)]
pub(super) struct ImageFrames;

impl Frames for ImageFrames {
    fn alloc(&mut self) -> Option<u64> {
        let _p = cost::scope(Part::Frames);
        memory::alloc_for_cell(1)
    }

    fn alloc_large(&mut self) -> Option<u64> {
        let _p = cost::scope(Part::Frames);
        let take = || memory::alloc_for_cell((LARGE_PAGE_SIZE / FRAME_SIZE) as usize);
        take().or_else(|| crate::heap::trimmed_for(take))
    }

    fn free(&mut self, phys: u64, size: PageSize) {
        KernelFrames.free(phys, size);
    }

    fn share(&mut self, phys: u64, size: PageSize) {
        KernelFrames.share(phys, size);
    }

    fn is_shared(&self, phys: u64, size: PageSize) -> bool {
        KernelFrames.is_shared(phys, size)
    }

    fn is_shared_run(&self, phys: u64, count: u64) -> bool {
        KernelFrames.is_shared_run(phys, count)
    }

    fn try_share(&mut self, phys: u64, size: PageSize) -> bool {
        KernelFrames.try_share(phys, size)
    }
}

/// Makes the executable pages just written through the direct map visible to
/// instruction fetch (needed on AArch64; nothing to do on x86_64). Once per
/// loaded image: its copies share these pages, never written again (design
/// D5 of `add-image-cache`).
fn sync_code(pt: &PageTable<Format>, image: &Image) {
    for s in image.segments().filter(|s| s.flags.is_executable()) {
        let first = s.vaddr & !(FRAME_SIZE - 1);
        for page in (first..s.vaddr + s.mem_size).step_by(FRAME_SIZE as usize) {
            if let Some(t) = pt.translate(&DirectMap, page) {
                user::sync_code(DirectMap::virt(t.phys), FRAME_SIZE);
            }
        }
    }
}

/// A table of a cell as it was at an entry that flushed (`e`) or as the cell
/// ended (`x`).
#[cfg(all(feature = "ktest", target_arch = "x86_64"))]
#[derive(Clone, Copy, Default)]
struct Noted {
    cell: u32,
    tag: u16,
    level: u8,
    when: u8,
    frame: u64,
    base: u64,
}

#[cfg(all(feature = "ktest", target_arch = "x86_64"))]
const NOTES: usize = 1 << 14;
#[cfg(all(feature = "ktest", target_arch = "x86_64"))]
static NOTED: crate::sync::Global<(usize, [Noted; NOTES])> = crate::sync::Global::new((
    0,
    [Noted {
        cell: 0,
        tag: 0,
        level: 0,
        when: 0,
        frame: 0,
        base: 0,
    }; NOTES],
));

/// Calls `f(level of the entries, frame, address)` for each table of `root`'s
/// user half, the root first.
#[cfg(all(feature = "ktest", target_arch = "x86_64"))]
fn tables(root: u64, level: u32, base: u64, f: &mut impl FnMut(u32, u64, u64)) {
    use rhizo_hal::PhysicalMemory;
    use rhizo_mm::paging::EntryFormat;
    f(level, root, base);
    if level == 0 {
        return;
    }
    for i in 0..if level == 3 { 256 } else { 512 } {
        let e = DirectMap.read_u64(root + i * 8);
        if Format::is_valid(e) && !Format::is_leaf(e, level) {
            tables(
                Format::address(e),
                level - 1,
                base + (i << (12 + 9 * level)),
                f,
            );
        }
    }
}

/// Notes the tables of `live`.
#[cfg(all(feature = "ktest", target_arch = "x86_64"))]
pub(super) fn note_tables(live: &Live, when: u8) {
    if live.cell.root == 0 {
        return;
    }
    NOTED.with(|(n, notes)| {
        tables(live.cell.root, 3, 0, &mut |level, frame, base| {
            notes[*n % NOTES] = Noted {
                cell: live.cell.id,
                tag: live.tag,
                level: level as u8,
                when,
                frame,
                base,
            };
            *n += 1;
        });
    });
}

#[cfg(all(feature = "ktest", target_arch = "x86_64"))]
impl super::Host {
    /// The frames cell `id` reaches `at` through, and which cells held each
    /// of them as a table before.
    pub fn look_path(&mut self, id: u32, at: u64) {
        let Some((root, tag)) = self.with_live(id, |l| (l.cell.root, l.tag)) else {
            return;
        };
        let mut path = Vec::new();
        tables(root, 3, 0, &mut |level, frame, base| {
            if at >= base && at - base < 1 << (12 + 9 * (level + 1)) {
                path.push((level, frame));
            }
        });
        let pt = PageTable::<Format>::from_root(root);
        let page = pt.translate(&DirectMap, at).map(|t| t.phys);
        shout(format_args!(
            "hist cell={id} tag={tag} {at:#x} path={path:x?} page={page:x?}"
        ));
        NOTED.with(|(n, notes)| {
            for (level, frame) in path {
                let mut said = alloc::format!("hist cell={id} level {level} {frame:#x} was:");
                let mut last = alloc::string::String::new();
                for i in n.saturating_sub(NOTES)..*n {
                    let k = notes[i % NOTES];
                    if k.frame == frame {
                        let this = alloc::format!(
                            " [{}{} tag={} level={} {:#x}]",
                            k.cell,
                            k.when as char,
                            k.tag,
                            k.level,
                            k.base
                        );
                        if this != last {
                            said += &this;
                            last = this;
                        }
                    }
                }
                shout(format_args!("{said}"));
            }
        });
    }
}

/// Prints which frames hold `what` at `offset`.
#[cfg(all(feature = "ktest", target_arch = "x86_64"))]
pub fn find_at(offset: u64, what: &[u8]) {
    let mut found = Vec::new();
    let mut held = [0; 8];
    let held = &mut held[..what.len()];
    for at in (0x10_0000..180 << 20).step_by(4096) {
        rhizo_hal::PhysicalMemory::read_bytes(&DirectMap, at + offset, held);
        if held == what {
            found.push(at);
        }
    }
    shout(format_args!("hist the bytes written are in {found:x?}"));
}

/// Prints the tables of cell `id` each time they were noted.
#[cfg(all(feature = "ktest", target_arch = "x86_64"))]
pub fn tables_noted(id: u32) {
    NOTED.with(|(n, notes)| {
        let mut said = alloc::format!("hist tables of {id}:");
        for i in n.saturating_sub(NOTES)..*n {
            let k = notes[i % NOTES];
            if k.cell == id {
                if k.level == 3 {
                    said += &alloc::format!(" | {} tag={}", k.when as char, k.tag);
                }
                said += &alloc::format!(" {}:{:x}@{:x}", k.level, k.frame, k.base);
            }
        }
        shout(format_args!("{said}"));
    });
}

#[cfg(all(feature = "ktest", target_arch = "x86_64"))]
impl Host {
    /// The tag of live cell `id`, or 0.
    pub fn tag_of(&mut self, id: u32) -> u16 {
        self.with_live(id, |l| l.tag).unwrap_or(0)
    }
}

/// For each table cell `id` had when last noted: the last cells with tag
/// `tag` that had the same frame as a table before it.
#[cfg(all(feature = "ktest", target_arch = "x86_64"))]
pub fn holders_noted(id: u32, tag: u16) {
    NOTED.with(|(n, notes)| {
        let from = n.saturating_sub(NOTES);
        let mine: Vec<_> = (from..*n)
            .map(|i| notes[i % NOTES])
            .filter(|k| k.cell == id)
            .collect();
        let root = mine.iter().rposition(|k| k.level == 3).unwrap_or(0);
        for k in &mine[root..] {
            let mut said =
                alloc::format!("hist held {id}: {}:{:x}@{:x}:", k.level, k.frame, k.base);
            let mut told = 0;
            for i in (from..*n).rev() {
                let o = notes[i % NOTES];
                if o.cell != id && o.frame == k.frame && o.tag == tag && told < 6 {
                    told += 1;
                    said +=
                        &alloc::format!(" [{}{} {}@{:x}]", o.cell, o.when as char, o.level, o.base);
                }
            }
            shout(format_args!("{said}"));
        }
    });
}
