//! The tree section of format version 11 (design D13 and D22 of
//! `add-cell-hierarchy`): a cell's place in the cell tree, its policies and
//! what tells its copies apart; since version 14, its module policy
//! (design D7 of `add-cell-modules`); since version 16, in a delta file,
//! the digest of its base module (design D4 there); since version 18,
//! last, the cell's CPU profile (design D4 of `add-cpu-profile`); since
//! version 19, before it, the ids of a tracked save (design D4 of
//! `diff-save`).
//!
//! ```text
//! fixed    memory u64, CPU ns u64, sockets u32, descendants u32 (limits);
//!          copy generation u64; CPU set u64 (bit per CPU); number in the
//!          domain u32 (0: unknown); CPU cap u32 (thousandths, u32::MAX:
//!          none); CPU weight u16; budget mode u8 (0: reserved);
//!          on_parent_end u8 (0 cascade, 1 promote); exposed u8 (0, 1);
//!          label length u8; wipe ranges u16; egress kind u8 and rule
//!          count u8; ceiling kind u8 and rule count u8 (kind 0 none, 1
//!          rules, 2 full); module policy kind u8 (0 empty, 1 the
//!          part below: version 14), approver u8 (0 host, 1 parent),
//!          module entry count u8, base u8 (0 none, 1 the digest below:
//!          version 16)                                     (64 bytes)
//! rules    the egress rules, then the ceiling's: protocol u8 (0 TCP,
//!          1 UDP, 2 any), prefix length u8, first port u16, last port u16,
//!          IPv4 address [4] (no bit past the prefix), 2 zero bytes
//!                                                          (12 bytes each)
//! label    its bytes ([A-Za-z0-9._-])
//! wiped    per `MADV_WIPEONFORK` range: start u64, end u64
//! modules  (version 14, kind 1 only) the module budget: children u32,
//!          sockets u32, memory u64, CPU ns u64 (24 bytes); then per
//!          entry: memory cap u64, CPU cap u64, sockets cap u32, module
//!          length u8, version length u8, flags u8 (1 ask, 2 egress
//!          granted, 4 unsigned), 1 zero byte (24 bytes), the module's
//!          bytes and the version prefix's
//! base     (version 16, base 1 only) the BLAKE2b-512 digest of the base
//!          module's file                                   (64 bytes)
//! ids      (version 19) export id u64 (0: no tracked save), since u64
//!          (0: a whole file; else the export id of the tracked save a
//!          diff the kernel wrote is relative to)           (16 bytes)
//! cpu      (version 18) profile u8 (0 host, 1 baseline), recorded u8 (0:
//!          unrecorded, 1: the words below), 6 zero bytes, feature words
//!          [u32; 8] (zero when unrecorded)                 (40 bytes)
//! ```
//!
//! A version-13 section has zeros where version 14 puts the module
//! policy's kind, approver and count: it reads as the empty policy. The
//! empty policy has one encoding, kind 0. A version-15 section has a zero
//! where version 16 marks a base: it names none. A base is only ever in a
//! file: a snapshot decoded from one has loaded its base pages and keeps
//! no base, and [`encode`] writes none. The `cpu` part has one encoding
//! per profile; it is always the section's last 40 bytes, the `ids` part
//! the 16 before them. A diff names its base by id or, once the host
//! rewrote it, by digest, never both.

use alloc::vec::Vec;
use rhizo_cap::limits::{LABEL_MAX, MODULE_ENTRIES_MAX, RULES_MAX, WEIGHT_MAX, WEIGHT_MIN};
use rhizo_cap::modules::{Approver, Budget, Caps, Entry, Policy};
use rhizo_cap::{Egress, Label, Limits, OnParentEnd, Proto, Rule, Spec};
use rhizo_cell::cpu::{Features, Name, Seen, WORDS};
use rhizo_cell::space::WxRanges;

/// Bytes of the section's fixed part.
pub(crate) const FIXED: usize = 64;
/// Where the fixed part says how many module entries follow.
const MODULES_AT: usize = 62;
const RULE: usize = 12;
/// Bytes of the module budget, and of an entry's fixed part.
const BUDGET: usize = 24;
const ENTRY: usize = 24;
const ASK: u8 = 1;
const EGRESS_GRANTED: u8 = 2;
const UNSIGNED: u8 = 4;
/// Where the fixed part marks a base digest, and the digest's bytes.
const BASE_AT: usize = 63;
pub(crate) const DIGEST: usize = 64;
/// Bytes of the `cpu` part, last.
pub(crate) const CPU: usize = 8 + 4 * WORDS;
/// Bytes of the `ids` part, before the `cpu` part.
pub(crate) const IDS: usize = 16;

/// The most bytes a section without a module policy takes, its length
/// included: every rule of an egress policy and a ceiling, the longest
/// label and every wipe range. Every capture keeps this room, so that
/// recording a node's policies rewrites the section in place.
pub(crate) const ROOM: usize = 8
    + FIXED
    + 2 * RULES_MAX * RULE
    + LABEL_MAX
    + rhizo_cell::space::MAX_WX_RANGES * 16
    + IDS
    + CPU;

/// The most bytes a section takes: [`ROOM`] and the most module entries,
/// with the longest labels.
#[cfg(test)]
pub(crate) const SECTION_MAX: usize = ROOM + BUDGET + MODULE_ENTRIES_MAX * (ENTRY + 2 * LABEL_MAX);

/// A cell's place in the tree as a snapshot keeps it, with what tells its
/// copies apart (design D22).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TreeState {
    /// What its creator decided: limits, policy for when its parent ends,
    /// egress and ceiling, label, CPU weight, cap and set.
    pub spec: Spec,
    /// Its number in its domain (0: unknown, a file of version 10).
    pub pid: u32,
    /// Its copy generation.
    pub generation: u64,
    /// Whether it may hold a secret (the sticky bit of design D22).
    pub exposed: bool,
    /// Its `MADV_WIPEONFORK` ranges.
    pub wiped: Vec<(u64, u64)>,
    /// Its CPU profile, with the feature words it was allowed to see when
    /// recorded (`None`: unrecorded, a file of version 17 or a capture
    /// the kernel has not resolved yet).
    pub cpu: Seen,
}

fn proto_byte(p: Proto) -> u8 {
    match p {
        Proto::Tcp => 0,
        Proto::Udp => 1,
        Proto::Any => 2,
    }
}

fn rules_of(e: &Egress) -> (u8, &[Rule]) {
    match e {
        Egress::None => (0, &[]),
        Egress::Rules(r) => (1, r),
        Egress::Full => (2, &[]),
    }
}

/// Appends the section for `t` (its length first) to `out`.
pub(crate) fn encode(t: &TreeState, out: &mut Vec<u8>) {
    let s = &t.spec;
    let ceiling = s.ceiling.as_ref().unwrap_or(&s.egress);
    let ((ek, er), (ck, cr)) = (rules_of(&s.egress), rules_of(ceiling));
    let label = s.label.as_bytes();
    let (m, entries) = (&s.modules, s.modules.entries());
    let module_len = match m.is_empty() {
        true => 0,
        false => {
            let labels: usize = entries
                .iter()
                .map(|e| e.module.as_bytes().len() + e.version.as_bytes().len())
                .sum();
            BUDGET + entries.len() * ENTRY + labels
        }
    };
    let len = FIXED
        + (er.len() + cr.len()) * RULE
        + label.len()
        + t.wiped.len() * 16
        + module_len
        + IDS
        + CPU;
    // Exactly: a snapshot's bytes grow only past [`ROOM`], by what the
    // module policy needs, never to twice their size.
    out.reserve_exact(8 + len);
    out.extend_from_slice(&(len as u64).to_le_bytes());
    let l = s.limits;
    out.extend_from_slice(&l.memory.to_le_bytes());
    out.extend_from_slice(&l.cpu_ns.to_le_bytes());
    out.extend_from_slice(&l.sockets.to_le_bytes());
    out.extend_from_slice(&l.cells.to_le_bytes());
    out.extend_from_slice(&t.generation.to_le_bytes());
    out.extend_from_slice(&s.cpus.to_le_bytes());
    out.extend_from_slice(&t.pid.to_le_bytes());
    out.extend_from_slice(&s.cpu_max.to_le_bytes());
    out.extend_from_slice(&s.weight.to_le_bytes());
    let on_end = (s.on_parent_end == OnParentEnd::Promote) as u8;
    // Counts fit: at most RULES_MAX rules, LABEL_MAX bytes, 64 ranges.
    out.extend_from_slice(&[0, on_end, t.exposed as u8, label.len() as u8]);
    out.extend_from_slice(&(t.wiped.len() as u16).to_le_bytes());
    // At most MODULE_ENTRIES_MAX (64) entries.
    let approver = (m.approver() == Approver::Parent) as u8;
    let (kind, count) = (!m.is_empty() as u8, entries.len() as u8);
    out.extend_from_slice(&[ek, er.len() as u8, ck, cr.len() as u8]);
    out.extend_from_slice(&[kind, approver, count, 0]);
    for r in er.iter().chain(cr) {
        let ((addr, prefix), (lo, hi)) = (r.net(), r.ports());
        out.extend_from_slice(&[proto_byte(r.proto()), prefix]);
        out.extend_from_slice(&lo.to_le_bytes());
        out.extend_from_slice(&hi.to_le_bytes());
        out.extend_from_slice(&addr);
        out.extend_from_slice(&[0, 0]);
    }
    out.extend_from_slice(label);
    for &(start, end) in &t.wiped {
        out.extend_from_slice(&start.to_le_bytes());
        out.extend_from_slice(&end.to_le_bytes());
    }
    if !m.is_empty() {
        encode_modules(m, s.modules_spent, out);
    }
    // No tracked save: only an export writes the ids ([`set_ids`]).
    out.extend_from_slice(&[0; IDS]);
    out.extend_from_slice(&cpu_part(t.cpu));
}

/// The `cpu` part of `cpu`.
fn cpu_part(cpu: Seen) -> [u8; CPU] {
    let mut b = [0; CPU];
    b[0] = cpu.name as u8;
    if let Some(f) = cpu.features {
        b[1] = 1;
        for (w, out) in f.0.iter().zip(b[8..].chunks_exact_mut(4)) {
            out.copy_from_slice(&w.to_le_bytes());
        }
    }
    b
}

/// The profile a `cpu` part holds; `None` if it is malformed.
fn decode_cpu(b: &[u8; CPU]) -> Option<Seen> {
    let name = Name::from_u8(b[0])?;
    let mut words = [0; WORDS];
    for (w, at) in words.iter_mut().zip(b[8..].chunks_exact(4)) {
        *w = u32::from_le_bytes([at[0], at[1], at[2], at[3]]);
    }
    let features = match b[1] {
        0 if words == [0; WORDS] => None,
        1 => Some(Features(words)),
        _ => return None,
    };
    (b[2..8] == [0; 6]).then_some(Seen { name, features })
}

/// The CPU profile of a section already validated, read in place from
/// its last bytes.
pub(crate) fn cpu(b: &[u8]) -> Seen {
    b.last_chunk().and_then(decode_cpu).unwrap_or_default()
}

/// The CPU profile's name in a section already validated that ends `b`,
/// read from its one byte (`Host` if `b` is too short).
pub(crate) fn cpu_name(b: &[u8]) -> Name {
    b.len()
        .checked_sub(CPU)
        .and_then(|at| Name::from_u8(b[at]))
        .unwrap_or_default()
}

/// The `ids` part of a section already validated that ends `b`: export
/// id and since (zeros if `b` is too short).
pub(crate) fn ids(b: &[u8]) -> (u64, u64) {
    let u64_at = |at: usize| u64::from_le_bytes(b[at..at + 8].try_into().unwrap_or([0; 8]));
    match b.len().checked_sub(CPU + IDS) {
        Some(at) => (u64_at(at), u64_at(at + 8)),
        None => (0, 0),
    }
}

/// Records the ids of a tracked save in the section that ends `bytes`,
/// in place.
pub(crate) fn set_ids(bytes: &mut [u8], export_id: u64, since: u64) {
    if let Some(at) = bytes.len().checked_sub(CPU + IDS) {
        bytes[at..at + 8].copy_from_slice(&export_id.to_le_bytes());
        bytes[at + 8..at + 16].copy_from_slice(&since.to_le_bytes());
    }
}

/// Records `cpu` in the section that ends `bytes`, in place.
pub(crate) fn set_cpu(bytes: &mut [u8], cpu: Seen) {
    if let Some(last) = bytes.last_chunk_mut::<CPU>() {
        *last = cpu_part(cpu);
    }
}

/// The policy `m` with what is left of its budget, `spent` of its CPU time
/// being gone.
fn encode_modules(m: &Policy, spent: u64, out: &mut Vec<u8>) {
    let entries = m.entries();
    let b = m.budget();
    out.extend_from_slice(&b.children.to_le_bytes());
    out.extend_from_slice(&b.sockets.to_le_bytes());
    out.extend_from_slice(&b.memory.to_le_bytes());
    let cpu_ns = match b.cpu_ns {
        u64::MAX => u64::MAX,
        ns => ns.saturating_sub(spent),
    };
    out.extend_from_slice(&cpu_ns.to_le_bytes());
    for e in entries {
        let (module, version) = (e.module.as_bytes(), e.version.as_bytes());
        out.extend_from_slice(&e.caps.memory.to_le_bytes());
        out.extend_from_slice(&e.caps.cpu_ns.to_le_bytes());
        out.extend_from_slice(&e.caps.sockets.to_le_bytes());
        let flags = e.ask as u8 * ASK
            + e.egress_granted as u8 * EGRESS_GRANTED
            + e.unsigned as u8 * UNSIGNED;
        // Labels hold at most LABEL_MAX (64) bytes.
        out.extend_from_slice(&[module.len() as u8, version.len() as u8, flags, 0]);
        out.extend_from_slice(module);
        out.extend_from_slice(version);
    }
}

/// What every resume needs of a section `b` already validated (contents
/// without its length), read in place: the cell's number, copy generation
/// and sticky bit.
pub(crate) fn copy_state(b: &[u8]) -> (u32, u64, bool) {
    match (b.get(40..44), b.get(24..32), b.get(52)) {
        (Some(pid), Some(generation), Some(&exposed)) => (
            u32::from_le_bytes(pid.try_into().unwrap_or([0; 4])),
            u64::from_le_bytes(generation.try_into().unwrap_or([0; 8])),
            exposed == 1,
        ),
        _ => (0, crate::UNKNOWN_GENERATION, true),
    }
}

/// The wipe ranges of a section `b` already validated, read in place
/// (nothing allocated when there are none, as most often).
pub(crate) fn wiped(b: &[u8]) -> Vec<(u64, u64)> {
    let count = b
        .get(54..56)
        .map_or(0, |c| u16::from_le_bytes([c[0], c[1]]) as usize);
    if count == 0 {
        return Vec::new();
    }
    let u64_at = |at: usize| {
        b.get(at..at + 8)
            .map_or(0, |w| u64::from_le_bytes(w.try_into().unwrap_or([0; 8])))
    };
    let at = FIXED + (b[57] as usize + b[59] as usize) * RULE + b[53] as usize;
    (0..count)
        .map(|i| (u64_at(at + i * 16), u64_at(at + i * 16 + 8)))
        .collect()
}

/// Decodes the policy of `kind` with `rules` encoded in `b`; `None` if
/// anything in it is malformed.
fn decode_egress(kind: u8, b: &[u8]) -> Option<Egress> {
    let mut rules = Vec::new();
    for r in b.chunks_exact(RULE) {
        let proto = match r[0] {
            0 => Proto::Tcp,
            1 => Proto::Udp,
            2 => Proto::Any,
            _ => return None,
        };
        let (lo, hi) = (
            u16::from_le_bytes([r[2], r[3]]),
            u16::from_le_bytes([r[4], r[5]]),
        );
        let addr = [r[6], r[7], r[8], r[9]];
        let rule = Rule::new(proto, addr, r[1], lo, hi)?;
        // One encoding per rule: no bit past the prefix, zero padding.
        if rule.net().0 != addr || r[10..] != [0, 0] {
            return None;
        }
        rules.push(rule);
    }
    match (kind, rules.len()) {
        (0, 0) => Some(Egress::None),
        (2, 0) => Some(Egress::Full),
        (1, 1..=RULES_MAX) => Egress::rules(&rules).ok(),
        _ => None,
    }
}

/// Decodes the module policy of `kind`, `approver` and `count` entries
/// encoded in `b`, all of it; `None` if anything in it is malformed or it
/// is the empty policy written as kind 1 (one encoding per policy).
fn decode_modules(kind: u8, approver: u8, count: usize, b: &[u8]) -> Option<Policy> {
    let approver = match approver {
        0 => Approver::Host,
        1 => Approver::Parent,
        _ => return None,
    };
    if kind == 0 {
        return (approver == Approver::Host && count == 0 && b.is_empty()).then_some(Policy::EMPTY);
    }
    if kind != 1 || count > MODULE_ENTRIES_MAX || b.len() < BUDGET {
        return None;
    }
    let u64_at =
        |b: &[u8], at: usize| u64::from_le_bytes(b[at..at + 8].try_into().unwrap_or([0; 8]));
    let u32_at =
        |b: &[u8], at: usize| u32::from_le_bytes(b[at..at + 4].try_into().unwrap_or([0; 4]));
    let budget = Budget {
        children: u32_at(b, 0),
        sockets: u32_at(b, 4),
        memory: u64_at(b, 8),
        cpu_ns: u64_at(b, 16),
    };
    let mut entries = Vec::new();
    let mut at = BUDGET;
    for _ in 0..count {
        let e = b.get(at..at + ENTRY)?;
        let (module_len, version_len, flags) = (e[20] as usize, e[21] as usize, e[22]);
        if flags & !(ASK | EGRESS_GRANTED | UNSIGNED) != 0 || e[23] != 0 {
            return None;
        }
        at += ENTRY;
        let module = Label::new(b.get(at..at + module_len)?).ok()?;
        at += module_len;
        let version = Label::new(b.get(at..at + version_len)?).ok()?;
        at += version_len;
        entries.push(Entry {
            module,
            version,
            caps: Caps {
                memory: u64_at(e, 0),
                cpu_ns: u64_at(e, 8),
                sockets: u32_at(e, 16),
            },
            ask: flags & ASK != 0,
            egress_granted: flags & EGRESS_GRANTED != 0,
            unsigned: flags & UNSIGNED != 0,
        });
    }
    let policy = Policy::new(budget, approver, &entries).ok()?;
    (at == b.len() && !policy.is_empty()).then_some(policy)
}

/// The bytes [`decode`] takes at most in memory for `b`: its rules and
/// ranges, copied as they are checked, and its module entries.
pub(crate) fn decode_room(b: &[u8]) -> u64 {
    let modules = b.get(MODULES_AT).map_or(0, |&n| n as usize);
    (4 * b.len() + modules.min(MODULE_ENTRIES_MAX) * 512) as u64
}

/// Decodes a section's contents (without its length); `None` if anything
/// in it is malformed: the bytes are untrusted.
pub(crate) fn decode(b: &[u8]) -> Option<TreeState> {
    if b.len() < FIXED {
        return None;
    }
    let u64_at = |at: usize| u64::from_le_bytes(b[at..at + 8].try_into().unwrap_or([0; 8]));
    let u32_at = |at: usize| u32::from_le_bytes(b[at..at + 4].try_into().unwrap_or([0; 4]));
    let weight = u16::from_le_bytes([b[48], b[49]]);
    let (mode, on_end, exposed, label_len) = (b[50], b[51], b[52], b[53] as usize);
    let wiped = u16::from_le_bytes([b[54], b[55]]) as usize;
    let (ek, en, ck, cn) = (b[56], b[57] as usize, b[58], b[59] as usize);
    let (mk, approver, count) = (b[60], b[61], b[MODULES_AT] as usize);
    let len = FIXED + (en + cn) * RULE + label_len + wiped * 16;
    // The module policy, last, is checked as it is decoded.
    if b.len() < len
        || mode != 0
        || on_end > 1
        || exposed > 1
        || !(WEIGHT_MIN..=WEIGHT_MAX).contains(&weight)
        || label_len > LABEL_MAX
        || b[BASE_AT] > 1
        || b.len() < len + b[BASE_AT] as usize * DIGEST + IDS + CPU
    {
        return None;
    }
    let cpu = decode_cpu(b.last_chunk()?)?;
    let end = b.len() - b[BASE_AT] as usize * DIGEST - IDS - CPU;
    let mut at = FIXED;
    let egress = decode_egress(ek, &b[at..at + en * RULE])?;
    at += en * RULE;
    let ceiling = decode_egress(ck, &b[at..at + cn * RULE])?;
    at += cn * RULE;
    let label = Label::new(&b[at..at + label_len]).ok()?;
    at += label_len;
    let ranges: Vec<(u64, u64)> = (0..wiped)
        .map(|i| (u64_at(at + i * 16), u64_at(at + i * 16 + 8)))
        .collect();
    WxRanges::default().with_wiped(ranges.clone())?;
    let modules = decode_modules(mk, approver, count, &b[len..end])?;
    Some(TreeState {
        spec: Spec {
            limits: Limits {
                memory: u64_at(0),
                cpu_ns: u64_at(8),
                sockets: u32_at(16),
                cells: u32_at(20),
            },
            on_parent_end: if on_end == 1 {
                OnParentEnd::Promote
            } else {
                OnParentEnd::Cascade
            },
            procs: false,
            egress,
            ceiling: Some(ceiling),
            label,
            weight,
            cpu_max: u32_at(44),
            cpus: u64_at(32),
            modules,
            modules_spent: 0,
        },
        pid: u32_at(40),
        generation: u64_at(24),
        exposed: exposed == 1,
        wiped: ranges,
        cpu,
    })
}

/// The base digest a section `b` already validated (contents without its
/// length) names, if any.
pub(crate) fn base(b: &[u8]) -> Option<[u8; DIGEST]> {
    match b.get(BASE_AT) {
        Some(1) => b[..b.len() - IDS - CPU].last_chunk().copied(),
        _ => None,
    }
}

/// Marks `section`, a section with its length, as naming the base of
/// digest `digest` (a delta file, made on the host), in place of the id
/// a diff the kernel wrote named it by.
pub(crate) fn add_base(section: &mut Vec<u8>, digest: &[u8; DIGEST]) {
    let (export_id, _) = ids(section);
    set_ids(section, export_id, 0);
    let len = u64::from_le_bytes(section[..8].try_into().unwrap_or([0; 8])) + DIGEST as u64;
    section[..8].copy_from_slice(&len.to_le_bytes());
    section[8 + BASE_AT] = 1;
    let at = section.len() - IDS - CPU;
    section.splice(at..at, digest.iter().copied());
}

/// Drops the base digest from the section that starts at `at` and ends
/// `bytes` (with its length), which names one.
pub(crate) fn drop_base(bytes: &mut Vec<u8>, at: usize) {
    let len = u64::from_le_bytes(bytes[at..at + 8].try_into().unwrap_or([0; 8])) - DIGEST as u64;
    bytes[at..at + 8].copy_from_slice(&len.to_le_bytes());
    bytes[at + 8 + BASE_AT] = 0;
    let end = bytes.len() - IDS - CPU;
    bytes.drain(end - DIGEST..end);
}
