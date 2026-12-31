//! Memory set aside and given back by several CPUs at once.

use super::*;

/// Asks for `bytes` for a copy; 1 if they were set aside.
pub(super) fn ask(bytes: u64) -> u64 {
    memory::set_aside(bytes, 0, 0, 0).into()
}

/// Lets go of what this CPU set aside, if anything.
pub(super) fn let_go(_: u64) -> u64 {
    memory::release_aside();
    0
}

/// CPUs that ask at once for more than half of what cells may take are not
/// told yes for the same memory: one gets it, and the others once it is
/// released (spec `isolation`, "Copies of shared files ask for memory").
pub(super) fn memory_set_aside_is_given_once() {
    let cpus = crate::smp::count();
    let before = memory::RESERVE.frames();
    let bytes = memory::free_for_cells() * FRAME_SIZE / 8 * 5;
    for round in 0..50 {
        for cpu in 1..cpus {
            crate::smp::post(cpu, ask, bytes);
        }
        let given = ask(bytes) + (1..cpus).map(crate::smp::join).sum::<u64>();
        assert_eq!(given, 1, "round {round}, {cpus} CPUs");
        assert_eq!(ask(bytes), 0, "round {round}: still set aside");
        for cpu in 1..cpus {
            crate::smp::post(cpu, let_go, 0);
        }
        let_go(0);
        (1..cpus).for_each(|cpu| {
            crate::smp::join(cpu);
        });
        assert_eq!(memory::RESERVE.frames(), before);
    }
}

/// How often each CPU is given what it asks of the reserve.
const GIVEN: u64 = 100;

/// [`a_quarter_of_the_reserve_stays_whoever_asks`]: asks for `bytes`, as the
/// children of cells with a limit do, and takes them, until it was given them
/// [`GIVEN`] times or a CPU was refused with fewer than two others holding
/// theirs. However long the host keeps a CPU that holds some from running, the
/// others only ask more often. How often they were given.
fn ask_of_the_reserve(bytes: u64) -> u64 {
    let taken = &memory::TAKEN[crate::arch::cpu::index()];
    let mut given = 0;
    while given < GIVEN && memory::HOLDERS.load(Ordering::Relaxed) >= 2 {
        let Some(aside) = crate::cell::hold_past_limit(bytes) else {
            core::hint::spin_loop();
            continue;
        };
        let mut held = 0;
        for _ in 0..bytes / FRAME_SIZE {
            let frame = memory::with_frames(|f| {
                memory::heap_took(1);
                taken.fetch_add(1, Ordering::Relaxed);
                f.alloc()
            });
            chain(&mut held, frame.flatten().expect("set aside"));
        }
        LEAST.fetch_min(memory::reserve_left(), Ordering::Relaxed);
        drop(aside);
        while let Some(frame) = unchain(&mut held) {
            memory::with_frames(|f| {
                f.free_contiguous(frame, 1);
                taken.fetch_sub(1, Ordering::Relaxed);
            });
        }
        given += 1;
    }
    given
}

/// The least left of the kernel's reserve that [`ask_of_the_reserve`] saw.
static LEAST: AtomicU64 = AtomicU64::new(u64::MAX);

/// With no other frame free, every CPU asks at once for what the children of
/// cells with a limit need, two sevenths of the kernel's reserve each: two fit,
/// a third would leave a seventh. None is refused but beside two that hold
/// theirs, a quarter of the reserve is there throughout, and all of it comes
/// back (spec `cells`, "Past the reserve").
pub(super) fn a_quarter_of_the_reserve_stays_whoever_asks() {
    let cpus = crate::smp::count();
    crate::cell::drop_images();
    let full = super::super::shares::Full::new(true);
    let whole = memory::reserve_left();
    let bytes = whole * 2 / 7 * FRAME_SIZE;
    LEAST.store(u64::MAX, Ordering::Relaxed);
    memory::HOLDERS.store(u64::MAX, Ordering::Relaxed);
    for cpu in 1..cpus {
        crate::smp::post(cpu, ask_of_the_reserve, bytes);
    }
    let given = ask_of_the_reserve(bytes) + (1..cpus).map(crate::smp::join).sum::<u64>();
    let holders = memory::HOLDERS.load(Ordering::Relaxed);
    let (least, now) = (LEAST.load(Ordering::Relaxed), memory::reserve_left());
    full.free();
    assert!(holders >= 2, "refused with {holders} holding theirs");
    assert_eq!(given, GIVEN * cpus as u64);
    assert!(least >= whole / 4, "{least} of {whole} left");
    assert_eq!(now, whole, "all of it back");
}

/// Holds memory as a copy does and, within it, as a queue does: refused what
/// the copy holds, given the rest, then given a little, of which the heap
/// takes a frame. 0 if what is set aside is right after each step.
pub(super) fn hold_within(_: u64) -> u64 {
    const COPY: u64 = 8;
    const QUEUE: u64 = 4;
    let before = memory::RESERVE.frames();
    let is = |more: u64| memory::RESERVE.frames() == before + more;
    let ask = |frames: u64| memory::set_aside(frames * FRAME_SIZE, 0, 0, 0);
    let free = memory::free_for_cells();
    let mut right = ask(COPY) && is(COPY);
    // What the copy holds is not there for the queue to take.
    right &= !memory::set_aside_within(|| ask(free - COPY + 1)) && is(COPY);
    right &= memory::set_aside_within(|| ask(free - COPY)) && is(free);
    memory::release_within();
    right &= memory::set_aside_within(|| ask(QUEUE));
    right &= is(COPY + QUEUE);
    memory::heap_took(1);
    right &= is(COPY + QUEUE - 1);
    memory::release_within();
    right &= is(COPY);
    memory::heap_took(1);
    right &= is(COPY - 1);
    memory::release_aside();
    (!(right && is(0))).into()
}

/// A queue that grows while its CPU makes a copy takes nothing from what the
/// copy holds, and leaves it held: neither is set aside for ever (spec
/// `cell-hierarchy`, "Queues ask before they grow"). On each CPU in turn.
pub(super) fn memory_set_aside_within_a_copy() {
    assert_eq!(hold_within(0), 0);
    for cpu in 1..crate::smp::count() {
        crate::smp::post(cpu, hold_within, 0);
        assert_eq!(crate::smp::join(cpu), 0, "CPU {cpu}");
    }
}

/// Holds memory for a cell with a limit, some of it the cell's own part, with
/// other requests beside it and within it. How many of the steps went wrong:
/// what is held counts for cells without a limit throughout, as ever, and the
/// own part is not promised twice, nor taken off what is once it is over.
pub(super) fn hold_own_part(_: u64) -> u64 {
    const LIMIT: u64 = 64;
    const OWN: u64 = 16;
    const MORE: u64 = 4;
    const HALF: i64 = OWN as i64 / 2;
    const REST: i64 = 2 * MORE as i64;
    const HELD: i64 = REST + OWN as i64;
    // What the limit of a cell sets aside.
    let cell = Meter::new(0, LIMIT);
    let reserve = || (memory::RESERVE.frames(), memory::RESERVE.promised());
    let (before, free) = (reserve(), memory::free_for_cells());
    let mut wrong = 0;
    let mut is = |held: i64, promised: i64| {
        let frames = before.0.saturating_add_signed(held);
        let promise = before.1.saturating_add_signed(promised);
        // A cell without a limit is refused what is held.
        let more = free.saturating_add_signed(1 - held);
        let refused = !memory::cell_may_hold(more * FRAME_SIZE, 0);
        wrong += u64::from(reserve() != (frames, promise) || !refused);
    };
    let ask = |rest: u64, own: u64, kept: u64| {
        memory::set_aside(rest * FRAME_SIZE, own * FRAME_SIZE, kept * FRAME_SIZE, 0)
    };
    let mut asked = ask(MORE, OWN, MORE);
    is(HELD, REST);
    memory::beside(|| {
        asked &= ask(0, OWN, 0);
        is(HELD + OWN as i64, REST);
        memory::release_aside();
    });
    is(HELD, REST);
    asked &= !memory::set_aside_within(|| ask(free, OWN, 0));
    is(HELD, REST);
    asked &= memory::set_aside_within(|| ask(0, OWN, 0));
    is(HELD + OWN as i64, REST);
    memory::release_within();
    is(HELD, REST);
    // The cell counts half of it: that is promised to it no more.
    let counted = cell.charge_own(OWN / 2 * FRAME_SIZE, OWN);
    asked &= counted == Some(OWN / 2);
    memory::own_counted(OWN / 2);
    is(HELD - HALF, REST);
    memory::release_aside();
    is(-HALF, -HALF);
    cell.credit(OWN / 2 * FRAME_SIZE);
    is(0, 0);
    wrong + u64::from(!asked)
}

/// Spec `cells`, "A cell's own part counts once": on each CPU in turn.
pub(super) fn a_cells_own_part_is_promised_once() {
    assert_eq!(hold_own_part(0), 0);
    for cpu in 1..crate::smp::count() {
        crate::smp::post(cpu, hold_own_part, 0);
        assert_eq!(crate::smp::join(cpu), 0, "CPU {cpu}");
    }
}

/// How far `reserved_cells_take_large_pages_at_once` is: 0, the CPUs set
/// their limits aside; 1, they take and give back; 2, all counted.
pub(super) static STEP: AtomicU64 = AtomicU64::new(0);

/// CPUs done with the step.
pub(super) static DONE: AtomicU64 = AtomicU64::new(0);

pub(super) fn wait_for_step(step: u64) {
    DONE.fetch_add(1, Ordering::SeqCst);
    while STEP.load(Ordering::SeqCst) < step {
        core::hint::spin_loop();
    }
}

/// Adds `frame` to a list in which each frame holds the address of the one
/// before.
pub(super) fn chain(last: &mut u64, frame: u64) {
    DirectMap.write_u64(frame, *last);
    *last = frame;
}

pub(super) fn unchain(last: &mut u64) -> Option<u64> {
    let frame = Some(*last).filter(|&f| f != 0)?;
    *last = DirectMap.read_u64(frame);
    Some(frame)
}

/// Takes the memory of a 2 MiB page and gives it back, in 4 KiB frames when
/// no whole block is free, as cells do: a limit sets frames aside, not
/// blocks. Returns how many rounds of [`take_and_give_back`] that is worth,
/// or `None` if a frame is refused.
pub(super) fn take_large(frames: &mut impl Frames) -> Option<u64> {
    if let Some(page) = frames.alloc_large() {
        frames.free(page, PageSize::Large);
        return Some(1);
    }
    let (mut last, mut taken) = (0, 0);
    while taken < LARGE_PAGE_SIZE / FRAME_SIZE
        && let Some(frame) = frames.alloc()
    {
        chain(&mut last, frame);
        taken += 1;
    }
    while let Some(frame) = unchain(&mut last) {
        frames.free(frame, PageSize::Small);
    }
    (taken == LARGE_PAGE_SIZE / FRAME_SIZE).then_some(100)
}

/// Takes and gives back, `rounds` times, a 2 MiB page's memory and a copy of
/// a page a fork shares, both within a limit, until one is refused; returns
/// the rounds left then.
pub(super) fn take_and_give_back(rounds: u64) -> u64 {
    let cell = Meter::family(2 * (LARGE_PAGE_SIZE / FRAME_SIZE + 1));
    let mut frames = cell_frames(&cell);
    let root = frames.alloc().expect("its first frame");
    let shared = frames.alloc().expect("its second");
    let (copy, more) = cell.fork().expect("of a family");
    memory::RESERVE.add(more + copy.move_limit(8));
    frames.share(shared, PageSize::Small);
    wait_for_step(1);
    let mut left = rounds;
    while left > 0 {
        let Some(worth) = take_large(&mut frames) else {
            break;
        };
        let Some(page) = frames.alloc_copy(shared, PageSize::Small) else {
            break;
        };
        frames.undo_copy(shared, page);
        left = left.saturating_sub(worth);
    }
    wait_for_step(2);
    cell_frames(&copy).free(shared, PageSize::Small);
    frames.free(shared, PageSize::Small);
    frames.free(root, PageSize::Small);
    left
}

/// Frames a limit sets aside are never free for another CPU to take, not
/// even between being freed and being set aside again (design D5 of
/// `count-inherited-memory`): with all memory cells may take held without a
/// limit, and one more frame asked for all the time, every other CPU takes
/// and gives back 2 MiB pages and copies of shared pages within a limit.
/// The second time no whole 2 MiB block is free.
pub(super) fn reserved_cells_take_large_pages_at_once() {
    beside_a_hog(false);
    beside_a_hog(true);
}

pub(super) fn beside_a_hog(split_blocks: bool) {
    STEP.store(0, Ordering::SeqCst);
    DONE.store(0, Ordering::SeqCst);
    let others = crate::smp::count() as u64 - 1;
    for cpu in 1..=others {
        crate::smp::post(cpu as usize, take_and_give_back, 5_000);
    }
    let all_done = || DONE.load(Ordering::SeqCst) == others;
    while !all_done() {
        core::hint::spin_loop();
    }
    DONE.store(0, Ordering::SeqCst);
    let mut last = 0;
    if split_blocks {
        // One frame out of each whole block.
        memory::with_frames(|f| {
            let mut blocks = 0;
            while let Some(block) = f.alloc_large() {
                chain(&mut blocks, block);
            }
            while let Some(block) = unchain(&mut blocks) {
                f.free_contiguous(
                    block + FRAME_SIZE,
                    (LARGE_PAGE_SIZE / FRAME_SIZE) as usize - 1,
                );
                chain(&mut last, block);
            }
        });
    }
    let take = |last: &mut u64| memory::alloc_for_cell(1).map(|frame| chain(last, frame));
    while take(&mut last).is_some() {}
    STEP.store(1, Ordering::SeqCst);
    while !all_done() {
        take(&mut last);
        // The frames' lock goes to nobody in turn: without a pause this CPU
        // kept it from the others for up to 23 s (#710).
        for _ in 0..1000 {
            core::hint::spin_loop();
        }
    }
    let (free, kept) = memory::with_frames(|f| (f.free_frames() as u64, memory::kept_frames(f)))
        .expect("memory is set up");
    STEP.store(2, Ordering::SeqCst);
    let left: u64 = (1..=others).map(|cpu| crate::smp::join(cpu as usize)).sum();
    while let Some(frame) = unchain(&mut last) {
        memory::with_frames(|f| f.free_contiguous(frame, 1));
    }
    assert!(free >= kept, "{free} frames free, {kept} set aside or kept");
    assert_eq!(left, 0, "refused within a limit");
}

/// The most frames set aside that [`take_beside`] saw.
pub(super) static MOST_ASIDE: AtomicU64 = AtomicU64::new(0);

/// Looks at what is set aside, takes a frame as a cell without a limit does
/// and room for a line of its output, and gives both back, until the step is
/// 1; returns how often it was refused. Many looks for each frame: the CPU
/// that makes the copies needs the frames' lock too, which goes to nobody in
/// turn.
pub(super) fn take_beside(_: u64) -> u64 {
    let mut refused = 0;
    while STEP.load(Ordering::SeqCst) == 0 {
        for _ in 0..1000 {
            MOST_ASIDE.fetch_max(memory::RESERVE.frames(), Ordering::Relaxed);
            core::hint::spin_loop();
        }
        match memory::alloc_for_cell(1) {
            Some(frame) => {
                memory::with_frames(|f| f.free_contiguous(frame, 1));
            }
            None => refused += 1,
        }
        match memory::spare(18, 4) {
            true => memory::spared(18),
            false => refused += 1,
        }
    }
    refused
}

/// The limit of the root whose copies are made, and the frames free beside it.
pub(super) const LIMIT: u64 = 56 << 20;

pub(super) const SPARE: u64 = (16 << 20) / FRAME_SIZE;

/// Holds all frames cells may take but those.
pub(super) fn hold_the_rest() -> u64 {
    let mut held = 0;
    while memory::free_for_cells() > LIMIT / FRAME_SIZE + SPARE {
        chain(&mut held, memory::alloc_for_cell(1).expect("free"));
    }
    held
}

pub(super) fn give_back(mut held: u64) {
    while let Some(frame) = unchain(&mut held) {
        memory::with_frames(|f| f.free_contiguous(frame, 1));
    }
}

/// A cell in `host` that makes children that make children (its budget 8 of
/// them), each saying so once it can make no more.
pub(super) fn bomb(host: &mut Host) -> u32 {
    let bomb = spawn(host, "asker", &[b"bomb"]);
    let budget = Quota {
        memory: LIMIT,
        sockets: 64,
        ..Quota::DEFAULT
    };
    assert!(host.set_limits(bomb, budget, 8), "a budget of 8 cells");
    host.grant_kernel(bomb, rhizo_control::cell::kernel::SPAWN)
        .expect("kernel endpoint");
    bomb
}

pub(super) fn all_done(host: &mut Host, bomb: u32) -> bool {
    let cells = host.tree().subtree(bomb).expect("live");
    let mut done = |c| host.output(c).is_some_and(|o| o.ends_with(b"done\n"));
    cells.iter().all(|&c| done(c))
}

/// Runs `copy` on this CPU, for a root of 56 MiB whose limit its copies
/// share, while the others look: at no moment is more set aside than that
/// limit, and with 16 MiB free beside it no cell without a limit is refused
/// a frame or its output.
pub(super) fn copies_beside_others(what: &str, copy: impl FnOnce(&mut Host, Quota)) {
    let before = memory::RESERVE.frames();
    STEP.store(0, Ordering::SeqCst);
    MOST_ASIDE.store(before, Ordering::SeqCst);
    let held = hold_the_rest();
    for cpu in 1..crate::smp::count() {
        crate::smp::post(cpu, take_beside, 0);
    }
    let mut host = Host::new();
    copy(
        &mut host,
        Quota {
            memory: LIMIT,
            sockets: 64,
            ..Quota::DEFAULT
        },
    );
    drop(host);
    STEP.store(1, Ordering::SeqCst);
    let refused: u64 = (1..crate::smp::count()).map(crate::smp::join).sum();
    give_back(held);
    let most = MOST_ASIDE.load(Ordering::SeqCst) - before;
    assert!(
        most <= LIMIT / FRAME_SIZE && refused == 0,
        "{what}: {most} frames set aside, another cell refused {refused} times"
    );
    assert_eq!(memory::RESERVE.frames(), before, "{what}: given back");
}

/// Once more than `aside` and a copy's room is set aside, takes every frame
/// cells may take, again and again, until the step is 1. Returns how many.
fn take_the_rest(aside: u64) -> u64 {
    let (mut held, mut taken) = (0, 0);
    while STEP.load(Ordering::SeqCst) == 0 && memory::RESERVE.frames() < aside + 256 {
        core::hint::spin_loop();
    }
    while STEP.load(Ordering::SeqCst) == 0 {
        if let Some(frame) = memory::alloc_for_cell(1) {
            chain(&mut held, frame);
            taken += 1;
        }
    }
    give_back(held);
    taken
}

/// The frames that may be free for cells after a change that takes none, by
/// what has them: they, the kernel heap (its pages and the tables of its
/// window), and how many programs and file pages are kept loaded.
#[derive(Debug)]
struct Told {
    free: u64,
    heap: usize,
    tables: usize,
    images: usize,
    pages: usize,
}

impl Told {
    fn now() -> Self {
        Self {
            free: memory::free_for_cells(),
            heap: crate::heap::stats().pages,
            tables: crate::heap::window::tables(),
            images: crate::cell::kept_images().len(),
            pages: crate::cell::kept_pages(),
        }
    }

    /// Those free and those of the heap: programs and pages kept have frames
    /// too, so there must be none.
    fn sum(&self) -> u64 {
        assert_eq!((self.images, self.pages), (0, 0), "none kept loaded");
        self.free + (self.heap + self.tables) as u64
    }
}

/// The pages of the family's program that nobody writes: its headers and two
/// of code. They are in use before the move and no cell counts them; the last
/// to move has them alone, so it counts them where they are, out of what was
/// set aside for copies of them, and as many more are free.
const UNWRITTEN: u64 = 3;

/// A family moves into another domain in the room of one copy, which stays
/// set aside from each cell to the next (spec `cell-hierarchy`, "A family that
/// shares only within itself"): the other CPUs take every frame that is free
/// meanwhile, and all of it is copied. Five moves in which they did take them:
/// whether they run during a move is up to the machine below. On one CPU there
/// are no others, and one move. No frame is free twice or lost: the sum is
/// exact.
pub(super) fn a_move_keeps_its_room_while_others_take_the_rest() {
    use rhizo_cap::{Actor, HOST};
    let (mut raced, mut moves) = (0, 0);
    let alone = crate::smp::count() == 1;
    while raced < 5 && !(alone && moves == 1) {
        assert!(moves < 50, "the others ran beside {raced} of {moves} moves");
        moves += 1;
        let mut host = Host::new();
        let (parent, top, template, copies) = super::super::sharing::template_family(&mut host);
        // Else the kernel drops it when the others leave it short, and those
        // frames are free besides what the move gives back.
        crate::cell::drop_images();
        // Idle pages of the heap, which go when no 2 MiB page is found free.
        drop(Vec::from_iter((0..64 << 6).map(|_| Box::new([1u8; 64]))));
        crate::heap::reclaim_tables();
        let mut held = 0;
        while memory::free_for_cells() > (4 << 20) / FRAME_SIZE {
            chain(&mut held, memory::alloc_for_cell(1).expect("free"));
        }
        let (aside, before) = (memory::RESERVE.frames(), Told::now());
        STEP.store(0, Ordering::SeqCst);
        for cpu in 1..crate::smp::count() {
            crate::smp::post(cpu, take_the_rest, aside);
        }
        let moved = host.reparent(top, HOST, Actor::Cell(parent));
        STEP.store(1, Ordering::SeqCst);
        let taken: u64 = (1..crate::smp::count()).map(crate::smp::join).sum();
        let after = Told::now();
        give_back(held);
        assert_eq!(moved, Ok(()), "after {raced}, {taken} frames taken");
        assert!(super::super::sharing::apart(&mut host, &copies), "copied");
        raced += u32::from(taken > 256);
        let told = before.sum() + UNWRITTEN;
        assert_eq!(after.sum(), told, "{before:?}, then {after:?}");
        for id in [top, parent] {
            host.kill_tree(id, Actor::Host).expect("ended");
        }
        host.drop_template(template);
    }
}

/// The limit of a copy comes out of its parent's (spec `cell-hierarchy`,
/// budgets), so it is set aside once at every moment, not only once the copy
/// is made: for copies a cell asks for of itself and of a template, for a
/// program, and for the host's copies of a child, live or frozen.
pub(super) fn a_limit_given_to_a_copy_is_set_aside_once() {
    use rhizo_cap::{Actor, Limits, Rights, Spec};
    use rhizo_control::cell::kernel;
    for _ in 0..3 {
        copies_beside_others("children of children", |host, _| {
            let bomb = bomb(host);
            while !all_done(host, bomb) {
                host.step();
            }
            assert!(host.tree().len() > 3, "it made children");
            assert!(host.kill(bomb));
        });
        copies_beside_others("each kind of child", |host, budget| {
            let template = spawn(host, "hello", &[]);
            assert!(host.freeze(template));
            let mut files = rhizo_fs::Fs::new();
            let hello = crate::cell::test_image("hello");
            files.put_file(b"/hello", hello).expect("its files");
            let argv: [&[u8]; 2] = [b"asker", b"kinds"];
            let image = crate::cell::test_image("asker");
            let asker = host
                .spawn_with_files(image, &argv, files, true, false)
                .expect("spawn asker");
            assert!(host.set_limits(asker, budget, 3), "a budget for children");
            host.grant_kernel(asker, kernel::SPAWN)
                .expect("kernel endpoint");
            host.grant(Actor::Host, asker, template, Rights::CONTROL, b"tpl")
                .expect("a control handle on the template");
            // It sleeps once it asked for all three.
            let mut steps = 0;
            while !host.asleep(asker) || host.live() > 1 {
                assert!(steps < 10_000, "the asker is never done");
                host.step();
                steps += 1;
            }
            let out = "fork 0 2\nprogram 0 3\ntemplate 0 4\n";
            assert!(host.kill(asker));
            assert_eq!(ended(host, asker), (Ending::Killed, out.into()));
            assert!(host.drop_template(template));
        });
        copies_beside_others("the host's copies", |host, budget| {
            let parent = spawn(host, "idle", &[]);
            assert!(host.set_limits(parent, budget, 4), "a budget");
            let cell = spawn(host, "idle", &[]);
            let limits = Limits {
                memory: 12 << 20,
                cpu_ns: u64::MAX,
                sockets: 8,
                cells: 0,
            };
            let spec = Spec {
                limits,
                ..Spec::default()
            };
            host.place(cell, parent, spec, 0).expect("placed");
            assert_eq!(host.fork(cell, 2).map(|c| c.len()), Some(2));
            assert!(host.freeze(cell));
            host.spawn_from_template(cell, true, false).expect("a copy");
            assert!(host.kill(parent));
            assert!(host.tree().get(cell).is_none() || host.drop_template(cell));
        });
    }
}

/// What cells of another domain print is all there, while a cell makes
/// copies of itself on the other CPUs and little is free beside its limit.
pub(super) fn copies_do_not_silence_another_cell() {
    let held = hold_the_rest();
    let mut host = Host::new();
    for _ in 0..4 {
        let bomb = bomb(&mut host);
        let mut other = spawn(&mut host, "hello", &[]);
        host.run(|h| {
            if h.finished(other).is_some() {
                let whole = (Ending::Exit(0), "hello from a cell\n".into());
                assert_eq!(ended(h, other), whole, "beside its copies");
                other = spawn(h, "hello", &[]);
            }
            all_done(h, bomb)
        });
        assert!(host.kill(bomb));
        host.run(|h| h.finished(other).is_some());
    }
    drop(host);
    give_back(held);
}

/// The memory a limit asks for, what is free beside it, and the 2 MiB pages
/// [`take_at_once`] takes: more than both the latter and the kernel's
/// reserve.
pub(super) const ASKED: u64 = (24 << 20) / FRAME_SIZE;

pub(super) const BESIDE: u64 = (2 << 20) / FRAME_SIZE;

pub(super) const TAKEN: usize = 9;

/// How far what is set aside is above what is free, if it is.
pub(super) fn missing() -> u64 {
    memory::with_frames(|f| {
        memory::RESERVE
            .frames()
            .saturating_sub(f.free_frames() as u64)
    })
    .expect("memory is set up")
}

/// How often [`take_at_once`] had more than is left beside the limit, so that
/// the limit did not fit meanwhile. All its pages it may never have: earlier
/// tests leave memory in pieces.
pub(super) static TAKES: AtomicU64 = AtomicU64::new(0);

/// Takes pages as a cell without a limit does, many at once, and gives them
/// back, until the step is 1; returns the most frames set aside that were
/// not free meanwhile.
pub(super) fn take_at_once(_: u64) -> u64 {
    let mut most = 0;
    while STEP.load(Ordering::SeqCst) == 0 {
        let (mut pages, mut count) = (0, 0);
        while count < TAKEN
            && let Some(page) = memory::alloc_for_cell(512)
        {
            chain(&mut pages, page);
            count += 1;
        }
        let competed = count as u64 * 512 > BESIDE;
        TAKES.fetch_add(u64::from(competed), Ordering::Relaxed);
        for _ in 0..4 {
            most = most.max(missing());
            pause(200);
        }
        while let Some(page) = unchain(&mut pages) {
            memory::with_frames(|f| f.free_contiguous(page, 512));
        }
        pause(2_000);
    }
    most
}

pub(super) fn pause(spins: u32) {
    for _ in 0..spins {
        core::hint::spin_loop();
    }
}

/// Has `admit` take a limit of 24 MiB at least 100 times, with little free
/// beside it, while the other CPUs take what they can: at no moment is more set
/// aside than there is.
pub(super) fn admitted_beside_others(
    what: &str,
    host: &mut Host,
    admit: impl Fn(&mut Host) -> bool,
) {
    let mut held = 0;
    while memory::free_for_cells() > ASKED + BESIDE {
        chain(&mut held, memory::alloc_for_cell(1).expect("free"));
    }
    STEP.store(0, Ordering::SeqCst);
    TAKES.store(0, Ordering::SeqCst);
    for cpu in 1..crate::smp::count() {
        crate::smp::post(cpu, take_at_once, 0);
    }
    let (mut given, mut most) = (0, 0);
    let end = now_ns() + 60_000_000_000;
    // On until another CPU had its pages in between, or nothing was tried.
    let tried = || crate::smp::count() == 1 || TAKES.load(Ordering::SeqCst) > 0;
    while (given < 100 || !tried()) && now_ns() < end {
        given += u32::from(admit(host));
        most = most.max(missing());
        pause(500);
    }
    STEP.store(1, Ordering::SeqCst);
    let theirs = (1..crate::smp::count()).map(crate::smp::join).max();
    give_back(held);
    let takes = TAKES.load(Ordering::SeqCst);
    assert!(given >= 100, "{what}: taken from it {takes} times");
    assert!(
        takes > 0 || crate::smp::count() == 1,
        "{what}: nothing taken"
    );
    let most = most.max(theirs.unwrap_or(0));
    assert_eq!(most, 0, "{what}: frames set aside that were not free");
}

/// Spec `cell-hierarchy`, reserved roots: the memory of a limit is set aside
/// under the lock that found it free, so no cell without a limit takes it
/// before the root has it, however the root comes to be.
pub(super) fn a_limit_is_set_aside_as_it_is_admitted() {
    let limit = Quota {
        memory: ASKED * FRAME_SIZE,
        sockets: 8,
        ..Quota::DEFAULT
    };
    let mut host = Host::new();
    let cell = spawn(&mut host, "idle", &[]);
    admitted_beside_others("a limit", &mut host, |h| {
        let given = h.set_limits(cell, limit, 0);
        assert!(h.set_limits(cell, Quota::DEFAULT, 0));
        given
    });
    admitted_beside_others("a root", &mut host, |h| {
        let spec = Spec {
            limits: rhizo_cap::Limits {
                memory: limit.memory,
                cpu_ns: u64::MAX,
                sockets: 8,
                cells: 0,
            },
            ..Spec::default()
        };
        let given = h.place(cell, HOST, spec, 0).is_ok();
        assert!(h.set_limits(cell, Quota::DEFAULT, 0));
        given
    });
    assert!(host.set_limits(cell, limit, 0));
    admitted_beside_others("a copy", &mut host, |h| match h.fork(cell, 1) {
        Some(copy) => h.kill(copy[0]),
        None => false,
    });
    assert!(host.freeze(cell));
    admitted_beside_others("a copy of a template", &mut host, |h| {
        match h.spawn_from_template(cell, false, false) {
            Some(copy) => h.kill(copy),
            None => false,
        }
    });
    admitted_beside_others("a template restored", &mut host, |h| {
        let Some(snapshot) = h.template_snapshot(cell) else {
            return false;
        };
        match h.resume(snapshot, Resume::Eager, false, false) {
            Ok(copy) => h.kill(copy),
            Err(_) => false,
        }
    });
    assert!(host.drop_template(cell));
}

/// Spec `cell-hierarchy`, "The parent keeps its limit": children whose
/// channels others hold end while the other CPUs take what they can. At no
/// moment is more set aside than there is, and the parent is left all of its
/// limit but the room of those channels.
pub(super) fn channels_of_children_that_end_stay_set_aside() {
    use crate::tests::handles::{handles_in, until_printed};
    use rhizo_cap::{Actor, Limits, Rights};
    let mut host = Host::new();
    let host = &mut host;
    let parent = spawn(host, "idle", &[]);
    let limit = Quota {
        memory: 32 << 20,
        ..Quota::DEFAULT
    };
    assert!(host.set_limits(parent, limit, 8));
    let holder = handles_in(host, &[b"accept2"]);
    let makers = [(); 4].map(|()| {
        let args: &[&[u8]] = &[b"await", b"cell/to", b"full", b"to", b"4"];
        let maker = handles_in(host, args);
        let spec = Spec {
            limits: Limits {
                memory: 6 << 20,
                cpu_ns: u64::MAX,
                sockets: 16,
                cells: 0,
            },
            ..Spec::default()
        };
        host.place(maker, parent, spec, 0).expect("it fits");
        host.grant(Actor::Host, maker, holder, Rights::MESSAGE, b"to")
            .expect("a handle");
        until_printed(host, maker, "made 4\n");
        maker
    });
    let mut held = 0;
    while memory::free_for_cells() > BESIDE {
        chain(&mut held, memory::alloc_for_cell(1).expect("free"));
    }
    STEP.store(0, Ordering::SeqCst);
    for cpu in 1..crate::smp::count() {
        crate::smp::post(cpu, take_at_once, 0);
    }
    let mut most = 0;
    for maker in makers {
        assert!(host.kill(maker));
        most = most.max(missing());
        pause(20_000);
    }
    STEP.store(1, Ordering::SeqCst);
    let theirs = (1..crate::smp::count()).map(crate::smp::join).max();
    give_back(held);
    let most = most.max(theirs.unwrap_or(0));
    assert_eq!(most, 0, "frames set aside that were not free");
    let rooms = 16 * rhizo_cap::ROOM;
    let heap = host.charged_heap(parent).expect("live");
    assert!((rooms..rooms + rhizo_cap::ROOM).contains(&heap), "{heap}");
    let left = limit.memory / FRAME_SIZE - host.charged_frames(parent).expect("live");
    assert_eq!(memory::RESERVE.promised(), left);
    for id in [parent, holder] {
        assert!(host.kill(id));
    }
}
