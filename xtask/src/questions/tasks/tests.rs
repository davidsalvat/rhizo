use super::*;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

/// The servers of the chat's tools, given a folder with a task's files and the
/// file of a snippet, print the reply to it.
const SERVERS: [(&str, &str, &str, &str); 2] = [
    (
        "js",
        "bun",
        "-e",
        r#"const tools = await import(process.argv[1] + "/bun/tools.js");
await tools.start();
const code = require("fs").readFileSync(process.argv[2], "utf8").replaceAll("/task/", process.argv[3]);
console.log(await tools.answer(JSON.stringify({ id: 1, tool: "run_js", code, seconds: 10 })));
process.exit();"#,
    ),
    (
        "py",
        "python3",
        "-c",
        r#"import json, sys
sys.dont_write_bytecode = True
sys.path.insert(0, sys.argv[1] + "/python")
import tools
code = open(sys.argv[2]).read().replace("/task/", sys.argv[3])
said = tools.answer(json.dumps({"id": 1, "tool": "run_python", "code": code, "seconds": 10}).encode())
sys.__stdout__.write(said.decode() + "\n")"#,
    ),
];

fn repository() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..")
}

/// What `task`'s solution in a language of [`SERVERS`] answers, and the files
/// it leaves in `dir`.
fn solve(task: &Task, server: usize, dir: &Path) -> String {
    let (end, program, option, serve) = SERVERS[server];
    let _ = fs::remove_dir_all(dir);
    fs::create_dir_all(dir.join("tree")).unwrap();
    for (name, text) in &task.files {
        let path = dir.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }
    let cells = repository().join("cells");
    let file = repository().join(format!(
        "xtask/questions/solutions/{:02}.{end}",
        task.number
    ));
    let out = Command::new(program)
        .args([option, serve])
        .args([cells.as_path(), file.as_path()])
        .arg(format!("{}/", dir.display()))
        .output()
        .unwrap_or_else(|e| panic!("{program}: {e}"));
    let error = String::from_utf8_lossy(&out.stderr);
    let reply: Value = serde_json::from_slice(&out.stdout)
        .unwrap_or_else(|e| panic!("task {} in {program}: {e}: {error}", task.number));
    let said = reply["output"]
        .as_str()
        .unwrap_or_else(|| panic!("task {}: {reply}", task.number));
    said.trim().trim_matches('\'').to_string()
}

/// Runs both solutions of every task (`RHIZO_QUESTIONS=1`; needs `bun` and
/// `python3`), as `RHIZO_QUESTIONS=write` also writes the answers.
#[test]
fn both_solutions_of_every_task_agree() {
    let Ok(how) = std::env::var("RHIZO_QUESTIONS") else {
        return;
    };
    let dir = std::env::temp_dir().join(format!("rhizo-questions-{}", std::process::id()));
    let mut answers = BTreeMap::new();
    let mut wrong = Vec::new();
    for task in all() {
        // The answers file may be older than the task: one judges the other.
        let mut right = task.right.clone();
        for server in [0, 1] {
            let said = solve(&task, server, &dir);
            if let Right::Number(r) | Right::Text(r) | Right::List(r) = &mut right
                && server == 0
            {
                r.clone_from(&said);
                answers.insert(format!("{:02}", task.number), said.clone());
            }
            if !right.is(&said, |name| fs::read_to_string(dir.join(name)).ok()) {
                wrong.push(format!(
                    "task {}, solution {server}: {said:?}, not {right:?}",
                    task.number
                ));
            }
        }
    }
    let _ = fs::remove_dir_all(&dir);
    assert!(wrong.is_empty(), "{wrong:#?}");
    let file = repository().join("xtask/questions/answers.json");
    let text = serde_json::to_string_pretty(&answers).unwrap() + "\n";
    if how == "write" {
        fs::write(file, text).unwrap();
    } else {
        assert_eq!(
            fs::read_to_string(file).unwrap(),
            text,
            "RHIZO_QUESTIONS=write writes them"
        );
    }
}

#[test]
fn the_tasks_are_the_same_each_time_and_name_no_way() {
    let (tasks, again) = (all(), all());
    assert_eq!(tasks.len(), 30);
    for (task, again) in tasks.iter().zip(&again) {
        assert_eq!(task.files, again.files);
        let words = task.question.to_lowercase();
        for way in ["javascript", "python", "bun", "tool", "snippet", "script"] {
            assert!(!words.contains(way), "task {} says {way}", task.number);
        }
        let size: usize = task.files.iter().map(|(_, text)| text.len()).sum();
        assert!(size < 256 << 10, "task {} has {size} bytes", task.number);
        if let Right::Number(right) | Right::Text(right) | Right::List(right) = &task.right {
            assert!(!right.is_empty(), "task {} has no answer", task.number);
        }
    }
}

#[test]
fn an_answer_is_found_and_compared_by_what_it_says() {
    assert_eq!(answer("So\nANSWER: 12\n"), Some("12"));
    assert_eq!(
        answer("ANSWER: 11\nno:\n**ANSWER:** `12`  \n\nBye."),
        Some("12")
    );
    assert_eq!(answer("> **ANSWER: a, b**"), Some("a, b"));
    for none in ["", "12", "The ANSWER: 12", "ANSWER:", "**ANSWER:**"] {
        assert_eq!(answer(none), None, "{none}");
    }
    let is = |right: Right, answer: &str| right.is(answer, |_| None);
    let number = |n: &str| Right::Number(n.into());
    for same in ["1234.5", "1,234.50", "1 234.5", "01234.5"] {
        assert!(is(number("1234.50"), same), "{same}");
    }
    for other in [
        "1234.51",
        "-1234.5",
        "12345",
        "1234.5 kg",
        "",
        "1.234.5",
        ".",
    ] {
        assert!(!is(number("1234.50"), other), "{other}");
    }
    assert!(is(number("0"), "0.00") && is(number("42"), "42.0"));
    assert!(is(Right::Text("Bo  ob".into()), "Bo ob") && !is(Right::Text("Bo ob".into()), "bo ob"));
    let list = Right::List("a.txt, b.txt".into());
    assert!(
        is(list.clone(), "a.txt`,`b.txt")
            && !is(list.clone(), "b.txt, a.txt")
            && !is(list, "a.txt")
    );
}

#[test]
fn files_are_compared_by_bytes_and_json_by_value() {
    let files = Right::Files(vec![("a".into(), "1\n".into()), ("b".into(), "2\n".into())]);
    let read =
        |b: &'static str| move |name: &str| Some(if name == "a" { "1\n" } else { b }.to_string());
    assert!(
        files.is("done", read("2\n"))
            && !files.is("done", read("2"))
            && !files.is("done", |_| None)
    );
    let json = Right::Json("s".into(), json!({"total": 3, "months": []}));
    for (text, right) in [
        (r#"{ "months": [], "total": 3 }"#, true),
        (r#"{"total": 4, "months": []}"#, false),
        ("{", false),
    ] {
        assert_eq!(json.is("done", |_| Some(text.into())), right, "{text}");
    }
}

/// `rhizo chat` takes one that starts so as a command of its own.
#[test]
fn no_question_starts_with_a_slash() {
    let named = |t: &Task| t.question.starts_with('/').then_some(t.number);
    assert_eq!(all().iter().filter_map(named).collect::<Vec<_>>(), [0; 0]);
}
