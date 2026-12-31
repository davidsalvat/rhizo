//! `rhizo create`: a cell from its sheet (change `add-cell-creator`).

use super::*;

/// Runs `rhizo` with these words: whether it succeeded, and what it said.
type Run<'a> = &'a dyn Fn(&[&str]) -> Result<(bool, String)>;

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
