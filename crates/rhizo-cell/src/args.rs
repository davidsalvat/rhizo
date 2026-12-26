//! The strings and pointers a program gets from the one it replaces
//! (`execve`, design D4 of `add-cell-processes`): copied from the old
//! address space straight into the new one's stack, a piece at a time.
//! [`elf::build_stack`] does it at once for the few strings of a new cell.
//!
//! [`elf::build_stack`]: crate::elf::build_stack

use crate::elf::Aux;
use crate::memory::{self, Fault};
use crate::space::{self, Frames};
use crate::{STACK_LIMIT, STACK_TOP, USER_END};
use rhizo_hal::{PhysicalMemory, Tlb};
use rhizo_mm::paging::{EntryFormat, PageFlags, PageTable};
use rhizo_mm::{FRAME_SIZE, align_down};

/// Most bytes the strings and their pointers may take: a quarter of the
/// stack's limit, as on Linux.
pub const ARGS_LIMIT: u64 = STACK_LIMIT / 4;
/// Most bytes of one string, its end included, as on Linux: it bounds what
/// one piece does past its [`PIECE`].
pub const STRING_LIMIT: u64 = 128 << 10;
/// Where the strings end: 16 random bytes lie above them (`AT_RANDOM`).
const STRINGS_END: u64 = STACK_TOP - 16;
/// Work of one piece: a string or a pointer counts [`EACH`] bytes beside
/// its own.
const PIECE: u64 = 256 << 10;
const EACH: u64 = 256;

/// Why the strings cannot be passed on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArgsError {
    /// An address of the old program is not readable, or a string changed
    /// while it was copied (`EFAULT`).
    Fault,
    /// More than [`ARGS_LIMIT`], or a string of more than [`STRING_LIMIT`]
    /// (`E2BIG`).
    TooBig,
    /// No memory for the new stack (`ENOMEM`).
    OutOfMemory,
}

impl From<Fault> for ArgsError {
    fn from(_: Fault) -> Self {
        Self::Fault
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stage {
    CountArgv,
    CountEnvp,
    /// `done` strings, of `argc + envc`, are still to copy, the last first.
    Strings,
    /// `done` pointers are written, of `argc + envc`; the next string is at
    /// `at`.
    Pointers,
}

/// `argv` and `envp` on their way into a new program's stack.
#[derive(Debug)]
pub struct Args {
    stage: Stage,
    done: u64,
    /// The old program's arrays, each ended by a null pointer (or null).
    argv: u64,
    envp: u64,
    argc: u64,
    envc: u64,
    /// Lowest address of the strings copied so far.
    at: u64,
    /// The new stack is mapped from here up.
    mapped: u64,
    sp: u64,
}

impl Args {
    /// The arrays at `argv` and `envp` in the old program, with nothing read.
    pub fn new(argv: u64, envp: u64) -> Self {
        Self {
            stage: Stage::CountArgv,
            done: 0,
            argv,
            envp,
            argc: 0,
            envc: 0,
            at: STRINGS_END,
            mapped: STACK_TOP,
            sp: 0,
        }
    }

    /// Does the next piece, reading the old program's memory with `read`
    /// and mapping the stack of the new one in `new`. `script` is what takes
    /// the place of `argv[0]` for a script (its interpreter, argument and
    /// path, no zero in any), else empty. Returns the new stack pointer once all is there.
    /// After a failure `new` can only be given up.
    #[allow(clippy::too_many_arguments)]
    pub fn step<F: EntryFormat, M: PhysicalMemory>(
        &mut self,
        new: &PageTable<F>,
        mem: &mut M,
        tlb: &mut impl Tlb,
        frames: &mut impl Frames,
        read: &mut impl FnMut(&mut M, u64, &mut [u8]) -> Result<(), Fault>,
        script: &[&[u8]],
        aux: &Aux,
        random: [u8; 16],
    ) -> Result<Option<u64>, ArgsError> {
        let mut work = 0;
        while work < PIECE {
            work += EACH;
            match self.stage {
                Stage::CountArgv => {
                    if self.count(self.argv, mem, read)? {
                        self.argc = self.done;
                        (self.stage, self.done) = (Stage::CountEnvp, 0);
                    }
                }
                Stage::CountEnvp => {
                    if self.count(self.envp, mem, read)? {
                        self.envc = self.done;
                        (self.stage, self.done) = (Stage::Strings, self.argc + self.envc);
                    }
                }
                Stage::Strings if self.done > 0 => {
                    let i = self.done - 1;
                    self.done = i;
                    if i == 0 && self.argc > 0 && !script.is_empty() {
                        continue;
                    }
                    let slot = match i.checked_sub(self.argc) {
                        Some(i) => self.envp + i * 8,
                        None => self.argv + i * 8,
                    };
                    let mut addr = [0; 8];
                    read(mem, slot, &mut addr)?;
                    let addr = u64::from_le_bytes(addr);
                    let len = string_len(mem, read, addr, self.room().min(STRING_LIMIT))?
                        .ok_or(ArgsError::TooBig)?;
                    self.make_room(len + 1, new, mem, tlb, frames)?;
                    work += len;
                    // As long as it was measured, and ended here. Another
                    // cell may write to it meanwhile, in memory it shares: a
                    // zero inside would make two arguments of it.
                    memory::copy_to(new, mem, self.at + len, &[0])?;
                    let mut buf = [0; 512];
                    for from in (0..len).step_by(buf.len()) {
                        let part = &mut buf[..(len - from).min(512) as usize];
                        read(mem, addr + from, part)?;
                        if part.contains(&0) {
                            return Err(ArgsError::Fault);
                        }
                        memory::copy_to(new, mem, self.at + from, part)?;
                    }
                }
                Stage::Strings => {
                    // Without any, a program still gets an empty `argv[0]`,
                    // as on Linux.
                    let first: &[&[u8]] = match script {
                        [] if self.argc == 0 => &[b""],
                        _ => script,
                    };
                    self.argc =
                        self.argc.max(1) - u64::from(!first.is_empty()) + first.len() as u64;
                    for s in first.iter().rev() {
                        if s.len() as u64 >= self.room() {
                            return Err(ArgsError::TooBig);
                        }
                        self.make_room(s.len() as u64 + 1, new, mem, tlb, frames)?;
                        memory::copy_to(new, mem, self.at, s)?;
                    }
                    self.head(new, mem, tlb, frames, aux, random)?;
                    self.stage = Stage::Pointers;
                }
                Stage::Pointers if self.done == self.argc + self.envc => return Ok(Some(self.sp)),
                Stage::Pointers => {
                    // After `argc`, and the null pointer that ends `argv`.
                    let words = 1 + self.done + u64::from(self.done >= self.argc);
                    let at = self.at;
                    memory::copy_to(new, mem, self.sp + words * 8, &at.to_le_bytes())?;
                    let max = STRINGS_END - at;
                    let read = &mut |mem: &mut M, addr, out: &mut [u8]| {
                        memory::copy_from(new, mem, addr, out)
                    };
                    let len = string_len(mem, read, at, max)?.ok_or(ArgsError::Fault)? + 1;
                    self.at += len;
                    self.done += 1;
                    work += len;
                }
            }
        }
        Ok(None)
    }

    /// Counts the next pointer of `list`. Returns whether that was its end.
    fn count<M>(
        &mut self,
        list: u64,
        mem: &mut M,
        read: &mut impl FnMut(&mut M, u64, &mut [u8]) -> Result<(), Fault>,
    ) -> Result<bool, ArgsError> {
        if list == 0 {
            return Ok(true);
        }
        let mut word = [0; 8];
        let at = list.checked_add(self.done * 8).ok_or(ArgsError::Fault)?;
        read(mem, at, &mut word)?;
        if word == [0; 8] {
            return Ok(true);
        }
        self.done += 1;
        if (self.argc + self.done) * 8 > ARGS_LIMIT {
            return Err(ArgsError::TooBig);
        }
        Ok(false)
    }

    /// Bytes left for strings under [`ARGS_LIMIT`].
    fn room(&self) -> u64 {
        ARGS_LIMIT.saturating_sub((self.argc + self.envc) * 8 + STRINGS_END - self.at)
    }

    /// Moves `at` down by `len` bytes, with the pages from there up mapped
    /// and zero.
    fn make_room<F: EntryFormat>(
        &mut self,
        len: u64,
        new: &PageTable<F>,
        mem: &mut impl PhysicalMemory,
        tlb: &mut impl Tlb,
        frames: &mut impl Frames,
    ) -> Result<(), ArgsError> {
        self.at -= len;
        self.map_down_to(self.at, new, mem, tlb, frames)
    }

    fn map_down_to<F: EntryFormat>(
        &mut self,
        addr: u64,
        new: &PageTable<F>,
        mem: &mut impl PhysicalMemory,
        tlb: &mut impl Tlb,
        frames: &mut impl Frames,
    ) -> Result<(), ArgsError> {
        let rw = PageFlags::USER | PageFlags::WRITABLE | PageFlags::NO_EXECUTE;
        let low = align_down(addr, FRAME_SIZE);
        let len = self.mapped.saturating_sub(low);
        space::map_anonymous(new, mem, tlb, frames, low, len, rw)
            .map_err(|_| ArgsError::OutOfMemory)?;
        self.mapped -= len;
        Ok(())
    }

    /// Everything but the pointers, whose places stay zero: the random
    /// bytes, `argc` and the auxiliary vector.
    fn head<F: EntryFormat>(
        &mut self,
        new: &PageTable<F>,
        mem: &mut impl PhysicalMemory,
        tlb: &mut impl Tlb,
        frames: &mut impl Frames,
        aux: &Aux,
        random: [u8; 16],
    ) -> Result<(), ArgsError> {
        let all = aux.pairs();
        let aux = all.iter().filter(|(key, _)| aux.told(*key));
        let pointers = 1 + self.argc + 1 + self.envc + 1;
        let words = pointers + aux.clone().count() as u64 * 2;
        self.sp = align_down(self.at - words * 8, 16);
        self.map_down_to(self.sp, new, mem, tlb, frames)?;
        memory::copy_to(new, mem, STRINGS_END, &random)?;
        memory::copy_to(new, mem, self.sp, &self.argc.to_le_bytes())?;
        for (i, (key, value)) in aux.enumerate() {
            let at = self.sp + (pointers + i as u64 * 2) * 8;
            memory::copy_to(new, mem, at, &key.to_le_bytes())?;
            memory::copy_to(new, mem, at + 8, &value.to_le_bytes())?;
        }
        Ok(())
    }
}

/// Length of the string at `addr`, read with `read` up to a page's end at a
/// time; `None` when it is not shorter than `max`.
fn string_len<M>(
    mem: &mut M,
    read: &mut impl FnMut(&mut M, u64, &mut [u8]) -> Result<(), Fault>,
    addr: u64,
    max: u64,
) -> Result<Option<u64>, Fault> {
    let mut buf = [0; 128];
    let mut len = 0;
    while len < max {
        let at = addr.checked_add(len).ok_or(Fault(USER_END))?;
        let part = (FRAME_SIZE - at % FRAME_SIZE).min(128) as usize;
        read(mem, at, &mut buf[..part])?;
        if let Some(end) = buf[..part].iter().position(|&b| b == 0) {
            len += end as u64;
            return Ok(Some(len).filter(|&len| len < max));
        }
        len += part as u64;
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::CountingFrames;
    use proptest::collection::vec;
    use rhizo_hal::testing::{FakePhysicalMemory, RecordingTlb};
    use rhizo_mm::paging::Aarch64;
    use std::vec::Vec;

    const OLD: u64 = 0x10_0000;
    const AUX: Aux = Aux {
        phdr: 0x40_0040,
        phent: 56,
        phnum: 3,
        entry: 0x40_1000,
        base: Some(0x5000),
        hwcap: 0,
    };

    struct World {
        mem: FakePhysicalMemory,
        frames: CountingFrames,
        old: PageTable<Aarch64>,
        new: PageTable<Aarch64>,
        /// Where the next bytes of the old program go.
        next: u64,
    }

    impl World {
        /// An old program with `size` bytes of memory.
        fn new(size: u64) -> Self {
            let (mut mem, mut frames) = (FakePhysicalMemory::new(), CountingFrames::new(1024));
            let old = PageTable::new(&mut mem, &mut || frames.alloc()).unwrap();
            let new = PageTable::new(&mut mem, &mut || frames.alloc()).unwrap();
            let rw = PageFlags::USER | PageFlags::WRITABLE | PageFlags::NO_EXECUTE;
            let (tlb, len) = (
                &mut RecordingTlb::default(),
                size.next_multiple_of(FRAME_SIZE),
            );
            space::map_anonymous(&old, &mut mem, tlb, &mut frames, OLD, len, rw).unwrap();
            let next = OLD;
            Self {
                mem,
                frames,
                old,
                new,
                next,
            }
        }

        fn put(&mut self, bytes: &[u8]) -> u64 {
            let at = self.next;
            memory::copy_to(&self.old, &mut self.mem, at, bytes).unwrap();
            self.next += bytes.len() as u64;
            at
        }

        /// An array of `strings` in the old program.
        fn list(&mut self, strings: &[Vec<u8>]) -> u64 {
            let mut array = Vec::new();
            for s in strings {
                let at = self.put(&[s, &[0][..]].concat());
                array.extend(at.to_le_bytes());
            }
            array.extend([0; 8]);
            self.put(&array)
        }

        /// Every piece, and how many there were.
        fn run(&mut self, args: &mut Args, script: &[&[u8]]) -> Result<(u64, u32), ArgsError> {
            self.run_with(args, script, |_, _| {})
        }

        /// The same, with `change` called on what each read found.
        fn run_with(
            &mut self,
            args: &mut Args,
            script: &[&[u8]],
            mut change: impl FnMut(u64, &mut [u8]),
        ) -> Result<(u64, u32), ArgsError> {
            let old = &self.old;
            for pieces in 1.. {
                let sp = args.step(
                    &self.new,
                    &mut self.mem,
                    &mut RecordingTlb::default(),
                    &mut self.frames,
                    &mut |mem, addr, out| {
                        memory::copy_from(old, mem, addr, out)?;
                        change(addr, out);
                        Ok(())
                    },
                    script,
                    &AUX,
                    [9; 16],
                )?;
                if let Some(sp) = sp {
                    return Ok((sp, pieces));
                }
            }
            unreachable!()
        }

        fn word(&self, at: u64) -> u64 {
            let mut b = [0; 8];
            memory::copy_from(&self.new, &self.mem, at, &mut b).unwrap();
            u64::from_le_bytes(b)
        }

        /// The strings a new program finds from `at` on, up to a null
        /// pointer, and where that one is.
        fn strings(&self, mut at: u64) -> (Vec<Vec<u8>>, u64) {
            let mut all = Vec::new();
            while self.word(at) != 0 {
                let addr = self.word(at);
                let mut s = Vec::new();
                loop {
                    let mut part = [0; 64];
                    let from = addr + s.len() as u64;
                    let part = &mut part[..(64 - from % 64) as usize];
                    memory::copy_from(&self.new, &self.mem, from, part).unwrap();
                    let end = part.iter().position(|&b| b == 0);
                    s.extend(&part[..end.unwrap_or(part.len())]);
                    if end.is_some() {
                        break;
                    }
                }
                all.push(s);
                at += 8;
            }
            (all, at)
        }

        /// Checks the whole stack of a new program at `sp`.
        fn check(&self, sp: u64, argv: &[Vec<u8>], envp: &[Vec<u8>]) {
            assert_eq!(sp % 16, 0);
            assert_eq!(self.word(sp), argv.len() as u64);
            let (got, end) = self.strings(sp + 8);
            assert!(got == argv, "argv");
            let (got, end) = self.strings(end + 8);
            assert!(got == envp, "envp");
            let pairs: Vec<_> = (0..)
                .map(|i| (self.word(end + 8 + i * 16), self.word(end + 16 + i * 16)))
                .take_while(|&(key, _)| key != 0)
                .collect();
            let mut want = AUX.pairs().to_vec();
            want.retain(|&(key, _)| key != 0 && AUX.told(key));
            assert_eq!(pairs, want);
            assert_eq!(self.word(STACK_TOP - 16), 0x0909_0909_0909_0909);
            assert_eq!(self.word(STACK_TOP - 8), 0x0909_0909_0909_0909);
        }
    }

    proptest::proptest! {
        /// Whatever the strings, and whatever a script puts in place of the
        /// first, the new program finds them all.
        #[test]
        fn a_new_program_finds_every_string(
            argv in vec(vec(1u8..=255, 0..5000), 0..8),
            envp in vec(vec(1u8..=255, 0..700), 0..8),
            script in vec(vec(1u8..=255, 1..300), 0..4),
        ) {
            let mut w = World::new(64 << 10);
            let mut args = Args::new(w.list(&argv), w.list(&envp));
            let lead: Vec<&[u8]> = script.iter().map(|s| &s[..]).collect();
            let (sp, _) = w.run(&mut args, &lead).unwrap();
            let mut want = argv;
            if want.is_empty() {
                want.push(Vec::new());
            }
            if !script.is_empty() {
                want.splice(..1, script);
            }
            w.check(sp, &want, &envp);
        }
    }

    /// Null arrays are empty ones, as on Linux.
    #[test]
    fn null_arrays_are_empty() {
        let mut w = World::new(0);
        let (sp, _) = w.run(&mut Args::new(0, 0), &[]).unwrap();
        w.check(sp, &[Vec::new()], &[]);
    }

    /// The limit counts strings, their ends and their pointers, and
    /// pointers alone.
    #[test]
    fn the_limit_is_exact() {
        for more in [0, 1] {
            let mut w = World::new(ARGS_LIMIT + (8 << 10));
            let mut all = std::vec![std::vec![b'x'; 4096 - 9]; ARGS_LIMIT as usize / 4096];
            all[0].resize(4096 - 9 + more, b'y');
            let (argv, envp) = all.split_at(100);
            let mut args = Args::new(w.list(argv), w.list(envp));
            match w.run(&mut args, &[]) {
                Ok((sp, _)) if more == 0 => w.check(sp, argv, envp),
                got => assert_eq!((more, got), (1, Err(ArgsError::TooBig))),
            }
        }
        let n = ARGS_LIMIT / 8 + 1;
        let mut w = World::new((n + 1000) * 8);
        let list = w.put(&OLD.to_le_bytes().repeat(n as usize + 1000));
        let mut reads = 0;
        let got = w.run_with(&mut Args::new(list, 0), &[], |_, _| reads += 1);
        assert_eq!(got, Err(ArgsError::TooBig));
        assert_eq!(reads, n, "no array is read past the limit");
    }

    /// Many short strings take many pieces, a long one few.
    #[test]
    fn long_lists_come_in_pieces() {
        for (n, len, pieces) in [(5000, 0, 10..20), (100, 9000, 7..10)] {
            let mut w = World::new(ARGS_LIMIT);
            let all = std::vec![std::vec![b'x'; len]; n];
            let list = w.list(&all);
            let (sp, got) = w.run(&mut Args::new(list, 0), &[]).unwrap();
            assert!(pieces.contains(&got), "{got}");
            w.check(sp, &all, &[]);
        }
    }

    /// A string that changes after it was measured is still as long as it
    /// was; one that got a zero inside is refused, as its second half would
    /// be an argument of its own and move the others on.
    #[test]
    fn a_string_that_changes_keeps_its_bounds() {
        for (byte, want) in [(b'z', Ok(())), (0, Err(ArgsError::Fault))] {
            let mut w = World::new(FRAME_SIZE);
            let changed = w.put(b"abc\0");
            let next = w.put(b"next\0");
            let list = [changed.to_le_bytes(), next.to_le_bytes(), [0; 8]].concat();
            let list = w.put(&list);
            let mut reads = 0;
            let got = w.run_with(&mut Args::new(list, 0), &[], |addr, out| {
                if addr == changed {
                    reads += 1;
                    if reads == 2 {
                        out[1] = byte;
                    }
                }
            });
            assert_eq!(reads, 2, "it is measured and copied once");
            assert_eq!(got.map(|_| ()), want);
            if let Ok((sp, _)) = got {
                w.check(sp, &[b"azc".to_vec(), b"next".to_vec()], &[]);
            }
        }
    }

    /// One string takes at most [`STRING_LIMIT`], its end included.
    #[test]
    fn one_string_has_a_limit() {
        for (len, fits) in [(STRING_LIMIT - 1, true), (STRING_LIMIT, false)] {
            let mut w = World::new(STRING_LIMIT + FRAME_SIZE);
            let argv = [std::vec![b'x'; len as usize]];
            let list = w.list(&argv);
            match w.run(&mut Args::new(list, 0), &[]) {
                Ok((sp, _)) if fits => w.check(sp, &argv, &[]),
                got => assert_eq!((fits, got), (false, Err(ArgsError::TooBig))),
            }
        }
    }

    /// An array or a string that is not readable, whole, is a fault.
    #[test]
    fn what_cannot_be_read_is_a_fault() {
        let end = OLD + FRAME_SIZE;
        for (at, bytes) in [
            (OLD, end.to_le_bytes()),
            (OLD, (end - 1).to_le_bytes()),
            (OLD, u64::MAX.to_le_bytes()),
            (OLD, (1u64 << 63).to_le_bytes()),
            (end - 8, OLD.to_le_bytes()),
            (end - 4, [0; 8]),
            (u64::MAX - 3, [0; 8]),
            (USER_END - 4, [0; 8]),
        ] {
            let mut w = World::new(FRAME_SIZE);
            memory::copy_to(&w.old, &mut w.mem, end - 1, b"x").unwrap();
            let _ = memory::copy_to(&w.old, &mut w.mem, at, &bytes);
            for (argv, envp) in [(at, 0), (0, at)] {
                let got = w.run(&mut Args::new(argv, envp), &[]);
                assert_eq!(got, Err(ArgsError::Fault), "{at:#x} {bytes:x?}");
            }
        }
    }

    /// Wherever memory runs out, giving the new space up returns all of it.
    #[test]
    fn a_failure_leaves_nothing_behind() {
        let argv = [std::vec![b'a'; 9000], b"b".to_vec()];
        for more in 0.. {
            let mut w = World::new(16 << 10);
            let list = w.list(&argv);
            let before = w.frames.outstanding();
            w.frames.limit = before + more;
            let got = w.run(&mut Args::new(list, list), &[]);
            let World {
                mut mem,
                mut frames,
                new,
                ..
            } = w;
            space::destroy(new, &mut mem, &mut frames);
            assert_eq!(frames.outstanding(), before - 1, "the old program's");
            if got.is_ok() {
                assert!(more > 5);
                return;
            }
            assert_eq!(got, Err(ArgsError::OutOfMemory));
        }
    }
}
