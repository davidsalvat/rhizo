//! Hardware interfaces for the Rhizo kernel.
//!
//! Kernel core logic reaches hardware only through the traits in this crate.
//! The bootable kernel provides real implementations; host tests use the
//! in-memory doubles from the [`testing`] module (feature `testing`). This is
//! what lets the core run, and later be simulated deterministically, on the
//! host.

#![cfg_attr(not(any(test, feature = "testing")), no_std)]

use core::fmt;

pub mod index;

/// A byte-oriented output device, such as a serial port.
pub trait Console {
    /// Writes all bytes to the device, blocking until they are accepted.
    fn write_bytes(&mut self, bytes: &[u8]);
}

/// Adapter that lets any [`Console`] be used with `core::fmt` macros
/// (`write!`, `writeln!`).
#[derive(Debug)]
pub struct ConsoleWriter<'a, C: Console + ?Sized>(pub &'a mut C);

impl<C: Console + ?Sized> fmt::Write for ConsoleWriter<'_, C> {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        self.0.write_bytes(s.as_bytes());
        Ok(())
    }
}

/// How the machine (or virtual machine) should end.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExitStatus {
    /// Everything went as expected.
    Success,
    /// Something failed (a test, a panic, a fatal error).
    Failure,
}

/// Control over stopping the machine.
pub trait Power {
    /// Stops the machine, reporting `status` to whoever started it.
    fn exit(&mut self, status: ExitStatus) -> !;
}

/// A monotonically increasing counter of CPU cycles.
pub trait CycleCounter {
    /// Returns the current cycle count.
    fn cycles(&self) -> u64;
}

/// Access to physical memory by physical address.
///
/// The kernel implements this through its direct map; host tests use
/// [`testing::FakePhysicalMemory`]. Addresses passed to `read_u64` and
/// `write_u64` must be 8-byte aligned.
pub trait PhysicalMemory {
    /// Reads the 64-bit value stored at physical address `phys`.
    fn read_u64(&self, phys: u64) -> u64;

    /// Writes `value` at physical address `phys`.
    fn write_u64(&mut self, phys: u64, value: u64);

    /// Fills the 4 KiB frame starting at `frame` with zeros.
    fn zero_frame(&mut self, frame: u64) {
        for offset in (0..4096).step_by(8) {
            self.write_u64(frame + offset, 0);
        }
    }

    /// Whether the 4 KiB frame starting at `frame` holds only zeros.
    fn is_zero_frame(&self, frame: u64) -> bool {
        (0..4096).step_by(64).all(|line| {
            let words = (0..64).step_by(8);
            words.fold(0, |all, at| all | self.read_u64(frame + line + at)) == 0
        })
    }

    /// Fills the `len` bytes at physical address `phys`, both multiples of
    /// 8, with zeros: for less than a frame.
    fn zero(&mut self, phys: u64, len: u64) {
        for offset in (0..len).step_by(8) {
            self.write_u64(phys + offset, 0);
        }
    }

    /// Copies `out.len()` bytes starting at physical address `phys` (any
    /// alignment) into `out`.
    fn read_bytes(&self, phys: u64, out: &mut [u8]) {
        for (i, byte) in out.iter_mut().enumerate() {
            let p = phys + i as u64;
            *byte = (self.read_u64(p & !7) >> ((p & 7) * 8)) as u8;
        }
    }

    /// Copies whole 4 KiB pages starting at physical address `phys` into
    /// `out`, whose length is a multiple of 4 KiB: the same bytes as
    /// [`Self::read_bytes`], for implementations with a faster page copy
    /// (the kernel's, change `fast-mem-primitives`).
    fn read_pages(&self, phys: u64, out: &mut [u8]) {
        self.read_bytes(phys, out);
    }

    /// The `len` bytes at physical address `phys`, read in place where the
    /// implementation maps physical memory (the kernel's direct map), so a
    /// caller copies them once; `None` where it does not, to read them with
    /// [`Self::read_pages`]. The caller owns the range and does not write
    /// it while it reads the slice.
    fn bytes_at(&self, phys: u64, len: usize) -> Option<&[u8]> {
        let _ = (phys, len);
        None
    }

    /// Copies `data`, whose length is a multiple of 4 KiB, to physical
    /// address `phys`: [`Self::write_bytes`] for whole pages.
    fn write_pages(&mut self, phys: u64, data: &[u8]) {
        self.write_bytes(phys, data);
    }

    /// Copies `len` bytes from physical address `from` to `to` (ranges that
    /// do not overlap, any alignment).
    fn copy(&mut self, from: u64, to: u64, len: u64) {
        let mut buf = [0u8; 512];
        let mut done = 0;
        while done < len {
            let n = (len - done).min(buf.len() as u64) as usize;
            self.read_bytes(from + done, &mut buf[..n]);
            self.write_bytes(to + done, &buf[..n]);
            done += n as u64;
        }
    }

    /// Copies `data` to physical address `phys` (any alignment).
    fn write_bytes(&mut self, phys: u64, data: &[u8]) {
        for (i, &byte) in data.iter().enumerate() {
            let p = phys + i as u64;
            let shift = (p & 7) * 8;
            let word = self.read_u64(p & !7);
            self.write_u64(p & !7, (word & !(0xff << shift)) | ((byte as u64) << shift));
        }
    }
}

/// A hardware source of unpredictable bits: a random-number instruction
/// (RDSEED, RDRAND, RNDR) or device. Core logic never reads one directly:
/// it is given what the source produced, so it stays deterministic on the
/// host.
pub trait Entropy {
    /// Fills `out` with unpredictable bytes; `false` if the source is
    /// missing or failed, and `out` must not be relied on.
    fn fill(&mut self, out: &mut [u8]) -> bool;
}

/// The processor's cache of address translations.
pub trait Tlb {
    /// Invalidates any cached translation for the page containing `virt`.
    fn flush_page(&mut self, virt: u64);
    /// [`flush_page`](Self::flush_page) of `count` 4 KiB pages from
    /// `virt`, for an implementation to do in one go.
    fn flush_pages(&mut self, virt: u64, count: u64) {
        for i in 0..count {
            self.flush_page(virt + i * 4096);
        }
    }
    /// [`flush_page`](Self::flush_page) of the 4 KiB pages from `virt`
    /// whose bits are set in `parts` (bit `i`: `virt + i * 4 KiB`), for an
    /// implementation to do in one go: the parts of one group of a split
    /// 2 MiB page, not in a row (design D6 of `cow-groups`).
    fn flush_some(&mut self, virt: u64, parts: u8) {
        for i in 0..8 {
            if parts & (1 << i) != 0 {
                self.flush_page(virt + i * 4096);
            }
        }
    }
}

/// The registers of a memory-mapped device: little endian, at byte offsets
/// from its base. Each register is accessed with its own width (virtio-pci
/// has 8- and 16-bit registers next to 32-bit ones).
pub trait DeviceRegisters {
    /// Reads the 32-bit register at `offset`.
    fn read32(&mut self, offset: usize) -> u32;
    /// Writes `value` to the 32-bit register at `offset`.
    fn write32(&mut self, offset: usize, value: u32);
    /// Reads the 16-bit register at `offset`.
    fn read16(&mut self, offset: usize) -> u16;
    /// Writes `value` to the 16-bit register at `offset`.
    fn write16(&mut self, offset: usize, value: u16);
    /// Reads the 8-bit register at `offset`.
    fn read8(&mut self, offset: usize) -> u8;
    /// Writes `value` to the 8-bit register at `offset`.
    fn write8(&mut self, offset: usize, value: u8);
    /// Orders memory accesses: what was written to memory before is seen
    /// by the device before any later register access, and what the device
    /// wrote before is seen by later reads.
    fn barrier(&mut self);
}

/// A network card: sends and receives Ethernet frames. Whoever does either
/// calls [`flush`](NetLink::flush) after.
pub trait NetLink {
    /// The card's MAC address.
    fn mac(&self) -> [u8; 6];
    /// Queues `frame` for sending; `false` if the card has no room now (the
    /// frame is dropped, as a full wire would).
    fn send(&mut self, frame: &[u8]) -> bool;
    /// Hands the next received frame to `take`; `false` if none is waiting.
    fn recv(&mut self, take: &mut dyn FnMut(&[u8])) -> bool;
    /// Tells the card of every frame queued and every buffer given back that
    /// it was not told of yet: until then they may wait.
    fn flush(&mut self);
}

/// A link to an accelerator broker (change `add-accelerators`): request
/// frames out, completion frames in. The broker runs outside the VM; the
/// frames are `rhizo-accel`'s.
pub trait AcceleratorLink {
    /// Queues one request frame; `false` if the link has no room now.
    fn send(&mut self, frame: &[u8]) -> bool;
    /// Hands the next completion frame to `take`; `false` if none waits.
    fn recv(&mut self, take: &mut dyn FnMut(&[u8])) -> bool;
}

/// In-memory test doubles for host tests.
#[cfg(any(test, feature = "testing"))]
pub mod testing {
    use super::{AcceleratorLink, Console, CycleCounter, Entropy, NetLink, PhysicalMemory, Tlb};
    use std::cell::Cell;
    use std::collections::{BTreeMap, VecDeque};
    use std::string::String;
    use std::vec::Vec;

    /// A network card whose wire is two queues: what it sends goes to
    /// `sent`, what is put in `inbox` it receives.
    #[derive(Debug, Default)]
    pub struct QueueLink {
        pub mac: [u8; 6],
        pub sent: VecDeque<Vec<u8>>,
        /// Frames of `sent`, or taken from `inbox`, since the last flush.
        pub untold: usize,
        pub inbox: VecDeque<Vec<u8>>,
    }

    impl NetLink for QueueLink {
        fn mac(&self) -> [u8; 6] {
            self.mac
        }
        fn send(&mut self, frame: &[u8]) -> bool {
            self.untold += 1;
            self.sent.push_back(frame.to_vec());
            true
        }
        fn recv(&mut self, take: &mut dyn FnMut(&[u8])) -> bool {
            match self.inbox.pop_front() {
                Some(frame) => {
                    self.untold += 1;
                    take(&frame);
                    true
                }
                None => false,
            }
        }
        fn flush(&mut self) {
            self.untold = 0;
        }
    }

    /// An accelerator link whose wire is two queues: request frames go to
    /// `sent`, completions put in `inbox` are received.
    #[derive(Debug, Default)]
    pub struct QueueAccelLink {
        pub sent: VecDeque<Vec<u8>>,
        pub inbox: VecDeque<Vec<u8>>,
    }

    impl AcceleratorLink for QueueAccelLink {
        fn send(&mut self, frame: &[u8]) -> bool {
            self.sent.push_back(frame.to_vec());
            true
        }
        fn recv(&mut self, take: &mut dyn FnMut(&[u8])) -> bool {
            match self.inbox.pop_front() {
                Some(frame) => {
                    take(&frame);
                    true
                }
                None => false,
            }
        }
    }

    /// Bytes of device memory one token's KV record takes in a
    /// [`FakeAccelerator`]: the token (`u32`, little endian), then 12
    /// bytes that are a function of the model, the position and the token.
    pub const FAKE_KV_BYTES: usize = 16;

    /// What a [`FakeAccelerator`] refuses; a refused operation changes
    /// nothing.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum FakeError {
        /// The fake serves no model with this fingerprint.
        NoModel,
        /// No open session has this number.
        NoSession,
        /// The device memory limit would be passed.
        OutOfMemory,
        /// The device is lost until the broker restarts.
        DeviceLost,
        /// KV bytes that this model did not produce.
        Corrupt,
    }

    #[derive(Debug, Clone)]
    struct FakeSession {
        model: [u8; 32],
        tokens: Vec<u32>,
        state: u64,
    }

    /// A deterministic accelerator engine in memory, the one a fake broker
    /// runs: a toy model whose next token is a hash of the model and the
    /// context, KV records whose bytes are a function of (model, position,
    /// token), a device memory limit, a count of the tokens it prefilled
    /// (so a test sees that a restored session needs no new prefill), and
    /// injected failures (device lost, broker restart).
    #[derive(Debug, Clone)]
    pub struct FakeAccelerator {
        /// Fingerprints of the models it serves.
        pub models: Vec<[u8; 32]>,
        /// Device memory, in bytes, all sessions' KV records may take.
        pub mem_limit: u64,
        sessions: BTreeMap<u32, FakeSession>,
        next: u32,
        prefilled: u64,
        lost: bool,
    }

    fn mix(a: u64, b: u64) -> u64 {
        let mut z = (a ^ b.rotate_left(29)).wrapping_add(0x9e37_79b9_7f4a_7c15);
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    fn seed(model: &[u8; 32]) -> u64 {
        model
            .chunks(8)
            .fold(0, |h, c| mix(h, u64::from_le_bytes(c.try_into().unwrap())))
    }

    impl FakeSession {
        /// Appends the tokens of KV records that follow its context;
        /// changes nothing if one is not this model's.
        fn take(&mut self, kv: &[u8]) -> Result<(), FakeError> {
            if !kv.len().is_multiple_of(FAKE_KV_BYTES) {
                return Err(FakeError::Corrupt);
            }
            let (mut tokens, mut state) = (self.tokens.clone(), self.state);
            for record in kv.chunks(FAKE_KV_BYTES) {
                let token = u32::from_le_bytes(record[..4].try_into().unwrap());
                if record != kv_record(&self.model, tokens.len(), token) {
                    return Err(FakeError::Corrupt);
                }
                tokens.push(token);
                state = mix(state, u64::from(token));
            }
            (self.tokens, self.state) = (tokens, state);
            Ok(())
        }
    }

    fn kv_record(model: &[u8; 32], pos: usize, token: u32) -> [u8; FAKE_KV_BYTES] {
        let h = mix(mix(seed(model), pos as u64), u64::from(token));
        let mut out = [0; FAKE_KV_BYTES];
        out[..4].copy_from_slice(&token.to_le_bytes());
        out[4..12].copy_from_slice(&h.to_le_bytes());
        out[12..].copy_from_slice(&(mix(h, 1) as u32).to_le_bytes());
        out
    }

    impl FakeAccelerator {
        /// Size of the toy model's vocabulary.
        pub const VOCAB: u32 = 32_000;

        /// An engine serving `models`, with `mem_limit` bytes of device
        /// memory.
        pub fn new(models: Vec<[u8; 32]>, mem_limit: u64) -> Self {
            Self {
                models,
                mem_limit,
                sessions: BTreeMap::new(),
                next: 1,
                prefilled: 0,
                lost: false,
            }
        }

        /// Tokens computed by prefill since the engine was made, across
        /// restarts.
        pub fn prefilled(&self) -> u64 {
            self.prefilled
        }

        /// Device memory the open sessions' KV records take.
        pub fn used(&self) -> u64 {
            self.sessions
                .values()
                .map(|s| s.tokens.len() as u64)
                .sum::<u64>()
                * FAKE_KV_BYTES as u64
        }

        fn ready(&self) -> Result<(), FakeError> {
            if self.lost {
                Err(FakeError::DeviceLost)
            } else {
                Ok(())
            }
        }

        fn fits(&self, more: usize) -> Result<(), FakeError> {
            let more = (more as u64).saturating_mul(FAKE_KV_BYTES as u64);
            if self.used().saturating_add(more) > self.mem_limit {
                return Err(FakeError::OutOfMemory);
            }
            Ok(())
        }

        fn session(&mut self, id: u32) -> Result<&mut FakeSession, FakeError> {
            self.ready()?;
            self.sessions.get_mut(&id).ok_or(FakeError::NoSession)
        }

        fn insert(&mut self, session: FakeSession) -> u32 {
            let id = self.next;
            self.next += 1;
            self.sessions.insert(id, session);
            id
        }

        /// Opens an empty session on `model`; its number is never reused.
        pub fn open(&mut self, model: [u8; 32]) -> Result<u32, FakeError> {
            self.ready()?;
            if !self.models.contains(&model) {
                return Err(FakeError::NoModel);
            }
            let state = seed(&model);
            Ok(self.insert(FakeSession {
                model,
                tokens: Vec::new(),
                state,
            }))
        }

        /// Prefills `tokens` at the end of the session's context.
        pub fn append(&mut self, id: u32, tokens: &[u32]) -> Result<(), FakeError> {
            self.session(id)?;
            self.fits(tokens.len())?;
            let session = self.session(id)?;
            for &token in tokens {
                session.tokens.push(token);
                session.state = mix(session.state, u64::from(token));
            }
            self.prefilled += tokens.len() as u64;
            Ok(())
        }

        /// Generates `max` tokens, each the toy model's next token for the
        /// context so far, and appends them to the context.
        pub fn generate(&mut self, id: u32, max: u32) -> Result<Vec<u32>, FakeError> {
            self.session(id)?;
            self.fits(max as usize)?;
            let session = self.session(id)?;
            let out: Vec<u32> = (0..max)
                .map(|_| {
                    let token = (session.state % u64::from(Self::VOCAB)) as u32;
                    session.tokens.push(token);
                    session.state = mix(session.state, u64::from(token));
                    token
                })
                .collect();
            Ok(out)
        }

        /// Appends `tokens`, then generates `max` after them; neither if
        /// both do not fit.
        pub fn turn(&mut self, id: u32, tokens: &[u32], max: u32) -> Result<Vec<u32>, FakeError> {
            self.session(id)?;
            self.fits(tokens.len().saturating_add(max as usize))?;
            self.append(id, tokens)?;
            self.generate(id, max)
        }

        /// The session's KV records, one per token of its context.
        pub fn kv(&mut self, id: u32) -> Result<Vec<u8>, FakeError> {
            let session = self.session(id)?;
            Ok(session
                .tokens
                .iter()
                .enumerate()
                .flat_map(|(pos, &t)| kv_record(&session.model, pos, t))
                .collect())
        }

        /// Opens a session on `model` from KV records [`Self::kv`] gave,
        /// without prefilling them.
        pub fn restore(&mut self, model: [u8; 32], kv: &[u8]) -> Result<u32, FakeError> {
            self.ready()?;
            if !self.models.contains(&model) {
                return Err(FakeError::NoModel);
            }
            let mut session = FakeSession {
                model,
                tokens: Vec::new(),
                state: seed(&model),
            };
            session.take(kv)?;
            self.fits(session.tokens.len())?;
            Ok(self.insert(session))
        }

        /// Appends KV records to the session's context without prefilling
        /// them: records [`Self::kv`] gave for the positions that follow
        /// its context, of a session on its model.
        pub fn import(&mut self, id: u32, kv: &[u8]) -> Result<(), FakeError> {
            let mut session = self.session(id)?.clone();
            session.take(kv)?;
            self.fits(kv.len() / FAKE_KV_BYTES)?;
            self.sessions.insert(id, session);
            Ok(())
        }

        /// Closes a session and frees its KV records.
        pub fn close(&mut self, id: u32) -> Result<(), FakeError> {
            self.session(id)?;
            self.sessions.remove(&id);
            Ok(())
        }

        /// Injects a lost device: every session is gone and every
        /// operation fails with [`FakeError::DeviceLost`] until
        /// [`Self::restart`].
        pub fn lose_device(&mut self) {
            self.sessions.clear();
            self.lost = true;
        }

        /// Injects a broker restart: every session is gone, the device
        /// works again, the prefill count stays.
        pub fn restart(&mut self) {
            self.sessions.clear();
            self.lost = false;
        }
    }

    /// A console that records everything written to it.
    #[derive(Debug, Default)]
    pub struct RecordingConsole {
        bytes: Vec<u8>,
    }

    impl RecordingConsole {
        /// Creates an empty recording console.
        pub fn new() -> Self {
            Self::default()
        }

        /// Returns the raw bytes written so far.
        pub fn bytes(&self) -> &[u8] {
            &self.bytes
        }

        /// Returns the output written so far as text (lossy UTF-8).
        pub fn text(&self) -> String {
            String::from_utf8_lossy(&self.bytes).into_owned()
        }
    }

    impl Console for RecordingConsole {
        fn write_bytes(&mut self, bytes: &[u8]) {
            self.bytes.extend_from_slice(bytes);
        }
    }

    /// A cycle counter whose value is set by the test.
    #[derive(Debug, Default)]
    pub struct ManualCycleCounter {
        now: Cell<u64>,
    }

    impl ManualCycleCounter {
        /// Creates a counter starting at `start`.
        pub fn new(start: u64) -> Self {
            Self {
                now: Cell::new(start),
            }
        }

        /// Moves the counter forward by `delta` cycles.
        pub fn advance(&self, delta: u64) {
            self.now.set(self.now.get() + delta);
        }
    }

    impl CycleCounter for ManualCycleCounter {
        fn cycles(&self) -> u64 {
            self.now.get()
        }
    }

    /// Sparse physical memory: every address reads as zero until written.
    /// Comparable, so a test can check that nothing changed.
    #[derive(Debug, Default, Clone, PartialEq, Eq)]
    pub struct FakePhysicalMemory {
        words: BTreeMap<u64, u64>,
    }

    impl FakePhysicalMemory {
        /// Creates an empty (all-zero) physical memory.
        pub fn new() -> Self {
            Self::default()
        }

        /// Number of 64-bit words holding a non-zero value.
        pub fn nonzero_words(&self) -> usize {
            self.words.values().filter(|&&v| v != 0).count()
        }
    }

    impl PhysicalMemory for FakePhysicalMemory {
        fn read_u64(&self, phys: u64) -> u64 {
            assert_eq!(phys % 8, 0, "unaligned physical read at {phys:#x}");
            self.words.get(&phys).copied().unwrap_or(0)
        }

        fn write_u64(&mut self, phys: u64, value: u64) {
            assert_eq!(phys % 8, 0, "unaligned physical write at {phys:#x}");
            if value == 0 {
                self.words.remove(&phys);
            } else {
                self.words.insert(phys, value);
            }
        }

        /// The words written only: most are zero already, and tests zero
        /// pages by the thousand.
        fn zero_frame(&mut self, frame: u64) {
            assert_eq!(frame % 8, 0, "unaligned physical write at {frame:#x}");
            while let Some((&at, _)) = self.words.range(frame..frame + 4096).next() {
                self.words.remove(&at);
            }
        }

        fn is_zero_frame(&self, frame: u64) -> bool {
            assert_eq!(frame % 8, 0, "unaligned physical read at {frame:#x}");
            self.words.range(frame..frame + 4096).all(|(_, &w)| w == 0)
        }

        /// Word by word, the words written only: copying 2 MiB pages
        /// byte by byte made the tests that copy them slow.
        fn copy(&mut self, from: u64, to: u64, len: u64) {
            if !(from | to | len).is_multiple_of(8) {
                let mut buf = std::vec![0u8; len as usize];
                self.read_bytes(from, &mut buf);
                return self.write_bytes(to, &buf);
            }
            let old: Vec<u64> = self.words.range(to..to + len).map(|(&a, _)| a).collect();
            for at in old {
                self.words.remove(&at);
            }
            let new: Vec<(u64, u64)> = self
                .words
                .range(from..from + len)
                .map(|(&at, &v)| (at - from + to, v))
                .collect();
            self.words.extend(new);
        }
    }

    /// An entropy source whose bytes the test chooses: `Some(b)` gives `b`,
    /// `b + 1`, ... (wrapping), `None` is a missing source.
    #[derive(Debug, Default)]
    pub struct FakeEntropy(pub Option<u8>);

    impl Entropy for FakeEntropy {
        fn fill(&mut self, out: &mut [u8]) -> bool {
            let Some(next) = self.0.as_mut() else {
                return false;
            };
            for byte in out {
                *byte = *next;
                *next = next.wrapping_add(1);
            }
            true
        }
    }

    /// A TLB that records every flushed page.
    #[derive(Debug, Default)]
    pub struct RecordingTlb {
        /// Pages flushed so far, in order.
        pub flushed: Vec<u64>,
    }

    impl Tlb for RecordingTlb {
        fn flush_page(&mut self, virt: u64) {
            self.flushed.push(virt);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::testing::{
        FAKE_KV_BYTES, FakeAccelerator, FakeError, FakePhysicalMemory, ManualCycleCounter,
        QueueAccelLink, QueueLink, RecordingConsole, RecordingTlb,
    };
    use super::*;
    use core::fmt::Write;

    #[test]
    fn flush_some_flushes_exactly_the_parts_given() {
        let mut tlb = RecordingTlb::default();
        tlb.flush_some(0x40_0000, 0b1010_0101);
        assert_eq!(tlb.flushed, [0x40_0000, 0x40_2000, 0x40_5000, 0x40_7000]);
        tlb.flush_some(0x40_8000, 0);
        tlb.flush_some(0x40_8000, 0x80);
        assert_eq!(tlb.flushed[4..], [0x40_f000]);
    }

    #[test]
    fn byte_copies_work_at_any_alignment() {
        let mut mem = FakePhysicalMemory::new();
        mem.write_bytes(0x1003, b"rhizo cells!");
        let mut back = [0u8; 12];
        mem.read_bytes(0x1003, &mut back);
        assert_eq!(&back, b"rhizo cells!");
        assert_eq!(
            mem.read_u64(0x1000) >> 24,
            u64::from_le_bytes(*b"rhizo\0\0\0")
        );
    }

    #[test]
    fn whole_pages_read_back_from_any_buffer_offset() {
        let mut mem = FakePhysicalMemory::new();
        let data: Vec<u8> = (0..2 * 4096 + 7).map(|i| (i * 31 % 251) as u8).collect();
        for skip in 0..8 {
            mem.write_pages(0x2000, &data[skip..skip + 2 * 4096]);
            let mut back = vec![0u8; 2 * 4096 + 7];
            mem.read_pages(0x2000, &mut back[7 - skip..7 - skip + 2 * 4096]);
            assert_eq!(
                back[7 - skip..7 - skip + 2 * 4096],
                data[skip..skip + 2 * 4096]
            );
        }
    }

    #[test]
    fn copies_move_any_length_between_ranges() {
        let mut mem = FakePhysicalMemory::new();
        let data: Vec<u8> = (0..1500u32).map(|i| (i * 7) as u8).collect();
        mem.write_bytes(0x1001, &data);
        mem.copy(0x1001, 0x8003, data.len() as u64);
        let mut back = vec![0u8; data.len() + 1];
        mem.read_bytes(0x8003, &mut back);
        assert_eq!(&back[..data.len()], &data[..]);
        assert_eq!(back[data.len()], 0, "nothing past the end");
    }

    #[test]
    fn recording_console_reads_back_exact_bytes() {
        let mut console = RecordingConsole::new();
        console.write_bytes(b"hello\n");
        console.write_bytes(&[0x00, 0xff]);
        assert_eq!(console.bytes(), b"hello\n\x00\xff");
    }

    #[test]
    fn console_writer_supports_formatting() {
        let mut console = RecordingConsole::new();
        write!(ConsoleWriter(&mut console), "{}-{:x}", 42, 255).unwrap();
        assert_eq!(console.text(), "42-ff");
    }

    #[test]
    fn fake_physical_memory_reads_back_and_zeroes_frames() {
        let mut mem = FakePhysicalMemory::new();
        assert_eq!(mem.read_u64(0x1000), 0);
        mem.write_u64(0x1008, 0xdead_beef);
        mem.write_u64(0x2000, 7);
        assert_eq!(mem.read_u64(0x1008), 0xdead_beef);
        mem.zero_frame(0x1000);
        assert_eq!(mem.read_u64(0x1008), 0);
        assert_eq!(mem.read_u64(0x2000), 7);
        assert_eq!(mem.nonzero_words(), 1);
    }

    #[test]
    fn recording_tlb_records_flushes() {
        let mut tlb = RecordingTlb::default();
        tlb.flush_page(0x4000);
        tlb.flush_page(0x8000);
        assert_eq!(tlb.flushed, vec![0x4000, 0x8000]);
    }

    #[test]
    fn queue_link_moves_frames() {
        let mut link = QueueLink::default();
        assert!(link.send(b"out"));
        assert_eq!(link.sent.pop_front().unwrap(), b"out");
        link.inbox.push_back(b"in".to_vec());
        let mut got = Vec::new();
        assert!(link.recv(&mut |f| got.extend_from_slice(f)));
        assert_eq!(got, b"in");
        assert!(!link.recv(&mut |_| {}));
    }

    #[test]
    fn manual_cycle_counter_advances() {
        let counter = ManualCycleCounter::new(10);
        assert_eq!(counter.cycles(), 10);
        counter.advance(5);
        assert_eq!(counter.cycles(), 15);
    }

    const MODEL: [u8; 32] = [7; 32];
    const OTHER: [u8; 32] = [9; 32];

    fn fake() -> FakeAccelerator {
        FakeAccelerator::new(vec![MODEL, OTHER], 1 << 20)
    }

    #[test]
    fn queue_accel_link_moves_frames() {
        let mut link = QueueAccelLink::default();
        assert!(link.send(b"open"));
        assert_eq!(link.sent.pop_front().unwrap(), b"open");
        link.inbox.push_back(b"opened".to_vec());
        let mut got = Vec::new();
        assert!(link.recv(&mut |f| got.extend_from_slice(f)));
        assert_eq!(got, b"opened");
        assert!(!link.recv(&mut |_| {}));
    }

    #[test]
    fn fake_accelerator_generates_the_same_tokens_for_the_same_context() {
        let (mut a, mut b) = (fake(), fake());
        let (sa, sb) = (a.open(MODEL).unwrap(), b.open(MODEL).unwrap());
        a.append(sa, &[1, 2, 3]).unwrap();
        b.append(sb, &[1, 2, 3]).unwrap();
        let tokens = a.generate(sa, 8).unwrap();
        assert_eq!(tokens.len(), 8);
        assert!(tokens.iter().all(|&t| t < FakeAccelerator::VOCAB));
        assert_eq!(b.generate(sb, 8).unwrap(), tokens);

        let other = a.open(OTHER).unwrap();
        a.append(other, &[1, 2, 3]).unwrap();
        assert_ne!(a.generate(other, 8).unwrap(), tokens, "the model matters");
        let longer = a.open(MODEL).unwrap();
        a.append(longer, &[1, 2, 3, 4]).unwrap();
        assert_ne!(
            a.generate(longer, 8).unwrap(),
            tokens,
            "the context matters"
        );
        assert_eq!(a.prefilled(), 3 + 3 + 4, "generation is not prefill");
    }

    #[test]
    fn fake_accelerator_kv_bytes_depend_on_model_position_and_token() {
        let mut acc = fake();
        let (s1, s2, s3) = (
            acc.open(MODEL).unwrap(),
            acc.open(MODEL).unwrap(),
            acc.open(OTHER).unwrap(),
        );
        for s in [s1, s2, s3] {
            acc.append(s, &[5, 5]).unwrap();
        }
        let kv = acc.kv(s1).unwrap();
        assert_eq!(kv.len(), 2 * FAKE_KV_BYTES);
        assert_eq!(acc.kv(s2).unwrap(), kv);
        assert_ne!(acc.kv(s3).unwrap(), kv);
        assert_ne!(kv[..FAKE_KV_BYTES], kv[FAKE_KV_BYTES..], "position matters");
    }

    #[test]
    fn fake_accelerator_restores_kv_without_prefilling_it() {
        let mut acc = fake();
        let s = acc.open(MODEL).unwrap();
        acc.append(s, &[10, 20, 30, 40]).unwrap();
        let kv = acc.kv(s).unwrap();
        let expected = acc.generate(s, 6).unwrap();
        acc.restart();

        let before = acc.prefilled();
        let back = acc.restore(MODEL, &kv).unwrap();
        assert_eq!(acc.prefilled(), before, "no re-prefill");
        assert_eq!(acc.used(), 4 * FAKE_KV_BYTES as u64);
        assert_eq!(acc.generate(back, 6).unwrap(), expected);
    }

    #[test]
    fn fake_accelerator_refuses_foreign_kv_and_changes_nothing() {
        let mut acc = fake();
        let s = acc.open(MODEL).unwrap();
        acc.append(s, &[1, 2]).unwrap();
        let mut kv = acc.kv(s).unwrap();
        let mut before = acc.clone();
        assert_eq!(acc.restore(OTHER, &kv), Err(FakeError::Corrupt));
        assert_eq!(acc.restore(MODEL, &kv[1..]), Err(FakeError::Corrupt));
        assert_eq!(acc.restore([0; 32], &kv), Err(FakeError::NoModel));
        kv[20] ^= 1;
        assert_eq!(acc.restore(MODEL, &kv), Err(FakeError::Corrupt));
        assert_eq!(acc.used(), before.used());
        assert_eq!(acc.open(MODEL).unwrap(), before.open(MODEL).unwrap());
    }

    #[test]
    fn fake_accelerator_imports_kv_after_a_context_without_prefilling_it() {
        let mut acc = fake();
        let s = acc.open(MODEL).unwrap();
        acc.append(s, &[10, 20, 30, 40]).unwrap();
        let kv = acc.kv(s).unwrap();
        let expected = acc.generate(s, 6).unwrap();
        acc.restart();

        // The first two records, then the last two after them.
        let before = acc.prefilled();
        let back = acc.open(MODEL).unwrap();
        acc.import(back, &kv[..2 * FAKE_KV_BYTES]).unwrap();
        let mut unchanged = acc.clone();
        let mut bad = kv[2 * FAKE_KV_BYTES..].to_vec();
        bad[5] ^= 1;
        assert_eq!(acc.import(back, &bad), Err(FakeError::Corrupt));
        assert_eq!(
            acc.import(back, &kv[..2 * FAKE_KV_BYTES]),
            Err(FakeError::Corrupt),
            "records of other positions"
        );
        assert_eq!(acc.import(back, &kv[1..]), Err(FakeError::Corrupt));
        assert_eq!(acc.kv(back), unchanged.kv(back), "nothing changed");
        acc.import(back, &kv[2 * FAKE_KV_BYTES..]).unwrap();
        assert_eq!(acc.prefilled(), before, "no re-prefill");
        assert_eq!(acc.used(), 4 * FAKE_KV_BYTES as u64);
        assert_eq!(acc.generate(back, 6).unwrap(), expected);

        let other = acc.open(OTHER).unwrap();
        assert_eq!(acc.import(other, &kv), Err(FakeError::Corrupt));
        assert_eq!(acc.import(99, &kv), Err(FakeError::NoSession));
        let mut small = FakeAccelerator::new(vec![MODEL], 3 * FAKE_KV_BYTES as u64);
        let s = small.open(MODEL).unwrap();
        assert_eq!(small.import(s, &kv), Err(FakeError::OutOfMemory));
        assert_eq!(small.used(), 0);
    }

    #[test]
    fn fake_accelerator_keeps_to_its_device_memory() {
        let mut acc = FakeAccelerator::new(vec![MODEL], 4 * FAKE_KV_BYTES as u64);
        let (a, b) = (acc.open(MODEL).unwrap(), acc.open(MODEL).unwrap());
        acc.append(a, &[1, 2, 3]).unwrap();
        assert_eq!(acc.append(b, &[1, 2]), Err(FakeError::OutOfMemory));
        assert_eq!(acc.generate(a, 2), Err(FakeError::OutOfMemory));
        let kv = acc.kv(a).unwrap();
        assert_eq!(acc.restore(MODEL, &kv), Err(FakeError::OutOfMemory));
        assert_eq!(acc.prefilled(), 3, "a refused prefill computes nothing");
        assert_eq!(acc.used(), 3 * FAKE_KV_BYTES as u64);
        assert_eq!(acc.kv(b).unwrap(), Vec::<u8>::new());
        acc.generate(a, 1).unwrap();
        acc.close(a).unwrap();
        assert_eq!(acc.used(), 0);
        acc.append(b, &[1, 2, 3, 4]).unwrap();
    }

    #[test]
    fn fake_accelerator_loses_its_device_and_restarts() {
        let mut acc = fake();
        let s = acc.open(MODEL).unwrap();
        acc.append(s, &[1, 2]).unwrap();
        acc.lose_device();
        assert_eq!(acc.open(MODEL), Err(FakeError::DeviceLost));
        assert_eq!(acc.generate(s, 1), Err(FakeError::DeviceLost));
        assert_eq!(acc.used(), 0);
        acc.restart();
        assert_eq!(acc.generate(s, 1), Err(FakeError::NoSession));
        let t = acc.open(MODEL).unwrap();
        assert_ne!(t, s, "numbers are not reused");
        assert_eq!(acc.prefilled(), 2);
        assert_eq!(acc.open([0; 32]), Err(FakeError::NoModel));
        assert_eq!(acc.close(s), Err(FakeError::NoSession));
    }
}
