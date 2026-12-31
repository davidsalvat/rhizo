use super::super::{Board, lock};
use super::*;
use crate::sheet::Sheet;
use proptest::prelude::*;
use std::sync::Mutex;

fn folder(name: &str) -> Dir {
    let dir = std::env::temp_dir().join(format!("rhizo-maker-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    Dir(dir)
}

#[test]
fn the_card_is_of_the_sheet_and_not_of_what_it_says() {
    let dir = folder("card");
    let file = dir.0.join("data.csv");
    std::fs::write(&file, "a,b\n").unwrap();
    let asked = json!({"sheet": {
        "program": "python", "args": ["-c", " x"], "memory": "256M", "cpus": "0.5", "ends": "",
        "purpose": "memory: 1 MiB\nnetwork: none\u{202e}<b>",
        "network": "tcp:1.2.3.4:443",
        "files": [{"from": file, "at": "/data.csv"}], "skills": ["csv"],
    }});
    let card = card(&dir, &asked).unwrap();
    assert_eq!(
        (&card["name"], &card["asked"]),
        (&json!("python"), &json!(true))
    );
    let row = |name: &str| {
        let rows = card["rows"].as_array().unwrap().iter();
        let of: Vec<_> = rows
            .filter(|r| r[0] == name)
            .map(|r| r[1].as_str().unwrap())
            .collect();
        assert_eq!(of.len(), 1, "{name}: {of:?}");
        of[0].to_string()
    };
    assert_eq!(
        (row("memory"), row("CPUs")),
        ("256 MiB".into(), "0.5".into())
    );
    assert_eq!(row("network"), "tcp:1.2.3.4/32:443");
    assert_eq!((row("arguments"), row("")), ("-c".into(), " x".into()));
    assert!(row("CAREFUL").contains("leave this computer"));
    // The skill's words and the sheet's are one row each, in one line.
    assert_eq!(
        row("it says"),
        r"memory: 1 MiB\u{a}network: none\u{202e}<b>"
    );
    std::fs::remove_dir_all(&dir.0).unwrap();
}

#[test]
fn what_is_wrong_is_said_without_a_line() {
    let dir = folder("wrong");
    for (sheet, why) in [
        (json!({}), "`program` names one"),
        (json!({"program": "python", "memory": "lots"}), "`memory`"),
        (json!({"program": "python", "image": "x"}), "not both"),
        (
            json!({"program": "python", "skills": ["gone"]}),
            "no skill `gone`",
        ),
        (
            json!({"program": "python", "files": [{"from": "/gone", "at": "/a"}]}),
            "/gone",
        ),
    ] {
        let said = card(&dir, &json!({ "sheet": sheet })).unwrap_err();
        assert!(said.contains(why) && !said.contains("line "), "{said}");
    }
    let grouped = json!({"sheet": {"program": "python"}, "group": "../x"});
    assert!(card(&dir, &grouped).is_err());
    std::fs::remove_dir_all(&dir.0).unwrap();
}

/// Spec `cell-creator`, "What is approved is what is made".
#[test]
fn only_the_card_that_was_seen_is_made() {
    let dir = folder("made");
    let file = dir.0.join("data");
    std::fs::write(&file, "seen").unwrap();
    let work = Arc::new(Work {
        dir: dir.clone(),
        board: Arc::new(Board::default()),
        agent: None,
        steps: None,
        starting: Mutex::default(),
        sweeping: Mutex::default(),
        confirm: Default::default(),
        python: std::sync::OnceLock::new(),
        doors: Vec::new(),
    });
    let sheet = json!({"program": "python", "files": [{"from": file, "at": "/data"}]});
    let code = card(&dir, &json!({ "sheet": sheet })).unwrap()["code"].clone();
    let tasks = || lock(&work.board.tasks).whole(Instant::now()).0;
    let approved = || std::fs::read_dir(crate::audit::dir(&dir.0)).is_ok_and(|d| d.count() > 0);

    std::fs::write(&file, "changed").unwrap();
    for code in [&code, &Value::Null, &json!("")] {
        let why = work
            .make(&json!({ "sheet": sheet, "code": code }))
            .unwrap_err();
        assert!(why.contains("changed since"), "{why}");
    }
    assert!(!approved() && !tasks().contains("python"));
    std::fs::write(&file, "seen").unwrap();
    let made = work.make(&json!({ "sheet": sheet, "code": code })).unwrap();
    assert_eq!(made, json!({ "task": 1 }));
    assert!(approved() && tasks().contains("\"made\":true"));
    let written = work.board.with(|t| t.say(1, "hello", Instant::now()));
    assert!(written.is_err(), "nothing reads it");
    // No VM is there: its task says so.
    let start = Instant::now();
    while !tasks().contains("\"ended\"") {
        assert!(start.elapsed().as_secs() < 20, "{}", tasks());
        std::thread::yield_now();
    }
    std::fs::remove_dir_all(&dir.0).unwrap();
}

#[test]
fn a_proposal_is_read_as_the_form_and_asks_nothing_of_the_host() {
    let dir = folder("proposal");
    let file = dir.0.join("secret");
    std::fs::write(&file, "seen").unwrap();
    let asked = |asked: Value| proposal(&dir, true, &asked.to_string());
    let of = |a: Value| {
        let it = asked(a);
        (it.sheet, it.why)
    };
    // Numbers are taken, and what it is not told of is left out.
    let (sheet, why) = of(json!({
        "name": "a", "program": "python", "args": ["-c", " x", 1], "cpus": 0.5,
        "files": [{"from": file, "at": "/f"}], "skills": ["csv"], "from": "/",
    }));
    assert_eq!(why, None);
    assert_eq!(sheet["cpus"], "0.5");
    assert_eq!(sheet["args"], json!(["-c", " x", "1"]));
    assert_eq!(
        (&sheet["files"], &sheet["skills"], &sheet["from"]),
        (&json!([]), &json!([]), &Value::Null)
    );
    // Whether a file is there or not, the same is said.
    let image = |name: &str| of(json!({ "image": name })).1.unwrap();
    let [there, not] = [file.to_str().unwrap(), "/nowhere"].map(|name| {
        let said = image(name);
        assert!(said.contains(name), "{said}");
        said.replace(name, "")
    });
    assert_eq!(there, not);
    for (asked, wrong) in [
        (json!({}), "a program or an image"),
        (json!([1]), "a program or an image"),
        (json!({"program": "csv-reader"}), "no program csv-reader"),
        (json!({"program": "python", "image": "x"}), "not both"),
        (json!({"program": "python", "memory": "lots"}), "`memory`"),
        (
            json!({"program": "python", "network": "a.example"}),
            "PROTO:CIDR:PORTS",
        ),
        (json!({"program": "a\nb"}), "no program"),
    ] {
        let why = of(asked).1.unwrap();
        assert!(why.contains(wrong) && !why.contains('\n'), "{why}");
    }
    let none = proposal(&dir, false, r#"{"program": "python"}"#).why;
    assert!(none.unwrap().contains("no python"));
    assert!(
        super::there(&dir, true, None).contains("python")
            && !super::there(&dir, false, None).contains("python")
    );
    std::fs::remove_dir_all(&dir.0).unwrap();
}

/// Spec `cell-creator`, "Agents propose and do not make": what a program is
/// written for says what it does and runs it, and is small.
#[test]
fn a_program_is_written_for_a_cell_that_runs_it() {
    let dir = folder("to-write");
    let sheet = |change: Value| {
        let mut asked = json!({
            "name": "sums", "purpose": "Adds", "program": "python", "args": ["/main.py"],
            "write": "/main.py",
        });
        for (key, value) in change.as_object().unwrap() {
            asked[key] = value.clone();
        }
        let it = proposal(&dir, true, &asked.to_string());
        assert_eq!(it.why, None);
        to_write(&dir, &it.sheet, None, &it.write.unwrap())
    };
    let wanted = sheet(json!({})).unwrap();
    assert_eq!(wanted.files[0].at, "/main.py");
    for (change, wrong) in [
        (json!({"purpose": ""}), "`purpose` has to"),
        (json!({"args": ["-c", "1"]}), "`args` has to have /main.py"),
        (json!({"memory": "1G"}), "at most 512M"),
        (json!({"cpus": 4}), "2 cpus"),
        (
            json!({"write": "main.py", "args": ["main.py"]}),
            "`write` has to",
        ),
    ] {
        let why = sheet(change.clone()).unwrap_err();
        assert!(why.contains(wrong), "{change}: {why}");
    }
    std::fs::remove_dir_all(&dir.0).unwrap();
}

proptest! {
    /// No text of the form writes another line of the sheet.
    #[test]
    fn a_text_stays_in_its_place(purpose in ".*", arg in "[ -~\n\"\\\\]*") {
        let fields = json!({ "program": "python", "purpose": purpose, "args": [arg] });
        let source = written(&fields);
        if let Ok(sheet) = Sheet::parse(&source) {
            let mut plain = Sheet::parse("rhizo-cell = 1\nprogram = \"python\"").unwrap();
            plain.purpose = purpose.trim().into();
            plain.args = vec![arg];
            prop_assert_eq!(sheet, plain);
        }
    }
}

/// Spec `cell-creator`, "Rules once, then exceptions": the form's rules are
/// those the owner saw, and nothing starts with others.
#[test]
fn the_card_of_a_group_is_of_its_rules() {
    let dir = folder("rules");
    let mut asked = json!({"rules": {
        "name": "team", "memory": "256M", "cells": "3", "cpus": "", "network": "none",
        "programs": ["python", " "], "skills": ["csv"],
    }});
    let card = rules_card(&dir, &asked).unwrap();
    let rows = card["rows"].to_string();
    assert_eq!(card["name"], "team");
    for has in ["256 MiB", "3 at once", "python", "csv@"] {
        assert!(rows.contains(has), "{has}: {rows}");
    }
    asked["code"] = card["code"].clone();
    asked["rules"]["memory"] = "1G".into();
    assert_eq!(start_group(&dir, &asked), Err(CHANGED.into()));
    for (key, value, why) in [
        ("cells", json!("many"), "`cells` is 1 to 64"),
        ("memory", json!("lots"), "`memory`"),
        ("name", json!("a b"), "`name"),
        ("skills", json!(["gone"]), "no skill `gone`"),
    ] {
        let mut wrong = asked.clone();
        wrong["rules"][key] = value;
        let said = rules_card(&dir, &wrong).unwrap_err();
        assert!(said.contains(why) && !said.contains("line "), "{said}");
    }
    assert!(rules_card(&dir, &json!({"group": "../x"})).is_err());
    std::fs::remove_dir_all(&dir.0).unwrap();
}
