//! What each cell uses, through `rhizo stats` and a scope (change
//! `show-cell-usage`).

use super::*;
use rhizo_control::Error;
use serde_json::Value;

/// Whether `row` is the one of cell `id`.
fn is(row: &Value, id: &str) -> bool {
    row["id"].as_u64() == id.parse().ok()
}

/// What `--json` says of cell `id`, asked alone.
fn alone(ok: &dyn Fn(&[&str]) -> Result<String>, id: &str) -> Result<Value> {
    let out = ok(&["stats", id, "--json"])?;
    let row: Value = serde_json::from_str(out.trim()).map_err(|e| format!("{out:?}: {e}"))?;
    match is(&row, id) {
        true => Ok(row),
        false => Err(format!("`stats {id} --json` said {out:?}")),
    }
}

/// Spec `isolation`, "A first limit wherever a cell runs", as `rhizo policy`
/// and `rhizo fork` give it: two copies of a published template of 4 MiB, one
/// that is limited once it is placed and one placed below another cell, count
/// the pages they write.
pub(super) fn copies_use(ok: &dyn Fn(&[&str]) -> Result<String>) -> Result {
    let id_of = |words: &[&str]| cell_in(&ok(words)?).map(|id| id.to_string());
    let copy = |template: &str, place: &[&str]| -> Result<String> {
        let out = ok(&[&["fork", template, "1"], place].concat())?;
        let id = out
            .split_once("into [")
            .and_then(|(_, l)| l.split_once(']'));
        id.map(|(id, _)| id.to_string())
            .ok_or(format!("no copy in {out:?}"))
    };
    let holds = |id: &str| -> Result {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let row = alone(ok, id)?;
            if row["memory_bytes"].as_u64() >= Some(4 << 20) {
                return Ok(());
            }
            if Instant::now() > deadline {
                return Err(format!("{id} wrote 4 MiB: {row}"));
            }
            thread::sleep(Duration::from_millis(20));
        }
    };
    let write = [
        "run", "scoped", "--detach", "--", "write", "4", "/data", "wait",
    ];
    let template = id_of(&write)?;
    holds(&template)?;
    ok(&["freeze", &template])?;
    ok(&["publish", &template])?;
    let parent = id_of(&["run", "idle", "--detach", "--mem", "32M", "--cells", "1"])?;
    let root = copy(&template, &["--label", "copy"])?;
    ok(&["policy", &root, "--mem", "8M"])?;
    let below = [
        "--parent",
        &parent,
        "--mem",
        "8M",
        "--sockets",
        "0",
        "--cells",
        "0",
    ];
    let child = copy(&template, &below)?;
    holds(&root)?;
    holds(&child)?;
    for id in [&child, &root, &parent, &template] {
        ok(&["kill", id])?;
        ok(&["kill", id])?; // forget it
    }
    Ok(())
}

/// Spec `control-plane`, "What each cell uses", "Use for programs" and
/// "Questions of use change nothing": a cell that spins and one that waits,
/// before and after their CPU time is counted, across a suspend, once one
/// ended, and from a scope on the other.
pub(super) fn cells_use(
    rhizo: &Path,
    state: &Path,
    ok: &dyn Fn(&[&str]) -> Result<String>,
) -> Result {
    let run = |image| -> Result<String> {
        let words = ["run", image, "--detach", "--mem", "32M"];
        cell_in(&ok(&words)?).map(|id| id.to_string())
    };
    let (busy, idle) = (run("spin")?, run("idle")?);
    let line = |out: &str, id: &str| {
        let mut lines = out.lines();
        let line = lines.find(|l| l.split_whitespace().next() == Some(id));
        line.map(String::from)
            .ok_or(format!("no line of {id} in {out:?}"))
    };
    let first = ok(&["stats"])?;
    for (id, image) in [(&busy, "spin"), (&idle, "idle")] {
        let l = line(&first, id)?;
        if !["counting", " of 32.0", image]
            .iter()
            .all(|w| l.contains(w))
        {
            return Err(format!("asked about first, cell {id} has {l:?}"));
        }
    }
    thread::sleep(Duration::from_secs(1));
    let second = ok(&["stats", "--json"])?;
    let rows: std::result::Result<Vec<Value>, _> =
        second.lines().map(serde_json::from_str).collect();
    let rows = rows.map_err(|e| format!("{second:?}: {e}"))?;
    let ns = |id: &str| {
        let row = rows.iter().find(|r| is(r, id));
        row.and_then(|r| r["cpu_ns"].as_u64())
            .ok_or(format!("no CPU time of {id} in {second:?}"))
    };
    // The host may give the VM's CPU to others meanwhile.
    if rows[0]["kind"] != "vm" || ns(&busy)? < 100_000_000 || ns(&idle)? > ns(&busy)? / 10 {
        return Err(format!("{busy} spun and {idle} waited: {second:?}"));
    }
    ok(&["suspend", &busy])?;
    let held = alone(ok, &busy)?;
    let kept = held["cpu_ns"].as_u64().unwrap_or(0);
    if kept < ns(&busy)? || !held["sockets"].is_null() || !held["descriptors"].is_null() {
        return Err(format!("{busy} is suspended: {held}"));
    }
    ok(&["resume", &busy])?;
    let after = alone(ok, &busy)?;
    if after["cpu_ns"].as_u64().unwrap_or(0) < kept || after["descriptors"] != 3 {
        return Err(format!("{busy} had {kept} ns, resumed: {after}"));
    }

    // A first memory limit, given while the cell is suspended.
    let free = cell_in(&ok(&["run", "spin", "--detach"])?)?.to_string();
    ok(&["suspend", &free])?;
    ok(&["policy", &free, "--mem", "32M"])?;
    ok(&["resume", &free])?;
    let limited = alone(ok, &free)?;
    if limited["memory_limit_bytes"] != 32 << 20 {
        return Err(format!("limited to 32 MiB while suspended: {limited}"));
    }
    ok(&["kill", &free])?;
    ok(&["kill", &free])?; // forget it

    // A subtree suspended as one: every member keeps its time.
    let root = ok(&["run", "spin", "--detach", "--mem", "128M", "--cells", "2"])?;
    let mut tree = vec![cell_in(&root)?.to_string()];
    for _ in 0..2 {
        let mut child = vec!["run", "spin", "--detach", "--parent", &tree[0]];
        child.extend(["--mem", "32M", "--sockets", "0", "--cells", "0"]);
        let child = cell_in(&ok(&child)?)?.to_string();
        tree.push(child);
    }
    ok(&["stats"])?; // their time is counted from now on
    thread::sleep(Duration::from_secs(1));
    let time = |id: &String| {
        let row = alone(ok, id)?;
        let ns = row["cpu_ns"].as_u64().filter(|&ns| ns > 10_000_000);
        ns.ok_or(format!("{id} of {tree:?} has {row}"))
    };
    let ran: Result<Vec<u64>> = tree.iter().map(time).collect();
    ok(&["suspend", &tree[0], "--tree"])?;
    let kept: Result<Vec<u64>> = tree.iter().map(time).collect();
    let (ran, kept) = (ran?, kept?);
    if kept.iter().zip(&ran).any(|(kept, ran)| kept < ran) {
        return Err(format!("{tree:?} ran {ran:?} ns, suspended {kept:?}"));
    }
    ok(&["kill", &tree[0]])?;
    for id in &tree {
        ok(&["kill", id])?; // forget it
    }

    // A scope on the cell that waits.
    let scope = Scope::start(rhizo, state, idle.parse().map_err(|_| "no cell")?)?;
    let mut client = scope.connect()?;
    let mut asked = |id, cell: &str| -> Result<Message> {
        let cell = cell.parse().map_err(|_| "no cell")?;
        let request = Request::Usage { from: 0, cell };
        client
            .write_all(&request.encode(id))
            .map_err(|e| e.to_string())?;
        read_reply(&mut client, id)
    };
    for (id, cell) in [(1, "0"), (2, &idle)] {
        let reply = asked(id, cell)?;
        let Message::Done {
            body: Body::Part { end: 0, body, .. },
            ..
        } = &reply
        else {
            return Err(format!("a scope asks for {cell}: {reply:?}"));
        };
        let Body::Usage(rows) = &**body else {
            return Err(format!("a scope asks for {cell}: {body:?}"));
        };
        if rows.len() != 1 || rows[0].cell.to_string() != idle || rows[0].cpu.is_none() {
            return Err(format!("a scope on {idle} asks for {cell}: {rows:?}"));
        }
    }
    match asked(3, &busy)? {
        Message::Failed {
            error: Error::Denied,
            ..
        } => {}
        other => return Err(format!("a scope asks for {busy}, outside: {other:?}")),
    }
    drop(scope);
    let refused = format!("usage cell {busy}, scoped to cell {idle}: ");
    let deadline = Instant::now() + Duration::from_secs(10);
    let audited = loop {
        let log = ok(&["audit", "tail"])?;
        if log.contains(&refused) || Instant::now() > deadline {
            break log;
        }
        thread::sleep(Duration::from_millis(20));
    };
    // Of all the questions, that one.
    let about: Vec<&str> = audited.lines().filter(|l| l.contains("usage")).collect();
    if about.len() != 1 || !about[0].contains(&refused) {
        return Err(format!("the audit log has {about:?}, not `{refused}` once"));
    }

    ok(&["kill", &busy])?;
    match ok(&["stats", &busy]) {
        Err(e) if e.contains("not running") => {}
        other => return Err(format!("{busy} ended, and `stats {busy}`: {other:?}")),
    }
    let left = ok(&["stats"])?;
    if line(&left, &busy).is_ok() || line(&left, &idle).is_err() {
        return Err(format!("{busy} ended, {idle} did not: {left:?}"));
    }
    ok(&["kill", &idle])?;
    for id in [&busy, &idle] {
        ok(&["kill", id])?; // forget it
    }
    Ok(())
}
