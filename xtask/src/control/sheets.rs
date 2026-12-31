//! `rhizo create`: a cell from its sheet (change `add-cell-creator`).

use super::*;
use crate::hostnet;

/// Runs `rhizo` with these words: whether it succeeded, and what it said.
pub(super) type Run<'a> = &'a dyn Fn(&[&str]) -> Result<(bool, String)>;

/// The code on a sheet's card.
pub(super) fn code_in(card: &str) -> Result<String> {
    let mut lines = card.lines().map(str::trim_start);
    let code = lines.find_map(|l| l.strip_prefix("code:"));
    Ok(code.ok_or(format!("no code in {card:?}"))?.trim().into())
}

/// Spec `cell-creator`, "One sheet says all a cell gets" and "What is approved
/// is what is made".
pub(super) fn check(files: &Path, ok: &dyn Fn(&[&str]) -> Result<String>, run: Run) -> Result {
    let (sheet, data) = (files.join("cell.toml"), files.join("data"));
    let path = sheet.display().to_string();
    let write = |path: &Path, text: &str| {
        std::fs::write(path, text).map_err(|e| format!("{}: {e}", path.display()))
    };
    let must = |good: bool, what: &str, out: &str| match good {
        true => Ok(()),
        false => Err(format!("{what}: {out}")),
    };
    write(&data, "from the owner")?;
    write(
        &sheet,
        "rhizo-cell = 1\nname = \"sheet\"\nprogram = \"spill\"\nargs = [\"1\", \"hold\"]\n\
         memory = \"8M\"\ncpus = 0.5\ncpu-time = \"30s\"\nsockets = 3\n\
         network = \"tcp:1.2.3.4:443\"\n[[file]]\nfrom = \"data\"\nat = \"/spill\"\n[[skill]]\nname = \"csv\"\n",
    )?;
    let code = || code_in(&ok(&["create", &path, "--check"])?);
    let cells = || ok(&["ps"]).map(|out| out.lines().count());
    let before = cells()?;
    // Without a terminal nothing is asked, so nothing is made.
    let (made, out) = run(&["create", &path])?;
    must(!made && out.contains("--check"), "no code", &out)?;
    // The code of what a file held is not of what it holds.
    let old = code()?;
    write(&data, "changed since")?;
    let (made, out) = run(&["create", &path, &old])?;
    must(!made && out.contains("not the code"), "an old code", &out)?;
    must(cells()? == before, "a cell was made", "")?;

    let new = code()?;
    let id = cell_in(&ok(&["create", &path, &new])?)?.to_string();
    let deadline = Instant::now() + Duration::from_secs(20);
    let tree = ok(&["ps", "--tree"])?;
    let row = tree.lines().find(|l| l.contains("sheet")).unwrap_or("");
    for says in [
        "mem 8M",
        "cpu 30s",
        "3 sockets",
        "0 cells",
        "tcp:1.2.3.4/32:443",
    ] {
        must(row.contains(says), says, &tree)?;
    }
    let said = || ok(&["stats", &id, "--json"]);
    must(
        said()?.contains("\"memory_limit_bytes\":8388608"),
        "its memory",
        &said()?,
    )?;
    let trail = ok(&["audit", "tail"])?;
    must(
        trail.contains(&new),
        "the audit log has the approval",
        &trail,
    )?;
    // It runs, with the file.
    loop {
        let out = ok(&["ps"])?;
        let row = out
            .lines()
            .find(|l| l.split_whitespace().next() == Some(&id));
        if row.is_some_and(|r| r.contains("running")) {
            break;
        }
        must(Instant::now() < deadline, "it runs", &out)?;
        thread::sleep(Duration::from_millis(20));
    }
    ok(&["kill", &id])?;
    let out = ok(&["attach", &id])?;
    must(out.contains("changed since"), "its file", &out)?;

    // One whose end comes.
    write(
        &sheet,
        "rhizo-cell = 1\nprogram = \"idle\"\nends = \"100ms\"\n",
    )?;
    let id = cell_in(&ok(&["create", &path, &code()?])?)?.to_string();
    loop {
        let trail = ok(&["audit", "tail"])?;
        let ended = |l: &str| l.contains("expired") && l.contains(&format!("kill cell {id},"));
        if trail.lines().any(ended) {
            break;
        }
        must(Instant::now() < deadline, "its end comes", &trail)?;
        thread::sleep(Duration::from_millis(20));
    }
    ok(&["kill", &id]).map(drop)
}

/// Spec `cell-creator`, "Checks are compared, not judged".
pub(super) fn tested(files: &Path, ok: &dyn Fn(&[&str]) -> Result<String>, run: Run) -> Result {
    let (sheet, checks) = (files.join("tested.toml"), files.join("checks.toml"));
    let write = |path: &Path, text: &str| {
        std::fs::write(path, text).map_err(|e| format!("{}: {e}", path.display()))
    };
    let must = |good: bool, what: &str, out: &str| match good {
        true => Ok(()),
        false => Err(format!("{what}: {out}")),
    };
    // Its file is not there: a test does not read it.
    write(
        &sheet,
        "rhizo-cell = 1\nprogram = \"spill\"\nargs = [\"2\"]\nmemory = \"8M\"\n\
         network = \"full\"\n[[file]]\nfrom = \"/no/such/file\"\nat = \"/spill\"\n",
    )?;
    let words = [
        "test",
        &sheet.display().to_string(),
        &checks.display().to_string(),
    ];
    let data = "[[data]]\nat = \"/spill\"\nholds = \"it works \"\n";
    let good = "rhizo-checks = 1\n[[check]]\nname = \"twice\"\nprints = \"it works it works \"\n";
    let cells = || ok(&["ps"]).map(|out| out.lines().count());
    let before = cells()?;
    write(&checks, good)?;
    let (passed, out) = run(&words)?;
    must(!passed && out.contains("/spill may hold"), "no data", &out)?;
    must(cells()? == before, "a cell was made", "")?;
    write(&checks, &format!("{good}{data}"))?;
    let out = ok(&words)?;
    must(out.contains("1 of 1 checks passed"), "a good one", &out)?;
    // What it says of itself is no result, and the others run all the same.
    let bad = "[[check]]\nname = \"says-so\"\nargs = [\"1\"]\nprints = \"3\"\n\
               [[check]]\nname = \"no-end\"\nargs = [\"1\", \"hold\"]\nwithin = \"1s\"\n";
    write(&checks, &format!("{good}{bad}{data}"))?;
    let (passed, out) = run(&words)?;
    for says in [
        "ok twice",
        "FAILED says-so: it printed something else",
        "FAILED no-end: it did not end within 1 s",
        "2 of 3 checks failed",
    ] {
        must(!passed && out.contains(says), says, &out)?;
    }
    Ok(())
}

/// Spec `cell-creator`, "Checks are compared, not judged": one agent writes
/// the checks, another a program that fails them and then one that does not,
/// and neither gets the name or the data of the owner's file.
pub(super) fn written(
    files: &Path,
    llm: &str,
    ok: &dyn Fn(&[&str]) -> Result<String>,
    run: Run,
) -> Result {
    let dir = files.join("written");
    let at = |name: &str| dir.join(name);
    let write = |path: &Path, text: &str| {
        std::fs::write(path, text).map_err(|e| format!("{}: {e}", path.display()))
    };
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let owners = at(&format!("{}.csv", hostnet::OWNERS));
    write(&owners, hostnet::OWNERS)?;
    let sheet = |name: &str, ends: &str| {
        let text = format!(
            "rhizo-cell = 1\nname = \"{name}\"\npurpose = \"Prints that it works{ends}\"\n\
             program = \"spill\"\nargs = [\"1\"]\nmemory = \"8M\"\n[[file]]\nfrom = \"{name}.txt\"\n\
             at = \"/spill\"\n[[file]]\nfrom = \"{}\"\nat = \"/data\"\n",
            owners.display()
        );
        write(&at(&format!("{name}.toml")), &text)
    };
    let words = |name: &str| {
        let path = |end: &str| at(&format!("{name}{end}")).display().to_string();
        let of = ["--llm", llm, "--model", "fake"].map(String::from);
        let first = ["write".to_string(), path(".toml"), path(".checks")];
        [&first[..], &of[..]].concat()
    };
    let must = |good: bool, what: &str, out: &str| match good {
        true => Ok(()),
        false => Err(format!("{what}: {out}")),
    };
    let live = || ok(&["ps"]).map(|out| out.matches("running").count());
    let before = live()?;
    sheet("right", "")?;
    let all = words("right");
    let all: Vec<_> = all.iter().map(String::as_str).collect();
    let out = ok(&all)?;
    let tries = out.contains("try 2") && !out.contains("try 3");
    must(
        tries && out.contains("FAILED check 1"),
        "the second passes",
        &out,
    )?;
    let held = std::fs::read_to_string(at("right.txt")).unwrap_or_default();
    must(held == "it works\n", "what was kept", &held)?;
    let (again, out) = run(&all)?;
    must(
        !again && out.contains("there is none"),
        "written over",
        &out,
    )?;
    // The owner runs the same checks on what is there.
    let out = ok(&["test", all[1], all[2]])?;
    must(out.contains("2 of 2 checks passed"), "tested again", &out)?;
    write(&at("right.txt"), "it breaks\n")?;
    let (passed, out) = run(&["test", all[1], all[2]])?;
    must(!passed, "one that was changed", &out)?;

    sheet("wrong", &format!(" {}", hostnet::HOPELESS))?;
    let all = words("wrong");
    let all: Vec<_> = all.iter().map(String::as_str).collect();
    let (passed, out) = run(&all)?;
    let tries = out.contains("try 3") && !out.contains("try 4");
    must(
        !passed && tries && !at("wrong.txt").exists(),
        "none passes",
        &out,
    )?;
    must(live()? == before, "an agent was left behind", "")?;
    let log = ok(&["audit", "tail"])?;
    must(log.contains("program-written"), "the log", &log)?;
    Ok(())
}

/// Spec `cell-creator`, "The kernel holds a group's totals" and "Rules once,
/// then exceptions".
pub(super) fn groups(files: &Path, ok: &dyn Fn(&[&str]) -> Result<String>, run: Run) -> Result {
    let (rules, sheet) = (files.join("rules.toml"), files.join("member.toml"));
    let (rules_at, path) = (rules.display().to_string(), sheet.display().to_string());
    let write = |path: &Path, text: &str| {
        std::fs::write(path, text).map_err(|e| format!("{}: {e}", path.display()))
    };
    let must = |good: bool, what: &str, out: &str| match good {
        true => Ok(()),
        false => Err(format!("{what}: {out}")),
    };
    write(
        &rules,
        "rhizo-rules = 1\nname = \"team\"\nmemory = \"16M\"\neach-memory = \"8M\"\n\
         programs = [\"idle\"]\n",
    )?;
    let member = "rhizo-cell = 1\nname = \"member\"\nprogram = \"idle\"\n";
    write(&sheet, &format!("{member}memory = \"8M\"\n"))?;
    let create = ["create", "--group", "team", &path];
    let (made, out) = run(&create)?;
    must(!made && out.contains("no group"), "no group yet", &out)?;
    let (made, out) = run(&["group", "start", &rules_at])?;
    must(!made && out.contains("--check"), "rules nobody saw", &out)?;
    let code = code_in(&ok(&["group", "start", &rules_at, "--check"])?)?;
    ok(&["group", "start", &rules_at, &code])?;
    let (made, out) = run(&["group", "start", &rules_at, &code])?;
    must(!made && out.contains("runs already"), "it runs", &out)?;

    // Within the rules nothing is asked; the total is the kernel's.
    let two = [ok(&create)?, ok(&create)?];
    let two = [cell_in(&two[0])?, cell_in(&two[1])?].map(|id| id.to_string());
    let (made, out) = run(&create)?;
    must(!made && out.contains("memory"), "past the total", &out)?;
    // Outside them, only what is outside is.
    write(&sheet, &format!("{member}memory = \"9M\"\n"))?;
    let (made, out) = run(&create)?;
    must(!made && out.contains("--check"), "outside the rules", &out)?;
    let card = ok(&["create", "--group", "team", &path, "--check"])?;
    let outside = card.split("outside the group's rules\n").nth(1);
    let lines: Vec<_> = (outside.unwrap_or("").lines())
        .map(str::trim_start)
        .collect();
    let [asks, allowed] = lines[..] else {
        return Err(format!("not one line outside: {card}"));
    };
    must(
        asks.starts_with("memory:") && allowed.starts_with("allowed:"),
        "its memory is outside",
        &card,
    )?;
    // The owner's yes passes the rules, not the total.
    let approved = ["create", "--group", "team", &path, &code_in(&card)?];
    ok(&["kill", &two[0]])?;
    let (made, out) = run(&approved)?;
    must(
        !made && out.contains("memory"),
        "a yes past the total",
        &out,
    )?;
    ok(&["kill", &two[1]])?;
    let third = cell_in(&ok(&approved)?)?.to_string();
    ok(&["group", "stop", "team"])?;
    let out = ok(&["ps"])?;
    let runs = |id: &String| {
        let mut rows = out
            .lines()
            .map(|l| l.split_whitespace().collect::<Vec<_>>());
        rows.any(|r| r.first() == Some(&id.as_str()) && r.contains(&"running"))
    };
    must(!runs(&third), "stopping ends all", &out)?;
    let (stopped, out) = run(&["group", "stop", "team"])?;
    must(!stopped && out.contains("does not run"), "it ended", &out)
}
