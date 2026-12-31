//! `rhizo stats`: the VM's memory and cells, and what each cell uses
//! (change `show-cell-usage`, design D1 and D4).

use crate::client::{Client, Reply};
use crate::shown;
use crate::state::Dir;
use rhizo_control::{Body, CellInfo, Request, Stats, UsageInfo};
use serde_json::{Value, json};

pub fn run(dir: &Dir, id: Option<u32>, json: bool) -> Result<(), String> {
    let mut client = Client::connect(dir)?;
    if id.is_none() {
        let reply = client.call(&Request::Stats)?;
        let Body::Stats(s) = &reply.body else {
            return Err(unexpected(&reply));
        };
        match json {
            true => println!("{}", vm(s)),
            false => println!("{}\n(in {})", summary(s), reply.timing()),
        }
    }
    let reply = client.list(&Request::Usage {
        from: 0,
        cell: id.unwrap_or(0),
    })?;
    let Body::Usage(rows) = &reply.body else {
        return Err(unexpected(&reply));
    };
    // After the rows: a cell among them that ended has no name.
    let names = client.list(&Request::List)?;
    let Body::List(names) = &names.body else {
        return Err(unexpected(&names));
    };
    if let Some(missing) = reply.missing() {
        eprintln!("rhizo: {missing}");
    }
    let named = |u: &UsageInfo| {
        let i = names.binary_search_by_key(&u.cell, |c| c.id).ok()?;
        Some(&names[i])
    };
    if json {
        for u in rows {
            println!("{}", cell(u, named(u)));
        }
        return Ok(());
    }
    println!("{HEAD}");
    for u in rows {
        println!("{}", row(u, named(u)));
    }
    println!("({} cells, read in {})", rows.len(), reply.timing());
    Ok(())
}

fn unexpected(reply: &Reply) -> String {
    format!("unexpected reply {:?}", reply.body)
}

fn mib(bytes: u64) -> f64 {
    bytes as f64 / (1 << 20) as f64
}

/// What a cell holds, in MiB: with its unit in KiB where that would read as
/// nothing, as a copy that wrote little.
fn held(bytes: u64) -> String {
    match bytes {
        1..=101_376 => format!("{} KiB", bytes.div_ceil(1024)),
        _ => format!("{:.1}", mib(bytes)),
    }
}

fn summary(s: &Stats) -> String {
    format!(
        "cells: {} running, {} suspended ({:.1} MiB of snapshots), {} templates, {} ended\n\
         memory: {:.1} MiB free for cells of {:.1} MiB",
        s.running,
        s.suspended,
        mib(s.snapshot_bytes),
        s.templates,
        s.ended,
        mib(s.memory_free),
        mib(s.memory_total),
    )
}

const HEAD: &str = "ID     CPU TIME             MEMORY (MiB)       FILES  SOCKETS    DESCRIPTORS \
                    MODEL SESSIONS        NAME";

/// The row of `u`, named by `c`: a dash for what the kernel does not know.
fn row(u: &UsageInfo, c: Option<&CellInfo>) -> String {
    let dash = || String::from("-");
    let seconds = |ns: u64| ns as f64 / 1e9;
    let cpu = match (&u.cpu, &u.open) {
        (Some(t), _) => format!("{:.3} s in {:.1} s", seconds(t.ns), seconds(t.counted_ns)),
        (None, Some(_)) => String::from("counting"),
        (None, None) => dash(),
    };
    let memory = match u.memory_limit {
        u64::MAX => held(u.memory),
        limit => format!("{} of {:.1}", held(u.memory), mib(limit)),
    };
    let open = u.open.as_ref();
    let files = open.map_or_else(dash, |o| held(o.files));
    let of = |used: u32, limit: u32| format!("{used} of {limit}");
    let sockets = open.map_or_else(dash, |o| of(o.sockets, o.socket_limit));
    let descriptors = open.map_or_else(dash, |o| of(o.descriptors, o.descriptor_limit));
    let sessions = open.map_or_else(dash, |o| match (o.sessions, o.tokens) {
        (0, _) => String::from("0"),
        (n, Some(tokens)) => format!("{n}, {tokens} tokens"),
        (n, None) => format!("{n}, tokens unknown"),
    });
    let name = c.map_or_else(dash, |c| {
        let label = c.tree.as_ref().map_or(&[][..], |t| &t.label);
        match label {
            [] => crate::image::listed(c).unwrap_or_else(|| shown(&c.image)),
            label => format!("{} ({})", shown(label), shown(&c.image)),
        }
    });
    format!(
        "{:<6} {cpu:<20} {memory:<18} {files:<6} {sockets:<10} {descriptors:<11} {sessions:<21} \
         {name}",
        u.cell
    )
}

/// The VM's line of `--json`.
fn vm(s: &Stats) -> Value {
    json!({
        "kind": "vm",
        "running": s.running,
        "suspended": s.suspended,
        "templates": s.templates,
        "ended": s.ended,
        "snapshot_bytes": s.snapshot_bytes,
        "memory_free_bytes": s.memory_free,
        "memory_total_bytes": s.memory_total,
    })
}

/// The line of `u`, named by `c`: `null` for what the kernel does not know,
/// no field for a limit there is not.
fn cell(u: &UsageInfo, c: Option<&CellInfo>) -> Value {
    let text = |t: &[u8]| String::from_utf8_lossy(t).into_owned();
    let open = u.open.as_ref();
    let mut line = json!({
        "kind": "cell",
        "id": u.cell,
        "image": c.map(|c| text(&c.image)),
        "label": c.and_then(|c| c.tree.as_ref()).map(|t| text(&t.label)),
        "suspended": open.is_none(),
        "cpu_ns": u.cpu.map(|t| t.ns),
        "cpu_counted_ns": u.cpu.map(|t| t.counted_ns),
        "memory_bytes": u.memory,
        "files_bytes": open.map(|o| o.files),
        "sockets": open.map(|o| o.sockets),
        "sockets_limit": open.map(|o| o.socket_limit),
        "descriptors": open.map(|o| o.descriptors),
        "descriptors_limit": open.map(|o| o.descriptor_limit),
        "model_sessions": open.map(|o| o.sessions),
        "model_tokens": open.and_then(|o| o.tokens),
    });
    if u.memory_limit != u64::MAX {
        line["memory_limit_bytes"] = u.memory_limit.into();
    }
    line
}

#[cfg(test)]
mod tests {
    use super::*;
    use rhizo_control::{CpuTime, Egress, Limits, OpenUse, State, TreeInfo};

    fn used() -> UsageInfo {
        UsageInfo {
            cell: 3,
            cpu: Some(CpuTime {
                ns: 1_234_000_000,
                counted_ns: 10_000_000_000,
            }),
            memory: 3 << 19,
            memory_limit: 64 << 20,
            open: Some(OpenUse {
                files: 1 << 19,
                descriptors: 8,
                descriptor_limit: 1024,
                sockets: 3,
                socket_limit: 256,
                sessions: 2,
                tokens: Some(700),
            }),
        }
    }

    fn named(image: &[u8], label: &[u8]) -> CellInfo {
        CellInfo {
            id: 3,
            image: image.to_vec(),
            state: State::Running,
            tree: Some(TreeInfo {
                parent: 0,
                root: 3,
                label: label.to_vec(),
                limits: Limits::NONE,
                egress: Egress::None,
                module: false,
                modules: None,
            }),
        }
    }

    /// Each figure under its column, and a dash for each the kernel does
    /// not know, never a zero.
    #[test]
    fn a_row_says_what_is_known() {
        let words = |u: &UsageInfo, c| {
            let row = row(u, c);
            let cells = row.split("  ").map(str::trim);
            let cells = cells.filter(|w| !w.is_empty()).map(String::from);
            cells.collect::<Vec<_>>().join("|")
        };
        let c = named(b"python", b"");
        assert_eq!(
            words(&used(), Some(&c)),
            "3|1.234 s in 10.0 s|1.5 of 64.0|0.5|3 of 256|8 of 1024|2, 700 tokens|python"
        );
        let mut first = used();
        first.cpu = None;
        first.memory_limit = u64::MAX;
        first.open.as_mut().unwrap().tokens = None;
        assert_eq!(
            words(&first, None),
            "3|counting|1.5|0.5|3 of 256|8 of 1024|2, tokens unknown|-"
        );
        // A copy that wrote little holds something.
        let mut copy = used();
        copy.memory = 36 << 10;
        copy.open.as_mut().unwrap().files = 0;
        assert_eq!(
            words(&copy, None),
            "3|1.234 s in 10.0 s|36 KiB of 64.0|0.0|3 of 256|8 of 1024|2, 700 tokens|-"
        );
        let suspended = UsageInfo {
            cpu: None,
            open: None,
            ..used()
        };
        let c = named(b"python", b"a\x1b[2J\"");
        assert_eq!(
            words(&suspended, Some(&c)),
            "3|-|1.5 of 64.0|-|-|-|-|a\\u{1b}[2J\" (python)"
        );
        // The names of the columns are where the columns are.
        let row = row(&used(), Some(&c));
        for (column, cell) in [("CPU", "1.234"), ("MEMORY", "1.5"), ("NAME", "a\\u")] {
            assert_eq!(HEAD.find(column), row.find(cell), "{column}");
        }
    }

    /// A name with a quote, a newline and an escape character keeps its line
    /// one object; what is unknown is `null`, and a limit there is not has
    /// no field.
    #[test]
    fn a_line_is_one_object() {
        let c = named(b"a\"b\nc\x1bd", b"l\"");
        let line = cell(&used(), Some(&c)).to_string();
        assert!(!line.contains(['\n', '\x1b']), "{line}");
        let read: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(read["image"], "a\"b\nc\u{1b}d");
        assert_eq!(read["label"], "l\"");
        assert_eq!(read["cpu_ns"], 1_234_000_000);
        assert_eq!(read["memory_limit_bytes"], 64 << 20);
        assert_eq!(read["model_tokens"], 700);
        let suspended = UsageInfo {
            cpu: None,
            open: None,
            memory_limit: u64::MAX,
            ..used()
        };
        let read = cell(&suspended, None);
        for unknown in [
            "image",
            "label",
            "cpu_ns",
            "cpu_counted_ns",
            "files_bytes",
            "sockets",
            "descriptors",
            "model_sessions",
            "model_tokens",
        ] {
            assert_eq!(read.get(unknown), Some(&Value::Null), "{unknown}");
        }
        assert_eq!(read.get("memory_limit_bytes"), None);
        assert_eq!(read["memory_bytes"], 3 << 19);
    }
}
