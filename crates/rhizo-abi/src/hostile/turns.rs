//! Two processes of a crew that read and write one file, each with its calls
//! (design D5 of `add-cell-processes`): the turns of calls of several pieces.

use super::*;
use rhizo_cell::threads::Wait;
use std::{cell::RefCell, rc::Rc};

/// Where a process has the bytes it moves, and how many.
const BUFFER: u64 = 0x100_0000;
const PAGES: u64 = 48;
const MOST: u64 = (PAGES - 1) * FRAME_SIZE;
/// The file both have open, and its descriptor in both.
const NAME: &[u8] = b"/r";
const LOG: u64 = 4;
/// Without `O_APPEND`, the ends of a pipe and an `epoll` instance of both.
const READS: u64 = 5;
const WRITES: u64 = 6;
const LIST: u64 = 7;
/// x86_64 call numbers.
const READ: u64 = 0;
const WRITE: u64 = 1;
const LSEEK: u64 = 8;
const RT_SIGACTION: u64 = 13;
const READV: u64 = 19;
const WRITEV: u64 = 20;
const FTRUNCATE: u64 = 77;
const OPEN: u64 = 2;
const CLOSE: u64 = 3;
const POLL: u64 = 7;
const SELECT: u64 = 23;
const SOCKETPAIR: u64 = 53;
const EPOLL_WAIT: u64 = 232;
const EPOLL_CTL: u64 = 233;
/// The most of 32 processes to wake.
type Woken = [u32; 32];

type Process = Machine<X86_64>;

impl Process {
    fn buffer(&mut self) {
        let pt = PageTable::<X86_64>::from_root(self.cell.root);
        let flags = PageFlags::USER | PageFlags::NO_EXECUTE | PageFlags::WRITABLE;
        let Self {
            mem, tlb, frames, ..
        } = self;
        space::map_anonymous(&pt, mem, tlb, frames, BUFFER, PAGES * FRAME_SIZE, flags).unwrap();
        self.services.room = 1 << 40;
    }

    /// The pages `which` names of the buffer are not in memory: to be brought
    /// in, or nowhere to be had if `lost`.
    fn take_out(&mut self, which: u64, lost: bool) {
        let pt = PageTable::<X86_64>::from_root(self.cell.root);
        for i in (0..PAGES).filter(|i| which >> i & 1 != 0) {
            let at = BUFFER + i * FRAME_SIZE;
            let was = pt.unmap(&mut self.mem, &mut self.tlb, at);
            if let (Ok((phys, _)), false) = (was, lost) {
                self.pager.missing.push((at, phys));
            }
        }
    }

    fn phys(&self, at: u64) -> u64 {
        let page = at & !0xfff;
        let missing = self.pager.missing.iter().find(|m| m.0 == page);
        missing.map_or_else(
            || self.pt_translate(at).unwrap().phys,
            |m| m.1 + (at & 0xfff),
        )
    }

    fn put(&mut self, at: u64, bytes: &[u8]) {
        for (i, chunk) in bytes.chunks(8).enumerate() {
            let mut word = [0; 8];
            word[..chunk.len()].copy_from_slice(chunk);
            let phys = self.phys(at + i as u64 * 8);
            self.mem.write_u64(phys, u64::from_le_bytes(word));
        }
    }

    fn get(&self, len: u64) -> Vec<u8> {
        let words = (0..len.div_ceil(8)).map(|i| self.mem.read_u64(self.phys(BUFFER + i * 8)));
        let mut all: Vec<u8> = words.flat_map(u64::to_le_bytes).collect();
        all.truncate(len as usize);
        all
    }

    /// Makes `call` once, or goes on with it: its result once it is over.
    fn step(&mut self, (nr, args): (u64, [u64; 6])) -> Option<i64> {
        self.services.wanted = true;
        let (outcome, result) = self.call(nr, args);
        match outcome {
            Outcome::Resume | Outcome::Signal => return Some(result),
            Outcome::Yield => {}
            Outcome::Block => {
                assert_eq!(self.cell.threads.current().wait, Wait::Volume);
                self.cell.threads.current_mut().wait = Wait::Answered;
                self.cell.threads.look_again();
            }
            out => panic!("{out:?}"),
        }
        None
    }

    /// A record of `len` bytes `byte`, as one write of one or three buffers.
    fn record(&mut self, byte: u8, len: u64, parts: bool) -> (u64, [u64; 6]) {
        self.put(BUFFER, &vec![byte; len as usize]);
        self.moves(len, parts, WRITE)
    }

    fn moves(&mut self, len: u64, parts: bool, nr: u64) -> (u64, [u64; 6]) {
        if !parts {
            return (nr, [LOG, BUFFER, len, 0, 0, 0]);
        }
        let first = len / 3;
        let list = [
            (BUFFER, first),
            (BUFFER + first, first),
            (BUFFER + 2 * first, len - 2 * first),
        ];
        let words: Vec<u8> = list
            .iter()
            .flat_map(|&(at, len)| [at.to_le_bytes(), len.to_le_bytes()].concat())
            .collect();
        self.put(DATA, &words);
        let nr = if nr == WRITE { WRITEV } else { READV };
        (nr, [LOG, DATA, 3, 0, 0, 0])
    }
}

/// Two processes of a crew, with [`NAME`] open through one description, or
/// each through its own to append.
fn two(append: bool) -> (Process, Process) {
    let mut first = Process::new(Arch::X86_64, true);
    let how = rhizo_fs::OpenFlags {
        read: true,
        write: true,
        create: true,
        append,
        ..Default::default()
    };
    let status = if append { 0x402 } else { 2 };
    let open = |p: &mut rhizo_fs::Process<Crew>| {
        p.on(|t| assert_eq!(t.open(None, NAME, how, status), Ok(LOG as u32)));
    };
    first.becomes_a_crew();
    if !append {
        let process = first.process.as_mut().unwrap();
        open(process);
        let ends = process.on(|t| t.pipe(false, false)).unwrap();
        assert_eq!(ends, (READS as u32, WRITES as u32));
        let list = process.on(|t| t.epoll_create(false));
        assert_eq!(list, Ok(LIST as u32));
    }
    let fork = first.process.as_mut().unwrap().fork(2).unwrap();
    let mut second = Process::new(Arch::X86_64, true);
    second.process = Some(fork);
    for m in [&mut first, &mut second] {
        m.buffer();
        if append {
            open(m.process.as_mut().unwrap());
        }
    }
    (first, second)
}

/// The calls of a process, one after the other: those to make, the one under
/// way, and what they gave.
struct Script {
    process: Process,
    calls: Vec<(u8, u64, bool, u64)>,
    call: Option<(u64, (u64, [u64; 6]))>,
    read: Vec<Vec<u8>>,
}

impl Script {
    /// A step of the call under way, or of the next: whether there was one.
    fn step(&mut self) -> bool {
        let m = &mut self.process;
        if self.call.is_none() {
            let Some((byte, len, parts, out)) = self.calls.pop() else {
                return false;
            };
            let call = match byte {
                0 => m.moves(len, parts, READ),
                _ => m.record(byte, len, parts),
            };
            m.take_out(out, false);
            self.call = Some((len, call));
        }
        let (len, call) = self.call.unwrap();
        if let Some(done) = m.step(call) {
            if matches!(call.0, READ | READV) {
                assert!(done >= 0, "{done}");
                self.read.push(m.get(done as u64));
            } else {
                assert_eq!(done, len as i64);
            }
            self.call = None;
        }
        true
    }
}

/// Runs the calls of both, the second's steps where `when` says between the
/// first's pieces, to their end.
fn run(first: &mut Script, second: &Rc<RefCell<Script>>, when: Vec<bool>) {
    let (other, mut when) = (second.clone(), when.into_iter().cycle());
    BETWEEN.set(Some(Box::new(move || {
        if when.next().unwrap() {
            other.borrow_mut().step();
        }
    })));
    let mut steps = 0;
    while first.step() {
        steps += 1;
        assert!(steps < 100_000, "the first never ends");
    }
    BETWEEN.set(None);
    while second.borrow_mut().step() {}
}

fn script(process: Process, calls: Vec<(u8, u64, bool, u64)>) -> Script {
    Script {
        process,
        calls,
        call: None,
        read: Vec::new(),
    }
}

/// A size under a piece or over several, whether in three buffers, and the
/// pages that are not in memory.
fn sizes() -> impl Strategy<Value = Vec<(u64, bool, u64)>> {
    let len = prop_oneof![1..300u64, 4000..40_000u64, 64 << 10..MOST];
    let out = prop_oneof![Just(0), any::<u64>(), Just(u64::MAX)];
    prop::collection::vec((len, any::<bool>(), out), 1..5)
}

/// How often the second process runs.
fn when() -> impl Strategy<Value = Vec<bool>> {
    prop::collection::vec(any::<bool>(), 1..40).prop_map(|mut when| {
        when.push(false);
        when.push(true);
        when
    })
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    /// Two processes write records through one description, or append them
    /// through one each: every record is whole. Then both read through one:
    /// what each read gets is in one piece, and they get all of it.
    #[test]
    fn records_of_two_processes_stay_whole(
        a in sizes(), b in sizes(), append in any::<bool>(), order in when(),
    ) {
        let (first, second) = two(append);
        let calls = |from: u8, sizes: &[(u64, bool, u64)]| -> Vec<_> {
            let each = sizes.iter().zip(from..);
            each.map(|(&(len, parts, out), byte)| (byte, len, parts, out)).collect()
        };
        let (a_calls, b_calls) = (calls(1, &a), calls(101, &b));
        let mut first = script(first, a_calls.clone());
        let second = Rc::new(RefCell::new(script(second, b_calls.clone())));
        run(&mut first, &second, order.clone());
        let files = first.process.process.as_mut().unwrap();
        let file = files.look(|t| t.fstat(LOG as u32)).unwrap().unwrap();
        let mut all = vec![0; file.size as usize];
        files.on(|t| t.read(LOG as u32, &mut all, Some(0))).unwrap();
        let mut records: Vec<_> = all
            .chunk_by(|a, b| a == b)
            .map(|r| (r[0], r.len() as u64))
            .collect();
        records.sort_unstable();
        let both = a_calls.iter().chain(&b_calls);
        let written: Vec<_> = both.map(|&(byte, len, ..)| (byte, len)).collect();
        prop_assert_eq!(records, written);

        // Now what is in it tells the place.
        let counts: Vec<u8> = (0..all.len() as u32 / 4).flat_map(u32::to_le_bytes).collect();
        files.spare(counts.len() / FRAME_SIZE as usize + 1);
        files.on(|t| {
            t.truncate(LOG as u32, 0)?;
            t.write(LOG as u32, &counts, Some(0))?;
            t.seek(LOG as u32, 0, rhizo_fs::Whence::Set)
        }).unwrap();
        if append {
            return Ok(());
        }
        let reads = |sizes: &[(u64, bool, u64)]| -> Vec<_> {
            sizes.iter().map(|&(len, parts, out)| (0, len & !3, parts, out)).collect()
        };
        first.calls = reads(&a);
        second.borrow_mut().calls = reads(&b);
        run(&mut first, &second, order);
        let mut got = first.read;
        got.append(&mut second.borrow_mut().read);
        got.retain(|r| !r.is_empty());
        got.sort_unstable_by_key(|r| u32::from_le_bytes(r[..4].try_into().unwrap()));
        let asked: u64 = a.iter().chain(&b).map(|&(len, ..)| len & !3).sum();
        prop_assert!(got.concat() == counts[..asked as usize], "a read was cut");
    }
}

/// A call stopped between two pieces, and another process that waits for it,
/// `next` its call: however the first call ends, its turn ends with it. A
/// copy of the crew, whose files note no turn, has it again.
#[test]
fn a_turn_ends_with_its_call() {
    /// The ways: the number of them, and each.
    const WAYS: usize = 7;
    let calls = [
        (WRITE, [LOG, BUFFER, 10, 0, 0, 0]),
        (READ, [LOG, BUFFER, 10, 0, 0, 0]),
        (LSEEK, [LOG, 0, 0, 0, 0, 0]),
        (FTRUNCATE, [LOG, 0, 0, 0, 0, 0]),
        (OPEN, [DATA, 0x200, 0, 0, 0, 0]), // O_TRUNC
    ];
    for (way, next) in (0..WAYS).flat_map(|way| calls.map(|next| (way, next))) {
        let (mut m, mut other) = two(false);
        other.put(DATA, b"/r\0");
        let act = [0x40_0000u64, 0x400_0000, 0x40_0000, 0];
        m.put(DATA, &act.map(u64::to_le_bytes).concat());
        assert_eq!(m.call(RT_SIGACTION, [10, DATA, 0, 8, 0, 0]).1, 0);
        let write = m.record(1, MOST, false);
        assert_eq!(m.step(write), None);
        assert_eq!(other.step(next), None, "{next:?} does not wait");
        let moved = i64::from(m.cell.threads.current().done);
        match way {
            // It goes on to its end.
            0 => while m.step(write).is_none() {},
            // There is no memory for a page of it.
            1 => {
                m.take_out(u64::MAX, true);
                assert_eq!(m.step(write), Some(moved));
            }
            // Another thread closes its descriptor.
            2 => {
                m.cell.threads.current_mut().wait = Wait::Closed;
                assert_eq!(m.step(write), Some(moved));
            }
            // It waits for a disk, and a signal comes.
            3 => {
                m.cell.threads.current_mut().wait = Wait::Volume;
                m.cell.regs_mut().sp = BUFFER + MOST;
                let signal = rhizo_cell::signals::Notice {
                    target: 9,
                    tid: 0,
                    sig: 10,
                    domain: 0,
                    info: Default::default(),
                };
                let delivered = m.with(|abi, cell, cx| {
                    assert!(abi.notice(cell, cx, signal));
                    abi.deliver(cell, cx)
                });
                assert_eq!(delivered, Delivered::Handler);
            }
            // The disk refuses what it waits to have there.
            4 => {
                m.cell.threads.current_mut().wait = Wait::Commit {
                    result: 0,
                    mount: 9,
                    number: 1,
                };
                assert!(m.with(|abi, cell, cx| abi.disk_answered(cell, cx.fs)));
            }
            // Its process ends.
            5 => {
                let mut process = m.process.take().unwrap();
                process.close_all().unwrap();
                assert!(process.take_woken().contains(&2));
                assert!(process.leave().is_none());
            }
            // Noted nowhere, as in a copy: it is taken again.
            _ => {
                assert!(m.process.as_mut().unwrap().end_turns(|_| false));
                m.with(|abi, cell, cx| {
                    cell.regs_mut().gpr[0] = WRITE;
                    abi.take_turns(cell, cx);
                });
                assert_eq!(other.step(next), None, "{next:?} does not wait in a copy");
                while m.step(write).is_none() {}
            }
        }
        if let Some(process) = &mut m.process {
            assert!(process.take_woken().contains(&2), "{way}: nobody is woken");
        }
        assert!(other.step(next).is_some(), "{way}: {next:?} waits");
    }
}

/// Two processes have a turn each, in two files, and another thread of each puts
/// the other's description in place of its own (`dup2`). While a call at its
/// offset is out of the CPU between two pieces that thread waits for its end; a
/// call at a place of its own, or one that waits for a disk, ends short. Neither
/// ever asks for the other's turn.
#[test]
fn a_descriptor_replaced_in_a_turn_ends_it() {
    const DUP2: u64 = 33;
    const PWRITE: u64 = 18;
    const OTHER: u64 = 20;
    for (nr, waits) in [
        (WRITE, false),
        (WRITE, true),
        (PWRITE, false),
        (PWRITE, true),
    ] {
        let (mut m, mut other) = two(false);
        let how = rhizo_fs::OpenFlags {
            read: true,
            write: true,
            create: true,
            ..Default::default()
        };
        // Both have both files: `LOG` is the first in one, the second in the
        // other, and `OTHER` the other way round.
        for m in [&mut m, &mut other] {
            let process = m.process.as_mut().unwrap();
            let second = process.on(|t| t.open(None, b"/second", how, 2)).unwrap();
            let done = m.call(DUP2, [second.into(), OTHER, 0, 0, 0, 0]).1;
            assert_eq!(done, OTHER as i64);
        }
        let mut swap = |from, to| assert_eq!(other.call(DUP2, [from, to, 0, 0, 0, 0]).1, to as i64);
        swap(LOG, OTHER + 1);
        swap(OTHER, LOG);
        swap(OTHER + 1, OTHER);
        let mut both = [m, other];
        let calls = both.each_mut().map(|m| {
            let mut regs = *m.cell.regs();
            regs.pc = 0x1000;
            m.cell.threads.spawn(regs, 0).unwrap();
            (nr, m.record(1, MOST, false).1)
        });
        for (m, call) in both.iter_mut().zip(calls) {
            assert_eq!(m.step(call), None);
            assert_ne!(m.cell.threads.current().done, 0);
            if waits {
                m.cell.threads.open = 0;
                m.cell.threads.current_mut().wait = Wait::Volume;
            }
        }
        let held = nr == WRITE && !waits;
        for m in &mut both {
            let first = m.cell.threads.current().tid;
            let other = m.cell.threads.iter().nth(1).unwrap().tid;
            assert!(m.cell.threads.make_current(other));
            let done = m.call(DUP2, [OTHER, LOG, 0, 0, 0, 0]);
            if held {
                assert_eq!(done.0, Outcome::Block, "it waits for the call");
            } else {
                assert_eq!(done, (Outcome::Resume, LOG as i64));
            }
            assert!(m.cell.threads.make_current(first));
        }
        for (m, call) in both.iter_mut().zip(calls) {
            let moved = i64::from(m.cell.threads.current().done);
            let ends = (0..100).find_map(|_| m.step(call));
            assert_eq!(
                ends,
                Some(if held { MOST as i64 } else { moved }),
                "{nr} {waits}"
            );
        }
        // No turn is left in either file.
        for m in &mut both {
            assert_eq!(m.call(LSEEK, [LOG, 0, 0, 0, 0, 0]), (Outcome::Resume, 0));
            assert_eq!(m.call(LSEEK, [OTHER, 0, 0, 0, 0, 0]), (Outcome::Resume, 0));
        }
    }
}

/// Another process changes the file each time this one has looked at it: a
/// write or a truncation starts over until its slice ends, gives up the CPU,
/// and is made once the other lets it.
#[test]
fn a_call_that_starts_over_gives_up_the_cpu() {
    for truncates in [false, true] {
        let (mut m, mut other) = two(false);
        let files = other.process.as_mut().unwrap();
        files.spare(1);
        files
            .on(|t| t.write(LOG as u32, &[5; 100], Some(0)))
            .unwrap();
        let (ino, _) = files.look(|t| t.file(LOG as u32)).unwrap();
        let mut call = m.record(1, 10, false);
        if truncates {
            call = (FTRUNCATE, [LOG, 10, 0, 0, 0, 0]);
        }
        let (rounds, mut odd, mut mapped) = (Rc::new(RefCell::new(0)), false, None);
        let count = rounds.clone();
        BETWEEN.set(Some(Box::new(move || {
            *count.borrow_mut() += 1;
            assert!(*count.borrow() < 1000, "it never gives up the CPU");
            let files = other.process.as_mut().unwrap();
            odd = !odd;
            if !truncates {
                // It has no block to write in, or one that is mapped.
                files.spare(1);
                let size = if odd { 0 } else { 100 };
                files
                    .on(|t| {
                        t.truncate(LOG as u32, 0)?;
                        t.write(LOG as u32, &[5; 100][..size], Some(0))
                    })
                    .unwrap();
            }
            // Mapped or no more, for a truncation that clears its end.
            let maps = odd == truncates;
            let page = maps.then(|| files.look(|t| t.page(ino, 0)).unwrap());
            drop(core::mem::replace(&mut mapped, page));
        })));
        let stopped = m.step(call);
        BETWEEN.set(None);
        assert_eq!(stopped, None, "truncates: {truncates}");
        assert!(*rounds.borrow() > 2);
        assert_eq!(m.cell.threads.current().done, 0);
        let done = m.step(call);
        assert_eq!(done, Some(if truncates { 0 } else { 10 }));
        let file = m.process.as_mut().unwrap().look(|t| t.fstat(LOG as u32));
        assert_eq!(
            file.unwrap().unwrap().size,
            if truncates { 10 } else { 100 }
        );
    }
}

/// The processes a call of `m` woke.
fn woken(m: &mut Process) -> Woken {
    m.process.as_mut().unwrap().take_woken()
}

/// Lists `fd` in [`LIST`] for `events`, with `data`.
fn list(m: &mut Process, fd: u64, events: u32, data: u32) {
    let words = [events, data, 0].map(u32::to_le_bytes).concat();
    m.put(DATA, &words);
    let added = m.call(EPOLL_CTL, [LIST, 1, fd, DATA, 0, 0]);
    assert_eq!(added, (Outcome::Resume, 0));
}

/// A process that waits for a pipe holds nobody: another reads and writes a
/// file, waits for the same pipe, and writes to it, which wakes both.
#[test]
fn a_read_that_waits_holds_nobody() {
    let (mut m, mut other) = two(false);
    let read = [READS, BUFFER, 100, 0, 0, 0];
    assert_eq!(m.call(READ, read).0, Outcome::Block);
    let write = other.record(1, MOST, false);
    while other.step(write).is_none() {}
    assert_eq!(other.call(LSEEK, [LOG, 0, 0, 0, 0, 0]).1, 0);
    assert_eq!(other.call(READ, [LOG, BUFFER, 9, 0, 0, 0]).1, 9);
    // The end of a turn woke all that wait: it looks again, and waits.
    woken(&mut other);
    assert_eq!(m.call(READ, read).0, Outcome::Block);
    assert_eq!(other.call(READ, read).0, Outcome::Block);
    assert_eq!(other.call(WRITE, [WRITES, BUFFER, 5, 0, 0, 0]).1, 5);
    let woken = woken(&mut other);
    assert!(woken.contains(&1) && woken.contains(&2));
    // Its page is brought in before the pipe gives a byte.
    m.take_out(1, false);
    assert_eq!(m.call(READ, read).1, 5);
    assert_eq!(m.get(5), [1; 5]);
    assert_eq!(other.call(READ, read).0, Outcome::Block);
    // With no page to be had, what fits before it is read.
    assert_eq!(m.call(WRITE, [WRITES, BUFFER, 200, 0, 0, 0]).1, 200);
    m.take_out(2, true);
    let end = BUFFER + FRAME_SIZE;
    assert_eq!(m.call(READ, [READS, end, 100, 0, 0, 0]).1, -EFAULT);
    assert_eq!(m.call(READ, [READS, end - 50, 100, 0, 0, 0]).1, 50);
    assert_eq!(m.call(READ, read).1, 100);
    assert_eq!(m.call(READ, read).1, 50);
}

/// Another process writes to a pipe between any two pieces of a call that
/// waits for it, alone or beside a socket, or as the call asks the sockets:
/// it does not wait, or it is woken.
#[test]
fn what_gets_ready_in_between_is_seen() {
    const SOCKET: u64 = 8;
    const FDS: u64 = DATA + 0x100;
    let polled: Vec<u8> = [READS as u32, 1, SOCKET as u32, 1]
        .map(u32::to_le_bytes)
        .concat();
    let calls = [
        (READ, [READS, BUFFER, 100, 0, 0, 0]),
        (POLL, [FDS, 2, u64::MAX, 0, 0, 0]),
        (SELECT, [9, FDS, 0, 0, 0, 0]),
        (EPOLL_WAIT, [LIST, BUFFER, 8, u64::MAX, 0, 0]),
    ];
    // At a piece, or as the sockets are asked.
    for (call, at) in calls.iter().flat_map(|c| (0..8i32).map(move |at| (*c, at))) {
        let (mut m, other) = two(false);
        assert_eq!(m.call(SOCKETPAIR, [1, 1, 0, DATA, 0, 0]).1, 0);
        list(&mut m, READS, 1, 1);
        list(&mut m, SOCKET, 1, 2);
        match call.0 {
            SELECT => m.put(FDS, &(1u64 << READS | 1 << SOCKET).to_le_bytes()),
            _ => m.put(FDS, &polled),
        }
        let other = Rc::new(RefCell::new(other));
        let written = Rc::new(std::cell::Cell::new(false));
        let (second, there) = (other.clone(), written.clone());
        let change = move || {
            if !there.replace(true) {
                let write = [WRITES, BUFFER, 5, 0, 0, 0];
                assert_eq!(second.borrow_mut().call(WRITE, write).1, 5);
            }
        };
        if at == 7 {
            m.net.first = Some(Box::new(change));
        } else {
            let mut left = at;
            BETWEEN.set(Some(Box::new(move || {
                if left == 0 {
                    change();
                }
                left -= 1;
            })));
        }
        let (mut outcome, mut n) = m.call(call.0, call.1);
        BETWEEN.set(None);
        m.net.first = None;
        let mut other = other.borrow_mut();
        if !written.get() {
            assert_eq!(outcome, Outcome::Block);
            assert_eq!(other.call(WRITE, [WRITES, BUFFER, 5, 0, 0, 0]).1, 5);
        }
        if outcome == Outcome::Block {
            let told = woken(&mut m).contains(&1) || woken(&mut other).contains(&1);
            assert!(told, "{call:?} sleeps, written to at {at}");
            (outcome, n) = m.call(call.0, call.1);
        }
        assert_eq!(outcome, Outcome::Resume, "{call:?} at {at}");
        assert_eq!(n, if call.0 == READ { 5 } else { 1 });
    }
}

/// Two processes wait with one `epoll` instance: the event of a one-shot
/// entry goes to one of them. What is listed may be closed between two
/// pieces.
#[test]
fn a_one_shot_event_goes_to_one() {
    const ONE_SHOT: u32 = 1 << 30;
    let wait = [LIST, BUFFER, 8, 0, 0, 0];
    for at in 0..6i32 {
        let (mut m, other) = two(false);
        list(&mut m, READS, 1 | ONE_SHOT, 7);
        assert_eq!(m.call(WRITE, [WRITES, BUFFER, 5, 0, 0, 0]).1, 5);
        let other = Rc::new(RefCell::new(other));
        let got = Rc::new(std::cell::Cell::new(0));
        let (second, sum, mut left) = (other.clone(), got.clone(), at);
        BETWEEN.set(Some(Box::new(move || {
            if left == 0 {
                sum.set(second.borrow_mut().call(EPOLL_WAIT, wait).1);
            }
            left -= 1;
        })));
        let (_, first) = m.call(EPOLL_WAIT, wait);
        BETWEEN.set(None);
        let mut other = other.borrow_mut();
        let last = other.call(EPOLL_WAIT, wait).1;
        assert_eq!(first + got.get() + last, 1, "{at}");
        // An answer that cannot be given leaves it as it was.
        let words = [1 | ONE_SHOT, 7, 0].map(u32::to_le_bytes).concat();
        m.put(DATA, &words);
        assert_eq!(m.call(EPOLL_CTL, [LIST, 3, READS, DATA, 0, 0]).1, 0);
        let nowhere = [LIST, 0x1000, 8, 0, 0, 0];
        assert_eq!(m.call(EPOLL_WAIT, nowhere).1, -EFAULT);
        assert_eq!(m.call(EPOLL_WAIT, wait).1, 1);
    }
    for at in 0..6i32 {
        let (mut m, other) = two(false);
        list(&mut m, READS, 1, 7);
        let (mut other, mut left) = (other, at);
        assert_eq!(m.call(CLOSE, [READS, 0, 0, 0, 0, 0]).1, 0);
        BETWEEN.set(Some(Box::new(move || {
            if left == 0 {
                assert_eq!(other.call(CLOSE, [READS, 0, 0, 0, 0, 0]).1, 0);
            }
            left -= 1;
        })));
        assert_eq!(m.call(EPOLL_WAIT, wait), (Outcome::Resume, 0), "{at}");
        BETWEEN.set(None);
    }
}

/// Another process takes a one-shot event each time this one has seen it, and
/// asks for it again: the call gives up the CPU once that is wanted, looks
/// again when the thread runs next, however long it may wait, and has the
/// event once the other lets it.
#[test]
fn a_wait_that_finds_all_taken_gives_up_the_cpu() {
    const ONE_SHOT: u32 = 1 << 30;
    for timeout in [0, 1000, u64::MAX] {
        let mut gave_up = false;
        for armed in [true, false] {
            let wait = [LIST, BUFFER, 8, timeout, 0, 0];
            let (mut m, mut other) = two(false);
            list(&mut m, READS, 1 | ONE_SHOT, 7);
            assert_eq!(m.call(WRITE, [WRITES, BUFFER, 5, 0, 0, 0]).1, 5);
            let words = [1 | ONE_SHOT, 7, 0].map(u32::to_le_bytes).concat();
            other.put(DATA, &words);
            let mut armed = armed;
            if !armed {
                assert_eq!(other.call(EPOLL_WAIT, [LIST, BUFFER, 8, 0, 0, 0]).1, 1);
            }
            let rounds = Rc::new(std::cell::Cell::new(0));
            let count = rounds.clone();
            BETWEEN.set(Some(Box::new(move || {
                count.set(count.get() + 1);
                assert!(count.get() < 1000, "it never gives up the CPU");
                let (nr, args) = match armed {
                    true => (EPOLL_WAIT, [LIST, BUFFER, 8, 0, 0, 0]),
                    false => (EPOLL_CTL, [LIST, 3, READS, DATA, 0, 0]),
                };
                assert_eq!(other.call(nr, args).1, i64::from(armed));
                armed = !armed;
            })));
            m.services.wanted = true;
            let (outcome, _) = m.call(EPOLL_WAIT, wait);
            BETWEEN.set(None);
            if outcome == Outcome::Block && rounds.get() > 1 {
                assert_ne!(woken(&mut m), Woken::default(), "it looks again");
                gave_up = true;
            }
            assert_eq!(m.call(EPOLL_CTL, [LIST, 3, READS, DATA, 0, 0]).1, 0);
            assert_eq!(m.call(EPOLL_WAIT, wait).1, 1);
        }
        assert!(gave_up, "{timeout}");
    }
}

/// Two processes wait with one `epoll` instance: an edge goes to one of them,
/// and to the other if the first cannot be given it, also if the other waits
/// by then. A change is a new edge.
#[test]
fn an_edge_goes_to_one() {
    const EDGE: u32 = 1 << 31;
    let wait = [LIST, BUFFER, 8, 0, 0, 0];
    let write = [WRITES, BUFFER, 5, 0, 0, 0];
    for at in 0..6i32 {
        let (mut m, other) = two(false);
        list(&mut m, READS, 1 | EDGE, 7);
        assert_eq!(m.call(WRITE, write).1, 5);
        let other = Rc::new(RefCell::new(other));
        let got = Rc::new(std::cell::Cell::new(0));
        let (second, sum, mut left) = (other.clone(), got.clone(), at);
        BETWEEN.set(Some(Box::new(move || {
            if left == 0 {
                sum.set(second.borrow_mut().call(EPOLL_WAIT, wait).1);
            }
            left -= 1;
        })));
        let (_, first) = m.call(EPOLL_WAIT, wait);
        BETWEEN.set(None);
        let mut other = other.borrow_mut();
        let last = other.call(EPOLL_WAIT, wait).1;
        assert_eq!(first + got.get() + last, 1, "{at}");
        assert_eq!(m.call(WRITE, write).1, 5);
        assert_eq!(other.call(EPOLL_WAIT, wait).1, 1, "a new edge");
        assert_eq!(m.call(EPOLL_WAIT, wait).1, 0);
    }
    let (mut m, mut other) = two(false);
    list(&mut m, READS, 1 | EDGE, 7);
    assert_eq!(m.call(WRITE, write).1, 5);
    assert_eq!(m.call(EPOLL_WAIT, [LIST, 0x1000, 8, 0, 0, 0]).1, -EFAULT);
    assert_eq!(other.call(EPOLL_WAIT, wait).1, 1, "nobody had it");
    // It waits when the first one takes the edge, and is woken as that fails.
    assert_eq!(m.call(WRITE, write).1, 5);
    let waits = [LIST, BUFFER, 8, u64::MAX, 0, 0];
    let second = Rc::new(RefCell::new(other));
    let (o, mut left) = (second.clone(), 1);
    BETWEEN.set(Some(Box::new(move || {
        if left == 0 {
            let (outcome, _) = o.borrow_mut().call(EPOLL_WAIT, waits);
            assert_ne!(outcome, Outcome::Resume, "the first has it");
        }
        left -= 1;
    })));
    woken(&mut m);
    assert_eq!(m.call(EPOLL_WAIT, [LIST, 0x1000, 8, 0, 0, 0]).1, -EFAULT);
    BETWEEN.set(None);
    assert_ne!(woken(&mut m), Woken::default(), "it looks again");
    assert_eq!(second.borrow_mut().call(EPOLL_WAIT, wait).1, 1);
}

/// So does a socket's, of two processes on one network: one that is only
/// connected is reported once, and again when its peer sends.
#[test]
fn a_sockets_edge_goes_to_one() {
    const IN: u32 = 1;
    const OUT: u32 = 4;
    const EDGE: u32 = 1 << 31;
    const SOCKET: u64 = 8;
    let wait = [LIST, BUFFER, 8, 0, 0, 0];
    let (mut m, mut other) = two(false);
    assert_eq!(m.call(SOCKETPAIR, [1, 1, 0, DATA, 0, 0]).1, 0);
    list(&mut m, SOCKET, IN | OUT | EDGE, 7);
    assert_eq!(m.call(EPOLL_WAIT, wait).1, 1);
    assert_eq!(m.get(4), OUT.to_le_bytes());
    assert_eq!(m.call(EPOLL_WAIT, wait).1, 0, "nothing happens");
    std::mem::swap(&mut m.net, &mut other.net);
    assert_eq!(other.call(EPOLL_WAIT, wait).1, 0, "the other had it");
    std::mem::swap(&mut m.net, &mut other.net);
    assert_eq!(m.call(WRITE, [SOCKET + 1, BUFFER, 5, 0, 0, 0]).1, 5);
    std::mem::swap(&mut m.net, &mut other.net);
    assert_eq!(other.call(EPOLL_WAIT, wait).1, 1, "a new edge");
    assert_eq!(other.get(4), (IN | OUT).to_le_bytes());
    std::mem::swap(&mut m.net, &mut other.net);
    assert_eq!(m.call(EPOLL_WAIT, wait).1, 0);
}
