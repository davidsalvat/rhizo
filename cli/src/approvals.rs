//! `rhizo approvals`, `approve` and `deny` (change `show-whole-approvals`):
//! each add waiting for the operator with all that approving it grants, and
//! a code that is a digest of it, which an approval from a script names.

use crate::client::Client;
use crate::state::Dir;
use crate::{shown, tree};
use blake2::{Blake2b512, Digest};
use rhizo_control::cell::{Approval, Grants, Modules, allow};
use rhizo_control::{Body, Request};
use std::io::{IsTerminal, Write};

/// Columns before a field's text: past the longest name of a field.
const INDENT: usize = 15;

/// Characters of a cell's text on one row: with the indent, and each two
/// columns wide, still within 80.
const ROW: usize = 32;

/// `rhizo approvals`.
pub fn list(dir: &Dir) -> Result<(), String> {
    let mut client = Client::connect(dir)?;
    let (rows, timing) = waiting(&mut client)?;
    for (n, a) in &rows {
        println!("{}", block(*n, a));
    }
    println!("{} waiting in {timing}", rows.len());
    Ok(())
}

/// `rhizo approve N [CODE]`: on a terminal, shows the add and asks unless
/// given its code; elsewhere it needs the code.
pub fn approve(dir: &Dir, n: u32, given: Option<&str>) -> Result<(), String> {
    let mut client = Client::connect(dir)?;
    let (rows, _) = waiting(&mut client)?;
    let (_, a) = (rows.into_iter().find(|r| r.0 == n))
        .ok_or_else(|| format!("no add waits for the operator as approval {n}"))?;
    let terminal = std::io::stdin().is_terminal() && std::io::stdout().is_terminal();
    if !named(n, &a, given, terminal)? {
        println!("{}", block(n, &a));
        print!("Approve it? [y/N] ");
        let _ = std::io::stdout().flush();
        let mut line = String::new();
        (std::io::stdin().read_line(&mut line)).map_err(|e| format!("cannot read: {e}"))?;
        if !matches!(line.trim(), "y" | "Y" | "yes") {
            return Err(format!("not approved: {n} still waits"));
        }
    }
    let request = Request::Answer {
        id: n,
        approve: true,
        shown: Some(Box::new(a.clone())),
    };
    let reply = client.call(&request)?;
    println!("approved {n} (code {}) in {}", code(n, &a), reply.timing());
    Ok(())
}

/// `rhizo deny N`.
pub fn deny(dir: &Dir, n: u32) -> Result<(), String> {
    let reply = Client::connect(dir)?.call(&Request::Answer {
        id: n,
        approve: false,
        shown: None,
    })?;
    println!("denied {n} in {}", reply.timing());
    Ok(())
}

fn waiting(client: &mut Client) -> Result<(Vec<(u32, Approval)>, String), String> {
    let reply = client.list(&Request::Approvals)?;
    let timing = reply.timing();
    match reply.body {
        Body::Approvals(rows) => Ok((rows, timing)),
        other => Err(format!("unexpected reply {other:?}")),
    }
}

/// Whether what was `given` names add `a`, waiting as `n`; `false`: ask at
/// the terminal. A kernel of protocol 11 does not say what an approval
/// grants, so it is answered by number, as it always was (design D7).
fn named(n: u32, a: &Approval, given: Option<&str>, terminal: bool) -> Result<bool, String> {
    match given {
        Some(given) if given == code(n, a) => Ok(true),
        Some(_) => Err(format!(
            "that is not the code of what waits as {n}: it still waits, and `rhizo approvals` \
             shows it"
        )),
        None if terminal => Ok(false),
        None if a.grants.is_none() => Ok(true),
        None => Err(format!(
            "approving needs the code that `rhizo approvals` prints with what {n} grants: \
             `rhizo approve {n} CODE`"
        )),
    }
}

/// The code of add `a` waiting as `n`: 128 bits of a digest of all that
/// is shown of it (design D3).
fn code(n: u32, a: &Approval) -> String {
    hex(&Blake2b512::digest(a.encode(n))[..16])
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Add `a`, waiting as `n`, for the operator: a field to a row. What a
/// cell or a module chose is broken into short rows here, so that none
/// wraps at the terminal's edge into the look of another field.
fn block(n: u32, a: &Approval) -> String {
    let mut out = format!("add {n}, of cell {}\n", a.cell);
    let mut field = |name: &str, text: &str| {
        out += &format!("  {:w$}{text}\n", format!("{name}:"), w = INDENT - 2);
    };
    field("code", &code(n, a));
    field("module", &foreign(&a.module));
    field("version", &foreign(&a.version));
    field("label", &foreign(&a.label));
    field("egress", &tree::show_egress(&a.egress));
    let Some(g) = &a.grants else {
        field(
            "not shown",
            "digest, signature, limits and module policy: this VM's kernel (protocol 11) does \
             not say them",
        );
        return out;
    };
    grants(g, &mut field);
    out
}

fn grants(g: &Grants, field: &mut dyn FnMut(&str, &str)) {
    // As `rhizo module list` and the audit log begin it.
    field("digest", &format!("{}...", hex(&g.digest[..16])));
    field(
        "signature",
        if g.unsigned {
            "NONE, the module was loaded unsigned"
        } else {
            "checked when the module was loaded"
        },
    );
    match g.files.as_deref() {
        None => {
            field("makes", "a child cell");
            field("memory", &bytes(g.limits.memory));
            field("CPU time", &time(g.limits.cpu_ns));
            field("sockets", &count(g.limits.sockets));
            field("cells", &count(g.limits.cells));
        }
        Some([]) => field("makes", "no cell: files, read-only in the cell that asks"),
        Some(into) => {
            field("makes", "no cell: files, read-only in its children of");
            field("", &foreign(into));
        }
    }
    match &g.delegate {
        None => field("may add", "no modules"),
        Some(m) => policy(m, field),
    }
}

/// The module policy the child gets, an entry to a few rows.
fn policy(m: &Modules, field: &mut dyn FnMut(&str, &str)) {
    let children = format!("{} modules at once", m.children);
    field("may add", &children);
    field("  memory", &bytes(m.memory));
    field("  CPU time", &time(m.cpu_ns));
    field("  sockets", &count(m.sockets));
    let by = if m.host { "the operator" } else { "its parent" };
    field("  approver", by);
    for e in &m.entries {
        field("  module", &foreign(&e.module));
        match e.version.is_empty() {
            true => field("    version", "any"),
            false => field("    version", &foreign(&e.version)),
        }
        let mut terms = vec![format!("memory {}", bytes(e.memory))];
        terms.push(format!("CPU time {}", time(e.cpu_ns)));
        terms.push(format!("sockets {}", count(e.sockets)));
        for (bit, term) in [
            (allow::ASK, "asks every time"),
            (allow::EGRESS_GRANTED, "egress without asking"),
            (allow::UNSIGNED, "unsigned too"),
        ] {
            if e.flags & bit != 0 {
                terms.push(term.into());
            }
        }
        field("    terms", &terms.join(", "));
    }
}

/// Text a cell or a module chose, in rows of [`ROW`] characters under
/// one another. A tab is a character that moves the cursor here.
fn foreign(text: &[u8]) -> String {
    let text: Vec<char> = shown(text).replace('\t', "\\u{9}").chars().collect();
    let rows: Vec<String> = text.chunks(ROW).map(|r| r.iter().collect()).collect();
    rows.join(&format!("\n{:INDENT$}", ""))
}

fn bytes(n: u64) -> String {
    match n {
        u64::MAX => "unlimited".into(),
        n if n.is_multiple_of(1 << 20) => format!("{} MiB", n >> 20),
        n => format!("{n} bytes"),
    }
}

fn time(ns: u64) -> String {
    match ns {
        u64::MAX => "unlimited".into(),
        ns if ns.is_multiple_of(1_000_000_000) => format!("{} s", ns / 1_000_000_000),
        ns => format!("{ns} ns"),
    }
}

fn count(n: u32) -> String {
    match n {
        u32::MAX => "unlimited".into(),
        n => n.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rhizo_control::cell::Allow;
    use rhizo_control::{Egress, Limits};

    fn add() -> Approval {
        Approval {
            cell: 7,
            label: b"n".to_vec(),
            module: b"net".to_vec(),
            version: b"1".to_vec(),
            egress: Egress::Full,
            grants: Some(Box::new(Grants {
                digest: [0xab; 64],
                unsigned: true,
                limits: Limits {
                    memory: 512 << 20,
                    cpu_ns: u64::MAX,
                    sockets: 4,
                    cells: 2,
                },
                files: None,
                delegate: Some(Box::new(Modules {
                    children: 2,
                    memory: 8 << 20,
                    cpu_ns: u64::MAX,
                    sockets: 4,
                    host: true,
                    entries: vec![Allow {
                        module: b"requests".to_vec(),
                        version: b"2".to_vec(),
                        memory: (4 << 20) + 1,
                        cpu_ns: u64::MAX,
                        sockets: u32::MAX,
                        flags: allow::EGRESS_GRANTED,
                    }],
                })),
            })),
        }
    }

    /// The rows of `a` that start as a field named `name` does.
    fn rows(a: &Approval, name: &str) -> Vec<String> {
        let all = block(3, a);
        let start = format!("  {name}:");
        all.lines()
            .filter(|l| l.starts_with(&start))
            .map(|l| l[start.len()..].trim().to_string())
            .collect()
    }

    /// Spec `cell-modules`, "Delegated policy": the digest, that it is
    /// unsigned, the memory and the policy are shown.
    #[test]
    fn an_approval_shows_all_it_grants() {
        let a = add();
        for (name, text) in [
            ("module", "net"),
            ("version", "1"),
            ("label", "n"),
            ("egress", "full"),
            ("digest", &format!("{}...", "ab".repeat(16))),
            ("signature", "NONE, the module was loaded unsigned"),
            ("memory", "512 MiB"),
            ("CPU time", "unlimited"),
            ("sockets", "4"),
            ("cells", "2"),
            ("may add", "2 modules at once"),
            ("  memory", "8 MiB"),
            ("  approver", "the operator"),
            ("  module", "requests"),
            ("    version", "2"),
            (
                "    terms",
                "memory 4194305 bytes, CPU time unlimited, sockets unlimited, egress without \
                 asking",
            ),
        ] {
            assert_eq!(rows(&a, name), [text], "{name}");
        }
        assert_eq!(rows(&a, "code"), [code(3, &a)]);
    }

    /// Files put into cells that exist say so, and into which.
    #[test]
    fn a_file_only_module_shows_where_its_files_go() {
        let mut a = add();
        let g = a.grants.as_mut().unwrap();
        (g.files, g.delegate) = (Some(b"python".to_vec()), None);
        let out = block(3, &a);
        assert!(out.contains("no cell: files, read-only in its children of\n"));
        assert!(out.contains(&format!("\n  {:13}python\n", ":")), "{out}");
        assert!(!out.contains("a child cell"), "{out}");
    }

    /// The requester chooses the label: a line break in it, or enough text
    /// to wrap at any terminal's edge, draws no field that is not there.
    #[test]
    fn a_label_draws_no_field() {
        let wraps = |fill: &str| format!("{fill}  memory:      1 MiB");
        for label in [
            String::from("n\n  memory:      1 MiB"),
            String::from("n\r  memory:      1 MiB"),
            wraps(&"\u{1b}".repeat(9)),
            wraps(&"\t".repeat(9)),
            wraps(&" ".repeat(40)),
        ] {
            let mut a = add();
            a.label = label.clone().into_bytes();
            assert_eq!(rows(&a, "memory"), ["512 MiB"], "{label:?}");
            for row in block(3, &a).lines().filter(|l| !l.contains("terms:")) {
                assert!(row.chars().count() <= 60, "{row:?} may wrap");
                assert!(!row.contains(|c: char| c.is_control()), "{row:?}");
            }
        }
    }

    /// Everything shown is in the code, and so are the number and the
    /// cell: an add of another VM under the same number has another.
    #[test]
    fn the_code_covers_all_that_is_shown() {
        let first = code(3, &add());
        assert_eq!(first.len(), 32);
        assert_eq!(first, code(3, &add()));
        type Change = fn(&mut Approval);
        let grants: [Change; 7] = [
            |a| a.grants.as_mut().unwrap().digest[63] ^= 1,
            |a| a.grants.as_mut().unwrap().unsigned = false,
            |a| a.grants.as_mut().unwrap().limits.memory += 1,
            |a| a.grants.as_mut().unwrap().limits.cells += 1,
            |a| a.grants.as_mut().unwrap().files = Some(Vec::new()),
            |a| a.grants.as_mut().unwrap().delegate = None,
            |a| a.grants = None,
        ];
        let named: [Change; 5] = [
            |a| a.cell = 8,
            |a| a.label.push(b'n'),
            |a| a.module.push(b'n'),
            |a| a.version.push(b'n'),
            |a| a.egress = Egress::None,
        ];
        for (i, change) in named.iter().chain(&grants).enumerate() {
            let mut a = add();
            change(&mut a);
            assert_ne!(first, code(3, &a), "change {i}");
        }
        assert_ne!(first, code(4, &add()));
    }

    /// Spec `control-plane`, "The code of an approval": a script needs the
    /// code of what waits; a terminal asks; a kernel of protocol 11 is
    /// answered by number.
    #[test]
    fn a_script_names_what_it_approves() {
        let a = add();
        let right = code(3, &a);
        assert_eq!(named(3, &a, Some(&right), false), Ok(true));
        for terminal in [false, true] {
            let of_another = code(4, &a);
            let why = named(3, &a, Some(&of_another), terminal).unwrap_err();
            assert!(why.contains("still waits"), "{why}");
        }
        let why = named(3, &a, None, false).unwrap_err();
        assert!(why.contains("`rhizo approvals` prints"), "{why}");
        assert_eq!(named(3, &a, None, true), Ok(false));
        let old = Approval { grants: None, ..a };
        assert_eq!(named(3, &old, None, false), Ok(true));
        assert_eq!(rows(&old, "memory"), [""; 0]);
        assert!(block(3, &old).contains("not shown:"));
    }
}
