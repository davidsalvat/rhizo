//! What a group did since it started (design D10 of `add-cell-creator`): by
//! the audit log and the kernel's figures, not by what an agent says.

use super::group::{self, Rules};
use crate::audit::{self, Filter, Place};
use crate::client::Client;
use rhizo_control::audit::Kind;
use rhizo_control::{Body, Request};
use serde_json::Value;
use std::collections::BTreeSet;

/// What the audit log says of a group.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Past {
    pub made: usize,
    pub ended: usize,
    /// The answers to its cards: once, always and no.
    pub answers: [usize; 3],
    /// Of the programs written for it: the checks that passed and that failed.
    pub checks: [u64; 2],
}

/// What `rhizo web` records of an answer, in the order of [`Past::answers`].
pub const ANSWERS: [&str; 3] = ["once", "always", "no"];

impl Past {
    /// Of group `name` since its last start in `records`.
    fn read(records: &[Value], name: &str) -> Self {
        let starts = |v: &Value| {
            v["host"]["kind"] == "group-started"
                && Rules::parse(v["host"]["rules"].as_str().unwrap_or_default())
                    .is_ok_and(|r| r.name == name)
        };
        let Some(at) = records.iter().rposition(starts) else {
            return Self::default();
        };
        let since = &records[at + 1..];
        let (created, ended) = (Kind::Created.as_str(), Kind::Ended.as_str());
        let mut past = Self::default();
        // Its own cell is the first root with its name. The log has the
        // kernel's numbers, not those that `rhizo ps` shows.
        let label = format!(", a root, label `{name}`,");
        let is_it = |v: &&Value| {
            v["kind"] == created && v["detail"].as_str().is_some_and(|d| d.contains(&label))
        };
        let Some(root) = since.iter().find(is_it).map(|v| &v["cell"]) else {
            return past;
        };
        let mut there = BTreeSet::new();
        for v in since {
            let cell = v["cell"].as_u64();
            let new = v["kind"] == created && v["domain"] == *root && v["cell"] != *root;
            if new && !is_copy(v["detail"].as_str().unwrap_or_default()) {
                past.made += 1;
                there.insert(cell);
            } else if v["kind"] == ended && there.remove(&cell) {
                past.ended += 1;
            } else if v["host"]["kind"] == "card-answered" && v["host"]["group"] == name {
                let of = ANSWERS.iter().position(|&a| v["host"]["answer"] == a);
                past.answers[of.unwrap_or(2)] += 1;
            } else if v["host"]["kind"] == "program-written" && v["host"]["group"] == name {
                for (sum, key) in past.checks.iter_mut().zip(["passed", "failed"]) {
                    *sum += v["host"][key].as_u64().unwrap_or_default();
                }
            }
        }
        past
    }
}

/// Whether the audit log tells a cell with `detail` as a copy: `rhizo web`
/// makes one for each message, which nobody asked for.
fn is_copy(detail: &str) -> bool {
    let (n, _) = detail.split_once(" copies of cell ").unwrap_or_default();
    !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit())
}

/// The summary of group `name`: rows, each a name and lines safe to show.
pub fn rows(client: &mut Client, name: &str) -> Result<Vec<(&'static str, String)>, String> {
    let (_, cell) = group::read(client, name)?;
    let log = audit::dir(&client.dir.0);
    let (records, _) = audit::records(&log, &Filter::default(), Place::new())?;
    let past = Past::read(&records, name);
    let [once, always, no] = past.answers;
    let mut rows = vec![
        ("cells made", past.made.to_string()),
        ("cells ended", past.ended.to_string()),
        (
            "you answered",
            format!("{once} once, {always} always, {no} no"),
        ),
    ];
    if let [passed, failed] = past.checks
        && passed + failed > 0
    {
        rows.push(("checks", format!("{passed} passed, {failed} failed")));
    }
    let Some(root) = cell else {
        return Ok(rows);
    };
    let Body::List(there) = client.list(&Request::List)?.body else {
        return Err("unexpected reply to `list`".into());
    };
    let Body::Usage(usage) = client.list(&Request::Usage { from: 0, cell: 0 })?.body else {
        return Err("unexpected reply to `usage`".into());
    };
    let of = |id: u32| {
        let mut trees = there
            .iter()
            .filter(|c| c.id == id)
            .filter_map(|c| c.tree.as_ref());
        trees.any(|t| t.root == root && t.parent != 0)
    };
    let (mut memory, mut cpu) = (0, 0);
    for u in usage.iter().filter(|u| of(u.cell)) {
        memory += u.memory;
        cpu += u.cpu.map_or(0, |t| t.ns);
    }
    // What those that ended used is not kept.
    rows.push(("memory now", crate::approvals::bytes(memory)));
    let ms = cpu / 1_000_000;
    rows.push((
        "CPU time of those there",
        format!("{}.{:03} s", ms / 1000, ms % 1000),
    ));
    Ok(rows)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// Only what came since the group's last start, and only what is its own.
    #[test]
    fn a_summary_is_of_the_group_since_it_started() {
        let start = |name: &str| {
            json!({ "host": { "kind": "group-started",
                "rules": format!("rhizo-rules = 1\nname = \"{name}\"\n") } })
        };
        let of = |kind: &str, cell: u32, domain: u32, detail: &str| json!({ "kind": kind, "cell": cell, "domain": domain, "detail": detail });
        let root = |cell: u32, name: &str| {
            let detail = format!("run idle, a root, label `{name}`, egress None");
            of("created", cell, cell, &detail)
        };
        let answer = |name: &str, answer: &str| json!({ "host": { "kind": "card-answered", "group": name, "answer": answer } });
        let written = |name: &str, passed: u64, failed: u64| {
            json!({ "host": { "kind": "program-written", "group": name,
                "passed": passed, "failed": failed } })
        };
        let mut log = vec![start("a"), root(1, "a"), of("created", 2, 1, "run x")];
        log.push(answer("a", "no"));
        assert_eq!(Past::read(&log, "a").made, 1);
        assert_eq!(Past::read(&log, "b"), Past::default());
        log.extend([start("a"), root(5, "a"), start("b"), root(6, "b")]);
        assert_eq!(Past::read(&log, "a"), Past::default());
        log.extend([
            of("created", 7, 5, "run x"),
            of("created", 8, 6, "run x"),
            of("created", 9, 5, "run x"),
            of("created", 10, 5, "1 copies of cell 7, egress None"),
            of("ended", 10, 0, "Killed"),
            // Of a cell made before, and of another group's.
            of("ended", 2, 0, "Killed"),
            of("ended", 8, 0, "Killed"),
            of("ended", 9, 0, "Exited(0)"),
            answer("a", "once"),
            answer("a", "always"),
            answer("b", "no"),
            answer("a", "once"),
            written("a", 3, 1),
            written("b", 5, 0),
            written("a", 4, 0),
        ]);
        let past = Past {
            made: 2,
            ended: 1,
            answers: [2, 1, 0],
            checks: [7, 1],
        };
        assert_eq!(Past::read(&log, "a"), past);
    }
}
