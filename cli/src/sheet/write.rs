//! `rhizo write SHEET CHECKS --llm URL --model NAME` (design D9 of
//! `add-cell-creator`): one agent writes the checks of a sheet's program and
//! then another writes the program, until `rhizo` sees every check pass.
//! They get the sheet's words and where its files are in the cell: never what
//! a file holds, nor its name on this computer.

use super::check::{Checks, tell};
use super::{Sheet, is_label, quoted, source};
use crate::chat::session::{Event, Role, Session, Unstarted};
use crate::client::Client;
use crate::state::Dir;
use crate::{audit, module, shown};
use rhizo_control::Request;
use serde_json::{Value, json};
use std::io::Write;
use std::path::Path;

/// How often an agent may give something that is wrong.
const TRIES: usize = 3;
/// Most characters it is told of what is wrong.
const TOLD: usize = 2048;

/// What both agents know: what the sheet says of the program at `at`.
fn known(sheet: &Sheet, at: &str) -> String {
    let runs = match &sheet.image {
        Some(image) => format!("the image {}", image.name),
        None => sheet.program.clone(),
    };
    let args: Vec<_> = sheet.args.iter().map(|a| quoted(a)).collect();
    let mut known = format!(
        "What the program is for: {}\nThe program is the file {at}. It is run by {runs} with the \
         arguments {}, and has {} MiB of memory.",
        sheet.purpose,
        args.join(" "),
        sheet.memory >> 20
    );
    let others: Vec<_> = (sheet.files.iter().map(|f| f.at.as_str()))
        .filter(|a| *a != at)
        .collect();
    known += &match &others[..] {
        [] => "\nThere are no files for it to read.".into(),
        others => format!("\nIt finds these files: {}", others.join(", ")),
    };
    known
}

/// The checks of the program at `at` that an agent gave as `given`, as a file
/// of them. A text without its last end of line gets one: that is what a
/// program prints, and what is not seen is not left to a model.
fn checks(given: &str, at: &str) -> Result<String, String> {
    let given: Value = serde_json::from_str(given).unwrap_or_default();
    let list = |key: &str| given[key].as_array().cloned().unwrap_or_default();
    let text = |v: &Value, key: &str| {
        let what = v[key]
            .as_str()
            .ok_or_else(|| format!("`{key}` has to be a text"));
        what.map(String::from)
    };
    let lined = |mut text: String| {
        if !text.is_empty() && !text.ends_with('\n') {
            text.push('\n');
        }
        quoted(&text)
    };
    let mut out = format!("rhizo-checks = 1\nuses = [{}]\n", quoted(at));
    for check in list("checks") {
        out += "\n[[check]]\n";
        if let Some(name) = check["name"].as_str().filter(|n| is_label(n)) {
            out += &format!("name = {}\n", quoted(name));
        }
        let (input, prints) = (text(&check, "input")?, text(&check, "prints")?);
        out += &format!("input = {}\nprints = {}\n", lined(input), lined(prints));
        match &check["exit"] {
            Value::Null => {}
            Value::Number(code) => out += &format!("exit = {code}\n"),
            _ => return Err("`exit` has to be a number".into()),
        }
    }
    for data in list("data") {
        let (at, holds) = (text(&data, "at")?, text(&data, "holds")?);
        out += &format!(
            "\n[[data]]\nat = {}\nholds = {}\n",
            quoted(&at),
            lined(holds)
        );
    }
    Ok(out)
}

/// An agent of `role` gives something until `take` takes it, which else says
/// why not. The error of the last try is the one returned.
fn given<T>(
    session: &mut Session,
    of: (&str, &str),
    (role, there): (Role, &str),
    mut take: impl FnMut(&str) -> Result<Result<T, String>, String>,
) -> Result<T, String> {
    let started = session.giver(of, role, there, |line| println!("{line}"));
    let (cell, _) = started.map_err(|e: Unstarted| e.words("End one with `rhizo kill`"))?;
    let mut wrong = 0;
    let mut talk = || {
        session.send(cell, "Begin.")?;
        loop {
            let why = match session.next()? {
                Event::Proposed { cell: c, sheet } if c == cell => match take(&sheet)? {
                    Ok(taken) => return Ok(taken),
                    Err(why) => why,
                },
                Event::Turn { cell: c, .. } if c == cell => {
                    "Nothing was given: call the tool.".into()
                }
                Event::Ended { cell: c, .. } if c == cell => {
                    return Err(format!("the agent in cell {cell} ended"));
                }
                _ => continue,
            };
            wrong += 1;
            if wrong == TRIES {
                return Err(why);
            }
            let why: String = why.replace('\n', " ").chars().take(TOLD).collect();
            session.send(cell, &format!("error: {}", shown(why.as_bytes())))?;
        }
    };
    let done = talk();
    // One that ended already needs no end.
    let _ = Client::call(session.client(), &Request::Kill(cell));
    done
}

/// Keeps `text` in a new file at `path`.
fn keep(path: &Path, text: &str) -> Result<(), String> {
    std::fs::File::create_new(path)
        .and_then(|mut f| f.write_all(text.as_bytes()))
        .map_err(|e| format!("{}: {e}", path.display()))
}

/// The one file of `sheet` that is not in its `folder` yet: its place in the
/// cell and its name.
fn missing(sheet: &Sheet, folder: &Path) -> Result<(String, String), String> {
    let plain = |from: &str| !from.contains('/') && from != "..";
    let mut missing = (sheet.files.iter())
        .filter(|f| plain(&f.from) && std::fs::symlink_metadata(folder.join(&f.from)).is_err());
    match (missing.next(), missing.next()) {
        (Some(f), None) => Ok((f.at.clone(), f.from.clone())),
        (None, _) => Err(
            "the program to write is a `[[file]]` whose `from` is a name with no \
                          file beside the sheet yet: there is none"
                .into(),
        ),
        _ => Err(
            "more than one `[[file]]` is not beside the sheet: only the program can be \
                  missing"
                .into(),
        ),
    }
}

/// `rhizo write SHEET CHECKS`: the checks if there are none, and the program.
pub fn write(dir: &Dir, sheet: &Path, checks_at: &Path, of: (&str, &str)) -> Result<(), String> {
    let at = |file: &Path, e: String| format!("{}: {e}", file.display());
    let folder = sheet.parent().unwrap_or(Path::new(""));
    let wanted = Sheet::parse(&source(sheet)?).map_err(|e| at(sheet, e))?;
    if wanted.purpose.is_empty() {
        return Err(at(sheet, "say in `purpose` what the program does".into()));
    }
    let (place, name) = missing(&wanted, folder).map_err(|e| at(sheet, e))?;
    let known = known(&wanted, &place);
    // What the program would be tested on, or why these are no checks of it.
    let on = |checks: &Checks, program: &str| {
        checks.on(wanted.clone(), (folder, dir), Some((&place, program)))
    };
    let mut client = Client::connect(dir)?;
    let mut session = Session::new(&mut client);
    if !checks_at.exists() {
        let text = given(&mut session, of, (Role::Check, &known), |given| {
            let text = checks(given, &place);
            Ok(text.and_then(|text| {
                on(&Checks::parse(&text)?, "")?;
                Ok(text)
            }))
        });
        let text = text.map_err(|e| format!("no checks were written: {e}"))?;
        keep(checks_at, &text)?;
        println!("the checks are in {}: read them", checks_at.display());
    }
    let its = source(checks_at)?;
    let checks = Checks::parse(&its).map_err(|e| at(checks_at, e))?;
    on(&checks, "").map_err(|e| at(checks_at, e))?;
    let there = format!("{known}\nOne of its checks: {}", checks.first().example());
    let mut tries = 0;
    let text = given(&mut session, of, (Role::Write, &there), |given| {
        let given: Value = serde_json::from_str(given).unwrap_or_default();
        let Some(text) = given["text"].as_str() else {
            return Ok(Err("`text` has to be the text of the program".into()));
        };
        tries += 1;
        println!("try {tries}:");
        let on = match on(&checks, text) {
            Ok(on) => on,
            Err(why) => return Ok(Err(why)),
        };
        let done = checks.run(dir, &on)?;
        if tell(&done) == 0 {
            return Ok(Ok(text.to_string()));
        }
        let failed = done.iter().filter_map(|(_, why)| why.clone());
        Ok(Err(failed.collect::<Vec<_>>().join("\n")))
    });
    let record = json!({
        "kind": "program-written", "sheet": wanted.name, "model": of.1, "tries": tries,
        "checks": module::sha256(its.as_bytes()),
        "program": text.as_ref().ok().map(|t| module::sha256(t.as_bytes())),
    });
    audit::append_host(&audit::dir(&dir.0), &record)?;
    let text = text.map_err(|_| "no program passed the checks: none was kept".to_string())?;
    keep(&folder.join(&name), &text)?;
    println!(
        "{} passes them: `rhizo create {}` makes its cell",
        folder.join(&name).display(),
        sheet.display()
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const SHEET: &str = "rhizo-cell = 1\npurpose = \"Adds the numbers\"\nprogram = \"python\"\n\
        args = [\"/main.py\"]\n[[file]]\nfrom = \"main.py\"\nat = \"/main.py\"\n\
        [[file]]\nfrom = \"/home/me/secret-name.csv\"\nat = \"/data.csv\"\n";

    /// Spec `cell-creator`, "Checks are compared, not judged": neither agent
    /// is told more of the owner's file than its place.
    #[test]
    fn agents_know_where_the_owners_file_is_and_no_more() {
        let sheet = Sheet::parse(SHEET).unwrap();
        let known = known(&sheet, "/main.py");
        assert!(known.contains("Adds the numbers") && known.contains("files: /data.csv"));
        assert!(
            !known.contains("secret-name") && !known.contains("/home"),
            "{known}"
        );
    }

    #[test]
    fn what_an_agent_gives_is_a_file_of_checks() {
        let given = r#"{"checks": [{"input": "1\n2", "prints": "3"}, {"input": "", "prints": "", "exit": 2}],
            "data": [{"at": "/data.csv", "holds": "a,\"b\""}], "uses": ["/data.csv"]}"#;
        let text = checks(given, "/main.py").unwrap();
        let its = Checks::parse(&text).unwrap();
        let example = its.first().example();
        assert!(
            example.contains(r#"input "1\n2\n" it prints "3\n""#),
            "{example}"
        );
        // It names no file of the owner's to be read.
        assert_eq!(text.matches("uses").count(), 1, "{text}");
        let dir = Dir(std::env::temp_dir().join("rhizo-no-such-state"));
        let sheet = Sheet::parse(&SHEET.replace("python", "idle")).unwrap();
        let on = its.on(sheet, (Path::new("/"), &dir), Some(("/main.py", "code")));
        assert_eq!(on.unwrap().contents, [&b"code"[..], b"a,\"b\"\n"]);
        for (given, why) in [
            ("no", "no `[[check]]`"),
            (
                r#"{"checks": [{"input": 1, "prints": "3"}]}"#,
                "`input` has to be",
            ),
            (
                r#"{"checks": [{"input": "", "prints": "", "exit": "0"}]}"#,
                "`exit` has",
            ),
            (
                r#"{"checks": [{"input": "", "prints": "", "exit": 900}]}"#,
                "0 to 255",
            ),
        ] {
            let said = checks(given, "/main.py").and_then(|t| Checks::parse(&t).map(drop));
            assert!(
                said.as_ref().is_err_and(|e| e.contains(why)),
                "{given}: {said:?}"
            );
        }
    }

    #[test]
    fn only_a_file_that_is_not_there_is_written() {
        let folder = std::env::temp_dir().join(format!("rhizo-missing-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let sheet = Sheet::parse(SHEET).unwrap();
        let program = ("/main.py".to_string(), "main.py".to_string());
        assert_eq!(missing(&sheet, &folder), Ok(program));
        keep(&folder.join("main.py"), "mine").unwrap();
        assert!(missing(&sheet, &folder).is_err());
        assert!(keep(&folder.join("main.py"), "other").is_err());
        assert_eq!(std::fs::read(folder.join("main.py")).unwrap(), b"mine");
        std::fs::remove_dir_all(&folder).unwrap();
    }
}
