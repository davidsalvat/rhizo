//! `rhizo web` driven as its page does it, over HTTP (change
//! `add-web-chat`).

use super::chat::CHAT_STEP;
use super::expected;
use super::sheets::Run;
use crate::{Result, hostnet};
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

/// One that is free now.
fn free_port() -> Result<u16> {
    let at = std::net::TcpListener::bind(("127.0.0.1", 0)).and_then(|l| l.local_addr());
    at.map(|at| at.port())
        .map_err(|e| format!("no free port: {e}"))
}

/// A program that ends with this.
struct Ended(Child);

impl Drop for Ended {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// A `rhizo web`, and a browser that entered by its link.
struct Page {
    _child: Ended,
    port: u16,
    /// The headers that prove its session.
    keys: String,
    events: Option<BufReader<TcpStream>>,
    /// Whether an event told of a task whose agent has no tools.
    bare: bool,
    /// The tasks that are cells made from a sheet, as events told.
    made: Vec<Value>,
    /// Why answers cannot be stopped, as events told: a line each.
    no_stop: String,
}

impl Page {
    fn open(rhizo: &Path, state: &Path, words: &[&str]) -> Result<Self> {
        let port = free_port()?;
        let mut child = Command::new(rhizo)
            .arg("--state")
            .arg(state)
            .arg("web")
            .args(words)
            .args(["--port", &port.to_string()])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .map_err(|e| format!("cannot run `rhizo web`: {e}"))?;
        let mut out = BufReader::new(child.stdout.take().expect("stdout is piped"));
        let mut page = Page {
            _child: Ended(child),
            port,
            keys: String::new(),
            events: None,
            bare: false,
            made: Vec::new(),
            no_stop: String::new(),
        };
        let link = format!("http://127.0.0.1:{port}/#");
        // It may tell of Bun first.
        let mut line = String::new();
        while !line.contains(&link) && out.read_line(&mut line).is_ok_and(|n| n > 0) {}
        // What it says later is not looked at, but it can go on saying it.
        std::thread::spawn(move || std::io::copy(&mut out, &mut std::io::sink()));
        let secret = line
            .split_once(&link)
            .and_then(|(_, rest)| rest.split(' ').next())
            .ok_or_else(|| format!("`rhizo web` printed no link: {line}"))?;
        let secret = json!({ "secret": secret });
        let (status, reply) = page.ask("POST", "/enter", &secret)?;
        let cookie = reply
            .split_once("Set-Cookie: ")
            .and_then(|(_, rest)| rest.split(';').next())
            .ok_or_else(|| format!("the link lets nobody in: {status}"))?;
        let token = body(&reply)?["token"]
            .as_str()
            .unwrap_or_default()
            .to_string();
        page.keys = format!("Cookie: {cookie}\r\nX-Rhizo-Token: {token}\r\n");
        let (again, _) = page.ask("POST", "/enter", &secret)?;
        if again != 403 {
            return Err(format!("the link works twice: {again}"));
        }
        page.events = Some(BufReader::new(page.send("GET", "/events", "")?));
        Ok(page)
    }

    /// Sends a request; its reply is still to read.
    fn send(&self, method: &str, path: &str, body: &str) -> Result<TcpStream> {
        let at = format!("127.0.0.1:{}", self.port);
        let request = format!(
            "{method} {path} HTTP/1.1\r\nHost: {at}\r\nOrigin: http://{at}\r\n{}\
             Content-Length: {}\r\n\r\n{body}",
            self.keys,
            body.len()
        );
        let mut stream = TcpStream::connect(&at).map_err(|e| format!("no server: {e}"))?;
        let _ = stream.set_read_timeout(Some(CHAT_STEP));
        stream
            .write_all(request.as_bytes())
            .map_err(|e| format!("cannot ask {path}: {e}"))?;
        Ok(stream)
    }

    /// The status and all of the reply to a request.
    fn ask(&self, method: &str, path: &str, body: &Value) -> Result<(u16, String)> {
        let mut reply = String::new();
        self.send(method, path, &body.to_string())?
            .read_to_string(&mut reply)
            .map_err(|e| format!("no reply to {path}: {e}"))?;
        let status = reply.split(' ').nth(1).and_then(|s| s.parse().ok());
        Ok((status.unwrap_or_default(), reply))
    }

    /// The files of `task`, once those it began with are read.
    fn files(&self, task: &Value) -> Result<Value> {
        let asked = Instant::now();
        loop {
            let (status, list) = self.ask("GET", &format!("/files?id={task}"), &Value::Null)?;
            let list = body(&list)?;
            let why = list["why"].as_str().unwrap_or_default();
            if status != 200 {
                return Err(format!("no files of task {task}: {status} {why}"));
            }
            if !why.contains("being read") {
                return Ok(list);
            }
            if asked.elapsed() > CHAT_STEP {
                return Err(format!("the files task {task} began with are not read"));
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }

    /// Asks `command` where the page asks it: those that administer apart.
    fn command(&self, command: &Value) -> Result<(u16, String)> {
        let talks = [
            "new",
            "say",
            "start",
            "stop",
            "wake",
            "ideas",
            "explain",
            "pin",
            "use",
            "bring-back",
            "delete",
        ];
        let path = match talks.iter().any(|name| command["do"] == *name) {
            true => "/do",
            false => "/administer",
        };
        self.ask("POST", path, command)
    }

    /// Does `command`: what it answers.
    fn does(&self, command: &Value) -> Result<Value> {
        match self.command(command)? {
            (200, reply) => body(&reply),
            (_, reply) => Err(format!("{command} was refused: {reply}")),
        }
    }

    /// The next thing that happens.
    fn event(&mut self) -> Result<Value> {
        let events = self.events.as_mut().expect("opened with them");
        let asked = Instant::now();
        // A quiet stream has empty lines, so the socket's own limit is no end.
        while asked.elapsed() < CHAT_STEP {
            let mut line = String::new();
            match events.read_line(&mut line) {
                Ok(n) if n > 0 => {}
                other => return Err(format!("no more events: {other:?}")),
            }
            // Not the reply's head, nor the empty lines of a quiet stream.
            if let Ok(event) = serde_json::from_str(&line) {
                return Ok(event);
            }
        }
        Err(format!("nothing happened in {CHAT_STEP:?}"))
    }

    /// Stops the answer that goes on once it can be and has `said` so much:
    /// the message that comes back.
    fn stops(&mut self, said: &str) -> Result<String> {
        let (mut told, mut task) = (String::new(), Value::Null);
        while task.is_null() || !told.contains(said) {
            let event = self.event().map_err(|e| format!("{e} after {told}"))?;
            if event["said"]["kind"] == "turn" {
                return Err(format!("the answer ended first: {told}"));
            }
            for part in [&event["said"], &event["more"]] {
                told += part["text"].as_str().unwrap_or_default();
            }
            if event["task"]["stop"] == true {
                task = event["task"]["id"].clone();
            }
            if let Some(why) = event["task"]["no_stop"].as_str() {
                return Err(format!("it cannot be stopped: {why}"));
            }
        }
        let back = self.does(&json!({ "do": "stop", "task": task }))?;
        Ok(back["text"].as_str().unwrap_or_default().into())
    }

    /// Deletes `task`: its cell and the copy of it have ended after that, so
    /// the next test has their room.
    fn deletes(&mut self, task: &Value) -> Result {
        self.does(&json!({ "do": "delete", "task": task }))?;
        // The end of its cell may be told before, and is of no other task.
        while self.event()?["gone"] != *task {}
        Ok(())
    }

    /// What is said in the agent's task until `turns` answers ended, as the
    /// events tell it: not what the cells print that it had made.
    fn said(&mut self, turns: usize) -> Result<Vec<Value>> {
        let mut said: Vec<Value> = Vec::new();
        while said.iter().filter(|s| s["kind"] == "turn").count() < turns {
            let event = self.event().map_err(|e| format!("{e} after {said:?}"))?;
            if event["task"]["made"] == true && !self.made.contains(&event["task"]["id"]) {
                self.made.push(event["task"]["id"].clone());
            }
            if self.made.contains(&event["said"]["task"]) {
                continue;
            }
            grow(&mut said, &event["more"])?;
            self.bare |= event["task"]["bare"] == true;
            if let Some(why) = event["task"]["no_stop"].as_str() {
                self.no_stop += &format!("{why}\n");
            }
            if event["said"]["kind"] == "end" {
                return Err(format!("the agent ended: {event}"));
            }
            // What waits is said again when it is given.
            if !event["said"].is_null() && event["said"]["kind"] != "waiting" {
                said.push(event["said"].clone());
            }
        }
        Ok(said)
    }
}

/// The cells that run, of those `ps` lists.
fn listed(ps: &str) -> Vec<String> {
    let running = ps.lines().filter(|l| l.contains(" running "));
    let ids = running.filter_map(|l| l.split(' ').next());
    ids.map(String::from).collect()
}

/// The cells that run, once they are `n`: a copy made for Stop is ended just
/// after its turn.
fn cells(ps: &dyn Fn() -> Result<String>, n: usize) -> Result<Vec<String>> {
    let started = Instant::now();
    loop {
        let all = ps()?;
        let ids = listed(&all);
        if ids.len() == n {
            return Ok(ids);
        }
        if started.elapsed() > CHAT_STEP {
            return Err(format!("not {n} cells that run: {ids:?}"));
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Takes `more` of a line that is in `said`.
fn grow(said: &mut [Value], more: &Value) -> Result {
    let Some(line) = said.iter_mut().rfind(|l| l["n"] == more["n"]) else {
        return Ok(());
    };
    let text = line["text"].as_str().unwrap_or_default();
    if more["at"] != text.encode_utf16().count() {
        return Err(format!("{more} does not go on {line}"));
    }
    line["text"] = (text.to_string() + more["text"].as_str().unwrap_or_default()).into();
    Ok(())
}

/// The JSON after a reply's head.
fn body(reply: &str) -> Result<Value> {
    let body = reply.split_once("\r\n\r\n").map_or("", |(_, body)| body);
    serde_json::from_str(body).map_err(|e| format!("no JSON: {e}: {reply}"))
}

/// The conversation as `rhizo chat` would print it, turn ends as `=`.
fn printed(said: &[Value]) -> String {
    let mut out = String::new();
    let mut in_args = false;
    for s in said {
        let (kind, text) = (&s["kind"], s["text"].as_str().unwrap_or_default());
        if in_args && kind != "args" {
            out += "  [tool] ->\n";
        }
        in_args = kind == "tool" || kind == "args";
        out += &match kind.as_str().unwrap_or_default() {
            "you" => format!("> {text}\n"),
            "tool" => format!("  [tool] {text}\n"),
            "args" | "result" => format!("      {text}\n"),
            "turn" => "=\n".into(),
            _ => format!("{text}\n"),
        };
    }
    out
}

/// What makes the fake model name a tool like a turn's end.
const STRANGE: &str = "Call a strange tool, please";

/// The turn of `said` ends with what it `holds`, and by the agent's own line.
fn unended(said: &[Value], holds: &str) -> Result {
    let got = printed(said);
    let model_ns = said.last().and_then(|s| s["model_ns"].as_u64());
    match got.ends_with(holds) && model_ns.is_some_and(|ns| ns > 1) {
        true => Ok(()),
        false => Err(format!("the model's words ended a turn: {got}")),
    }
}

/// `rhizo web --tools none` starts the agent without tools, and so does one
/// with no `--tools` when the kernel has no CPython. The page is told.
pub(super) fn a_page_without_tools(rhizo: &Path, state: &Path, llm: &str) -> Result {
    let words = ["--llm", llm, "--model", "fake", "--tools", "none"];
    let python = crate::cpython::root().join("usr/bin/python3").exists();
    for words in [&words[..], &words[..4]]
        .iter()
        .take(2 - usize::from(python))
    {
        let mut page = Page::open(rhizo, state, words)?;
        let task = page.does(&json!({ "do": "new", "text": "One" }))?["task"].clone();
        let got = printed(&page.said(1)?);
        if !got.contains("No tools: message 1.") || !page.bare {
            return Err(format!("not said to have no tools: {got}"));
        }
        let wrong = json!({ "do": "say", "task": task, "text": hostnet::WRONG, "level": "quick" });
        page.does(&wrong)?;
        let said = page.said(1)?;
        let corrects = |s: &&Value| s["kind"] == "correction" && s["text"] == "4 -> 5";
        if said.iter().filter(corrects).count() != 1 || !printed(&said).contains("It is 5.") {
            return Err(format!("no correction at the quick level: {said:?}"));
        }
        explains(&mut page, &task, &said)?;
        page.deletes(&task)?;
    }
    Ok(())
}

/// What the last answer of `task`, which `said` so, offers.
fn offer(task: &Value, said: &[Value]) -> Result<Value> {
    let offer = said.iter().find(|s| s["kind"] == "explain");
    let offer = offer.ok_or_else(|| format!("nothing to explain in {said:?}"))?;
    Ok(json!({ "do": "explain", "task": task, "n": offer["n"] }))
}

/// Spec `fitted-answers`, "What to explain": a copy explains beside `task`,
/// which answers meanwhile, and ends with its answer. The task's agent counts
/// its own messages alone.
fn explains(page: &mut Page, task: &Value, said: &[Value]) -> Result {
    let copy = page.does(&offer(task, said)?)?["task"].clone();
    page.does(&json!({ "do": "say", "task": task, "text": "Three" }))?;
    let (mut ended, mut all) = (false, Vec::new());
    while !ended || all.iter().filter(|s: &&Value| s["kind"] == "turn").count() < 2 {
        let event = page.event().map_err(|e| format!("{e} after {all:?}"))?;
        ended |= event["task"]["id"] == copy && event["task"]["state"] == "ended";
        grow(&mut all, &event["more"])?;
        if !event["said"].is_null() {
            all.push(event["said"].clone());
        }
    }
    for of in [task, &copy] {
        let its: Vec<Value> = all.iter().filter(|s| s["task"] == *of).cloned().collect();
        if !printed(&its).contains("No tools: message 3.") {
            return Err(format!("not beside each other: {all:?}"));
        }
    }
    Ok(())
}

/// Spec `cell-creator`, "What is approved is what is made": a cell made from
/// the page's form shows what it prints, and one whose sheet is not the one
/// of the card is not made.
pub(super) fn a_page_makes_a_cell(rhizo: &Path, state: &Path, llm: &str) -> Result {
    let words = ["--llm", llm, "--model", "fake", "--tools", "none"];
    let mut page = Page::open(rhizo, state, &words)?;
    let mut asked = json!({ "sheet": { "program": "hello", "memory": "16M" } });
    asked["do"] = "sheet".into();
    let card = page.does(&asked)?;
    let has = |name: &str, text: &str| {
        let mut rows = card["rows"].as_array().into_iter().flatten();
        rows.any(|r| r[0] == name && r[1] == text)
    };
    if !has("memory", "16 MiB") || !has("network", "none") || !has("sockets", "16") {
        return Err(format!("the card is not of the sheet: {card}"));
    }
    asked["do"] = "make".into();
    asked["code"] = card["code"].clone();
    asked["sheet"]["memory"] = "17M".into();
    let (status, reply) = page.command(&asked)?;
    if status != 409 {
        return Err(format!("made another sheet than the card's: {reply}"));
    }
    asked["sheet"]["memory"] = "16M".into();
    let task = page.does(&asked)?["task"].clone();
    loop {
        let event = page.event()?;
        if event["task"]["id"] == task && event["task"]["state"] == "ended" {
            break;
        }
    }
    let (_, said) = page.ask("GET", &format!("/task?id={task}"), &Value::Null)?;
    match said.contains("hello from a cell") && said.contains("exited 0") {
        true => Ok(()),
        false => Err(format!("not what the cell printed: {said}")),
    }
}

/// Spec `cell-creator`, "Agents propose and do not make": the designer's sheet
/// fills in the form, one that is wrong is corrected or, after three tries,
/// left to the form, and its cell reaches its model alone and makes nothing.
pub(super) fn a_page_has_a_cell_designed(
    rhizo: &Path,
    state: &Path,
    llm: &str,
    ok: &dyn Fn(&[&str]) -> Result<String>,
) -> Result {
    let words = ["--llm", llm, "--model", "fake", "--tools", "none"];
    let mut page = Page::open(rhizo, state, &words)?;
    let task = page.does(&json!({ "do": "design", "text": "A cell that greets" }))?["task"].clone();
    for (text, memory) in [
        ("", "16M"),
        (hostnet::CORRECTED, "16M"),
        (hostnet::NEVER_RIGHT, "lots"),
    ] {
        if !text.is_empty() {
            page.does(&json!({ "do": "say", "task": task, "text": text }))?;
        }
        let said = page.said(1)?;
        let sheets: Vec<_> = said.iter().filter(|s| s["kind"] == "sheet").collect();
        let [line] = sheets[..] else {
            return Err(format!("`{text}` gave no one sheet: {said:?}"));
        };
        let right = line["why"].is_null();
        if line["sheet"]["memory"] != memory
            || line["sheet"]["program"] != "hello"
            || right != (memory == "16M")
            || !said.iter().any(|s| s["text"] == "It prints a line.")
        {
            return Err(format!("`{text}` gave another sheet: {said:?}"));
        }
        let card = json!({ "do": "sheet", "sheet": line["sheet"] });
        let (status, reply) = page.command(&card)?;
        if (status == 200) != right {
            return Err(format!("the form has something else of it: {reply}"));
        }
    }
    let made = ok(&["audit", "tail"])?;
    // Not the copies its answers can be stopped with.
    let made = made.lines().filter(|l| !l.contains(" copies of cell "));
    let mut made = made.filter(|l| l.contains(" created "));
    let its = made.next_back().unwrap_or_default();
    if !its.contains("run chat, a root") || its.matches("Rule").count() != 2 {
        return Err(format!("the last cell made is not the designer's: {its}"));
    }
    page.deletes(&task)
}

/// Spec `cell-creator`, "Checks are compared, not judged": the sheet for which
/// `text` has the designer of `task` ask for a program, once others wrote it or
/// did not, and all that was said until then. `task` is new if it is none.
fn programmed(page: &mut Page, text: &str, task: Option<&Value>) -> Result<(Value, Vec<Value>)> {
    let asked = match task {
        Some(task) => json!({ "do": "say", "task": task, "text": text }),
        None => json!({ "do": "design", "text": text }),
    };
    let reply = page.does(&asked)?;
    let task = task.unwrap_or(&reply["task"]).clone();
    // Its turn ends while others write.
    page.said(1)?;
    let end = Instant::now() + Duration::from_secs(60);
    loop {
        let (_, said) = page.ask("GET", &format!("/task?id={task}"), &Value::Null)?;
        let said = body(&said)?["said"].as_array().cloned().unwrap_or_default();
        let since = said.iter().rposition(|s| s["kind"] == "you").unwrap_or(0);
        if let Some(line) = said[since..].iter().find(|s| s["kind"] == "sheet") {
            return Ok((line.clone(), said[since..].to_vec()));
        }
        if Instant::now() > end {
            return Err(format!("no sheet came: {said:?}"));
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// From a message to a cell whose program others wrote and `rhizo` tested, and
/// one whose program never passes: its sheet says why, and none was kept.
pub(super) fn a_page_has_a_program_written(rhizo: &Path, state: &Path, llm: &str) -> Result {
    let words = ["--llm", llm, "--model", "fake", "--tools", "none"];
    let mut page = Page::open(rhizo, state, &words)?;
    let text = format!("Greet {}", hostnet::PROGRAMMED);
    let (line, said) = programmed(&mut page, &text, None)?;
    let of = |kind: &str| said.iter().find(|s| s["kind"] == kind).map(|s| &s["text"]);
    let holds = |kind: &str, what: &str| {
        let text = of(kind).and_then(Value::as_str);
        text.is_some_and(|t| t.contains(what))
    };
    let from = line["sheet"]["files"][0]["from"]
        .as_str()
        .unwrap_or_default();
    if !holds("checks", "hello from a cell")
        || !holds("program", "it fails")
        || !line["why"].is_null()
        || !Path::new(from).starts_with(state.join("programs"))
    {
        return Err(format!("not a tested program: {line}, {said:?}"));
    }
    let mut asked = json!({ "do": "sheet", "sheet": line["sheet"] });
    let card = page.does(&asked)?;
    if !card
        .to_string()
        .contains("written by agents, and its checks passed")
    {
        return Err(format!("the card does not say whose program it is: {card}"));
    }
    // Kept, and used again as it was: the same card.
    (asked["do"], asked["code"]) = ("keep".into(), card["code"].clone());
    page.does(&asked)?;
    let kept = page.does(&json!({ "do": "choices" }))?["kept"].clone();
    asked = json!({ "do": "sheet", "sheet": kept[0] });
    let again = page.does(&asked)?;
    let program = |card: &Value| {
        card.to_string()
            .contains("written by agents, and its checks passed")
    };
    if kept[0]["name"] != line["sheet"]["name"] || !program(&again) {
        return Err(format!("not kept as it was: {kept}, {again}"));
    }
    (asked["do"], asked["code"]) = ("make".into(), again["code"].clone());
    let made = page.does(&asked)?["task"].clone();

    let text = format!("Greet {} {}", hostnet::PROGRAMMED, hostnet::HOPELESS);
    let (never, said) = programmed(&mut page, &text, Some(&line["task"]))?;
    let why = never["why"].as_str().unwrap_or_default();
    if !why.contains("none was kept")
        || never["sheet"]["files"] != json!([])
        || said.iter().any(|s| s["kind"] == "program")
    {
        return Err(format!("not said that none passes: {never}, {said:?}"));
    }
    page.does(&json!({ "do": "forget", "name": kept[0]["name"] }))?;
    let kept = page.does(&json!({ "do": "choices" }))?["kept"].clone();
    if kept != json!([]) {
        return Err(format!("still kept: {kept}"));
    }
    for task in [&line["task"], &made] {
        page.does(&json!({ "do": "delete", "task": task }))?;
    }
    Ok(())
}

/// Spec `cell-creator`, "Rules once, then exceptions": within the rules of its
/// group a designer's cell is made without asking; outside them its owner is
/// asked, a no is remembered, and "always" shows the rule it changes. The
/// totals hold without the page.
pub(super) fn a_page_has_a_group(rhizo: &Path, state: &Path, llm: &str, run: Run) -> Result {
    let words = ["--llm", llm, "--model", "fake", "--tools", "none"];
    let mut page = Page::open(rhizo, state, &words)?;
    let mut rules = json!({ "do": "rules", "rules": {
        "name": "paged", "memory": "40M", "each-memory": "16M", "programs": ["hello", "idle"],
    } });
    let card = page.does(&rules)?;
    (rules["do"], rules["code"]) = ("start-group".into(), "0".into());
    let (status, _) = page.command(&rules)?;
    if status != 409 {
        return Err(format!("rules nobody saw were taken: {status}"));
    }
    rules["code"] = card["code"].clone();
    page.does(&rules)?;

    let design = json!({ "do": "design", "text": "A cell that greets", "group": "paged" });
    let task = page.does(&design)?["task"].clone();
    let sheet = |said: &[Value]| -> Result<Value> {
        // The last: one before it is told again once it is answered.
        let line = said.iter().rfind(|s| s["kind"] == "sheet");
        line.cloned().ok_or_else(|| format!("no sheet: {said:?}"))
    };
    let ask = |page: &mut Page, size: &str| {
        let text = format!("{}{size}", hostnet::SIZED);
        page.does(&json!({ "do": "say", "task": task, "text": text }))?;
        sheet(&page.said(1)?)
    };
    let made = |line: &Value| line["made"].is_u64() && line["outside"].is_null();
    let line = sheet(&page.said(1)?)?;
    if !made(&line) {
        return Err(format!("asked for one within the rules: {line}"));
    }
    // With a program that is written and tested first, within the group.
    let text = format!("Greet {}", hostnet::PROGRAMMED);
    let (line, _) = programmed(&mut page, &text, Some(&task))?;
    if !made(&line) || line["sheet"]["files"] == json!([]) {
        return Err(format!("not made with its program: {line}"));
    }
    let line = ask(&mut page, "24M")?;
    let outside = &line["outside"];
    if outside.as_array().map(Vec::len) != Some(1)
        || outside[0]["what"] != "memory"
        || outside[0]["asks"] != "24 MiB"
        || !line["made"].is_null()
    {
        return Err(format!("not asked for its memory alone: {line}"));
    }
    let answer = |line: &Value, answer: &str| json!({ "do": "answer", "task": task, "n": line["n"], "answer": answer });
    page.does(&answer(&line, "no"))?;
    if page.does(&answer(&line, "once")).is_ok() {
        return Err("a card was answered twice".into());
    }
    let line = ask(&mut page, "24M")?;
    let why = line["why"].as_str().unwrap_or_default();
    if !why.contains("said no to this") {
        return Err(format!("a no was not remembered: {line}"));
    }
    let line = ask(&mut page, "20M")?;
    let mut always = answer(&line, "always");
    let change = page.does(&always)?;
    let rows = change["rows"].as_array().map_or(&[][..], |r| r);
    let [row] = rows else {
        return Err(format!("more than one rule changes: {change}"));
    };
    let has = |at: usize, text: &str| row[at].as_str().is_some_and(|t| t.contains(text));
    if row[0] != "each" || !has(1, "16 MiB") || !has(2, "20 MiB") {
        return Err(format!("not the rule that changes: {change}"));
    }
    always["code"] = change["code"].clone();
    if !page.does(&always)?["task"].is_u64() {
        return Err("approved, and not made".into());
    }
    let line = ask(&mut page, "20M")?;
    if !made(&line) {
        return Err(format!("asked again after an always: {line}"));
    }
    summary_is(&mut page, "paged", "5", "0 once, 1 always, 1 no")?;
    let did = page.does(&json!({ "do": "summary", "group": "paged" }))?;
    if !did
        .to_string()
        .contains(r#"["checks","1 passed, 0 failed"]"#)
    {
        return Err(format!("not the checks of the group: {did}"));
    }
    page.does(&json!({ "do": "delete", "task": task }))?;

    drop(page);
    let member = state.join("paged.toml");
    let sheet = "rhizo-cell = 1\nname = \"m\"\nprogram = \"idle\"\nmemory = \"16M\"\n";
    std::fs::write(&member, sheet).map_err(|e| format!("{}: {e}", member.display()))?;
    let of = member.display().to_string();
    let create = ["create", "--group", "paged", &of];
    for fits in [true, true, false] {
        let (made, out) = run(&create)?;
        if made != fits || !made && !out.contains("memory") {
            return Err(format!("not up to the total and no further: {out}"));
        }
    }
    std::fs::remove_file(&member).map_err(|e| format!("{of}: {e}"))?;
    match run(&["group", "stop", "paged"])? {
        (true, _) => Ok(()),
        (false, out) => Err(format!("the group does not stop: {out}")),
    }
}

/// An agent made from a sheet with a model and a skill, within a group whose
/// rules have that model: it answers with it, reaches the model gate and
/// nothing else, and gets another model as any task does.
pub(super) fn a_page_makes_an_agent(rhizo: &Path, state: &Path, llm: &str, run: Run) -> Result {
    let words = ["--llm", llm, "--model", "fake", "--tools", "none"];
    let mut page = Page::open(rhizo, state, &words)?;
    let choices = page.does(&json!({ "do": "choices" }))?;
    let model = choices["models"][0].clone();
    if model["name"] != "fake" || choices["models"][1]["name"] != "other" {
        return Err(format!("not the models there are: {choices}"));
    }
    let listed = format!("fake {}", model["server"].as_str().unwrap_or_default());
    let mut rules = json!({ "do": "rules", "rules": {
        "name": "talkers", "memory": "64M", "skills": ["csv"], "models": [listed],
    } });
    rules["code"] = page.does(&rules)?["code"].clone();
    rules["do"] = "start-group".into();
    page.does(&rules)?;

    let mut sheet = json!({ "do": "sheet", "group": "talkers", "sheet": {
        "name": "talker", "model": model, "skills": ["csv"],
    } });
    let card = page.does(&sheet)?;
    let mut rows = card["rows"].as_array().into_iter().flatten();
    if !rows.any(|r| r[0] == "network" && r[1] == "its model, and nothing else") {
        return Err(format!("not the card of an agent: {card}"));
    }
    (sheet["do"], sheet["code"]) = ("make".into(), card["code"].clone());
    let task = page.does(&sheet)?["task"].clone();
    let which = json!({ "do": "say", "task": task, "text": hostnet::WHICH });
    let answers = |page: &mut Page, expected: &str| -> Result {
        page.does(&which)?;
        match printed(&page.said(1)?) {
            got if got.contains(expected) => Ok(()),
            got => Err(format!("`{expected}` is not in: {got}")),
        }
    };
    answers(&mut page, "fake: message 1.")?;
    let (_, tree) = run(&["ps", "--tree"])?;
    let row = tree.lines().find(|l| l.contains("talker "));
    if !row.is_some_and(|r| r.matches("tcp:").count() == 1 && !r.contains("full")) {
        return Err(format!("it reaches more than its model: {tree}"));
    }
    let change = json!({ "do": "model", "task": task, "model": "other" });
    let (status, why) = page.command(&change)?;
    if status != 200 {
        return Err(format!("not changed: {status} {why}"));
    }
    answers(&mut page, "other: message 2.")?;
    drop(page);
    match run(&["group", "stop", "talkers"])? {
        (true, _) => Ok(()),
        (false, out) => Err(format!("the group does not stop: {out}")),
    }
}

/// Once its `cells` ended, as each prints a line, the summary of `group` says
/// that they were made and how its cards were answered.
fn summary_is(page: &mut Page, group: &str, cells: &str, answers: &str) -> Result {
    let started = Instant::now();
    loop {
        let summary = page.does(&json!({ "do": "summary", "group": group }))?;
        let is = |name: &str, text: &str| {
            let mut rows = summary["rows"].as_array().into_iter().flatten();
            rows.any(|r| r[0] == name && r[1] == text)
        };
        if !is("cells made", cells) || !is("you answered", answers) {
            return Err(format!("not what the group did: {summary}"));
        }
        if is("cells ended", cells) {
            return Ok(());
        }
        if started.elapsed() > CHAT_STEP {
            return Err(format!("its cells do not end: {summary}"));
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// Spec `cell-creator`, "Cells nobody uses end": one that does nothing is
/// suspended, says so on the page and goes on when asked; one that computes
/// is not, and ends at its deadline.
pub(super) fn a_page_suspends_what_nobody_uses(rhizo: &Path, state: &Path, llm: &str) -> Result {
    let words = ["--llm", llm, "--model", "fake", "--tools", "none"];
    let mut page = Page::open(rhizo, state, &words)?;
    let make = |page: &mut Page, program: &str, ends: &str| {
        let mut asked = json!({ "do": "sheet", "sheet":
            { "program": program, "memory": "16M", "unused": "2s", "ends": ends } });
        asked["code"] = page.does(&asked)?["code"].clone();
        asked["do"] = "make".into();
        page.does(&asked).map(|made| made["task"].clone())
    };
    let until = |page: &mut Page, task: &Value, states: &[&str]| loop {
        let event = page.event()?;
        let state = event["task"]["state"].as_str().unwrap_or_default();
        if event["task"]["id"] == *task && states.contains(&state) {
            return Ok::<_, String>(state.to_string());
        }
    };
    let idle = make(&mut page, "idle", "1h")?;
    until(&mut page, &idle, &["suspended"])?;
    page.does(&json!({ "do": "wake", "task": idle }))?;
    until(&mut page, &idle, &["idle"])?;
    until(&mut page, &idle, &["suspended"])?;
    page.does(&json!({ "do": "delete", "task": idle }))?;
    let busy = make(&mut page, "spin", "8s")?;
    match &*until(&mut page, &busy, &["suspended", "ended"])? {
        "ended" => Ok(()),
        _ => Err("a cell that computes was taken for unused".into()),
    }
}

/// Spec `streamed-answers`, "A slow model": the page is told of the first words
/// and of the thinking while the model's server still holds the last word.
pub(super) fn words_come_as_they_are_sent(rhizo: &Path, state: &Path, llm: &str) -> Result {
    let words = ["--llm", llm, "--model", "fake", "--tools", "none"];
    let mut page = Page::open(rhizo, state, &words)?;
    let new = page.does(&json!({ "do": "new", "text": hostnet::SLOWLY }))?;
    let mut told = String::new();
    while !told.contains("One two") {
        let event = page.event().map_err(|e| format!("{e} after {told}"))?;
        if event["said"]["kind"] == "turn" {
            return Err(format!("the answer ended first: {told}"));
        }
        for part in [&event["said"], &event["more"]] {
            told += part["text"].as_str().unwrap_or_default();
        }
    }
    hostnet::go_on();
    page.said(1)?;
    let (_, reply) = page.ask("GET", &format!("/task?id={}", new["task"]), &Value::Null)?;
    let said = body(&reply)?["said"].take();
    let lines = said.as_array().into_iter().flatten();
    let lines: Vec<_> = lines
        .map(|s| [&s["kind"], &s["text"]].map(|v| v.as_str().unwrap_or_default()))
        .collect();
    let wanted = [
        ["you", hostnet::SLOWLY],
        ["thought", "I think"],
        ["thought", "of it."],
        ["text", hostnet::SLOW_ANSWER],
        ["turn", ""],
    ];
    match lines == wanted && !told.contains("three") {
        true => page.deletes(&new["task"]),
        false => Err(format!("told {told}, then {lines:?}")),
    }
}

/// Spec `web-models`, "Two tasks at once", "While it answers" and "Changed
/// within a conversation": a task answers with its model while another waits
/// for its own; that one's cannot be changed meanwhile, and is changed after
/// it, in the same cell and with the whole conversation. `tail` reads the
/// audit log.
pub(super) fn two_models_at_once(
    rhizo: &Path,
    state: &Path,
    llm: &str,
    ps: &dyn Fn() -> Result<String>,
    tail: &dyn Fn() -> Result<String>,
) -> Result {
    let words = ["--llm", llm, "--model", "fake", "--tools", "none"];
    let mut page = Page::open(rhizo, state, &words)?;
    let which = hostnet::WHICH;
    let there = listed(&ps()?).len();

    let (_, list) = page.command(&json!({ "do": "models" }))?;
    let names: Vec<_> = body(&list)?["models"]
        .as_array()
        .map(|all| all.iter().map(|m| m["name"].clone()).collect())
        .unwrap_or_default();
    if names != ["fake", "other"] {
        return Err(format!("not the models there are: {list}"));
    }

    let slow = page.does(&json!({ "do": "new", "text": hostnet::SLOWLY }))?["task"].clone();
    let new = json!({ "do": "new-with", "text": which, "model": "other" });
    let (_, other) = page.command(&new)?;
    let got = printed(&page.said(1)?);
    let change = json!({ "do": "model", "task": slow, "model": "other" });
    let (early, why) = page.command(&change)?;
    // Whatever went wrong, the server is not left waiting.
    hostnet::go_on();
    if !got.contains("other: message 1.") {
        return Err(format!(
            "the second task did not answer with its model: {got}"
        ));
    }
    if early != 409 || !why.contains("it is answering") {
        return Err(format!("changed while it answered: {early} {why}"));
    }
    page.said(1)?;

    let before = cells(ps, there + 2)?;
    let (status, why) = page.command(&change)?;
    if status != 200 {
        return Err(format!("not changed: {status} {why}"));
    }
    page.does(&json!({ "do": "say", "task": slow, "text": which }))?;
    let got = printed(&page.said(1)?);
    if !got.contains("other: message 2.") {
        return Err(format!("the new model did not get all of it: {got}"));
    }
    let after = cells(ps, there + 2)?;
    if after != before {
        return Err(format!("other cells: {before:?}, then {after:?}"));
    }
    // What Stop goes back to has the new model too.
    page.does(&json!({ "do": "say", "task": slow, "text": hostnet::SLOWLY }))?;
    let stopped = page.stops("One two");
    hostnet::go_on();
    stopped?;
    page.does(&json!({ "do": "say", "task": slow, "text": which }))?;
    let got = printed(&page.said(1)?);
    if !got.contains("other: message 3.") {
        return Err(format!("not the new model after a stop: {got}"));
    }
    page.deletes(&slow)?;
    page.deletes(&body(&other)?["task"])?;
    let records = tail()?;
    match records.contains("task-model") && records.contains("\"before\":\"fake\"") {
        true => Ok(()),
        false => Err(format!("no record of the change: {records}")),
    }
}

/// Spec `web-chat`, "Stop": a turn whose model does not answer is stopped, the
/// task answers the next message and knows nothing of the first, and no copy
/// is left, also of a turn that ended by itself.
pub(super) fn a_page_stops_an_answer(
    rhizo: &Path,
    state: &Path,
    llm: &str,
    ps: &dyn Fn() -> Result<String>,
) -> Result {
    let there = listed(&ps()?).len();
    let words = ["--llm", llm, "--model", "fake", "--tools", "none"];
    let mut page = Page::open(rhizo, state, &words)?;
    let task = page.does(&json!({ "do": "new", "text": "One" }))?["task"].clone();
    page.said(1)?;
    let origin = cells(ps, there + 1)?;
    let say =
        |page: &Page, text: &str| page.does(&json!({ "do": "say", "task": task, "text": text }));
    say(&page, hostnet::SLOWLY)?;
    let stopped = page.stops("One two");
    // The server is not left waiting.
    hostnet::go_on();
    let text = stopped?;
    if text != hostnet::SLOWLY {
        return Err(format!("another message came back: {text}"));
    }
    say(&page, "Two")?;
    let got = printed(&page.said(1)?);
    if !got.contains("No tools: message 2.") || got.contains("three") {
        return Err(format!("the agent knows of what was stopped: {got}"));
    }
    if cells(ps, there + 1)? == origin {
        return Err("the stopped cell goes on".into());
    }
    page.deletes(&task)
}

/// Spec `web-chat`, "Several ideas at once": two copies answer, each with what
/// was said before and its own idea; one is gone on with, the other comes back
/// as it was left, and those set aside end with their task. A cell that is
/// ended or suspended from a terminal shows so.
pub(super) fn a_page_tries_ideas(
    rhizo: &Path,
    state: &Path,
    llm: &str,
    ok: &dyn Fn(&[&str]) -> Result<String>,
) -> Result {
    let ps = || ok(&["ps"]);
    let there = listed(&ps()?);
    let words = ["--llm", llm, "--model", "fake", "--tools", "none"];
    let mut page = Page::open(rhizo, state, &words)?;
    let say = |page: &Page, task: &Value, text: &str| {
        page.does(&json!({ "do": "say", "task": task, "text": text }))
    };
    let with =
        |page: &Page, what: &str, task: &Value| page.does(&json!({ "do": what, "task": task }));
    let task = page.does(&json!({ "do": "new", "text": "One" }))?["task"].clone();
    page.said(1)?;
    let tries = json!({ "do": "ideas", "task": task, "texts": ["Red", "Blue"] });
    let ideas = page.does(&tries)?["tasks"].clone();
    let (red, blue) = (&ideas[0], &ideas[1]);
    let said = page.said(2)?;
    for (idea, text, other) in [(red, "Red", "Blue"), (blue, "Blue", "Red")] {
        let its = said.iter().filter(|s| s["task"] == *idea).cloned();
        let answer = printed(&its.collect::<Vec<_>>());
        let (_, all) = page.ask("GET", &format!("/task?id={idea}"), &Value::Null)?;
        let said = printed(body(&all)?["said"].as_array().map_or(&[], |all| all));
        if !answer.contains("No tools: message 2.")
            || !said.starts_with("> One\n")
            || !said.contains(&format!("> {text}\n"))
            || said.contains(other)
        {
            return Err(format!("not {text} after what was said: {said}"));
        }
    }
    cells(&ps, there.len() + 3)?;
    // Cell numbers mean nothing to the page.
    let (status, _) = page.command(&json!({ "do": "use", "task": 9999 }))?;
    if status != 404 {
        return Err(format!("no task was used: {status}"));
    }

    with(&page, "use", blue)?;
    say(&page, blue, "Two")?;
    let got = printed(&page.said(1)?);
    if !got.contains("No tools: message 3.") {
        return Err(format!("the idea did not go on: {got}"));
    }
    let (status, why) = page.command(&json!({ "do": "say", "task": red, "text": "x" }))?;
    if status != 409 || !why.contains("set aside") {
        return Err(format!("one set aside was written to: {status} {why}"));
    }
    with(&page, "bring-back", red)?;
    say(&page, red, "Two")?;
    let got = printed(&page.said(1)?);
    if !got.contains("No tools: message 3.") {
        return Err(format!("the other was not as it was left: {got}"));
    }
    // What it was tried from ends with it, and the other does not.
    with(&page, "delete", blue)?;
    let left = cells(&ps, there.len() + 1)?;
    let left = left.iter().find(|c| !there.contains(c)).ok_or("no cell")?;

    let mut until = |state: &str| -> Result {
        loop {
            let event = page.event()?;
            if event["task"]["id"] == *red && event["task"]["state"] == state {
                return Ok(());
            }
        }
    };
    ok(&["suspend", left])?;
    until("suspended")?;
    say(&page, red, "Three")?;
    let got = printed(&page.said(1)?);
    if !got.contains("No tools: message 4.") {
        return Err(format!("a message did not wake it: {got}"));
    }
    ok(&["kill", left])?;
    loop {
        if page.event()?["task"]["state"] == "ended" {
            return with(&page, "delete", red).map(drop);
        }
    }
}

/// The same of an agent with tools: a file is as it was before the message
/// that changed it, and its Python answers again.
fn a_stop_brings_the_files_back(page: &mut Page) -> Result {
    let task = page.does(&json!({ "do": "new", "text": writes("before") }))?["task"].clone();
    // The answer repeats the name, whose last word waits.
    hostnet::go_on();
    page.said(1)?;
    let say =
        |page: &Page, text: &str| page.does(&json!({ "do": "say", "task": task, "text": text }));
    say(page, &writes("after"))?;
    let stopped = page.stops("The snippet printed");
    hostnet::go_on();
    stopped?;
    let read = json!({ "name": "read_file", "arguments": { "path": FILE } });
    say(page, &format!("call: {read}"))?;
    say(page, expected::CHAT_MESSAGES[0])?;
    let got = printed(&page.said(2)?);
    if !got.contains("printed before.") || got.contains("error") {
        return Err(format!("not the files from before: {got}"));
    }
    page.deletes(&task)
}

/// Spec `web-chat`, "A file changed in a copy": what a copy's agent wrote
/// again is changed there, with both texts, and nowhere else. The origin's
/// next message, sent at once, is not part of what the copies began with.
fn a_copy_changes_its_files(page: &mut Page) -> Result {
    let first = write("/note", "first");
    let task = page.does(&json!({ "do": "new", "text": first }))?["task"].clone();
    page.said(1)?;
    let texts = [write("/note", "again"), write("/other", "new")];
    let tries = json!({ "do": "ideas", "task": task, "texts": texts });
    let ideas = page.does(&tries)?["tasks"].clone();
    let later = write("/note", "later");
    page.does(&json!({ "do": "say", "task": task, "text": later }))?;
    page.said(3)?;
    let [changed, added, same] = [Some("changed"), Some("added"), None];
    for (task, note, text, was, other) in [
        (
            &ideas[0],
            changed,
            "again",
            json!({ "text": "first" }),
            None,
        ),
        (
            &ideas[1],
            same,
            "first",
            json!({ "text": "first" }),
            Some(added),
        ),
        (&task, added, "later", Value::Null, None),
    ] {
        let list = page.files(task)?;
        let of = |path: &str| {
            let files = list["files"].as_array().into_iter().flatten();
            let mut files = files.filter(|f| f["path"] == path);
            files.next().cloned()
        };
        let found = of("/note").ok_or("no `/note`")?;
        let at = found["at"].as_str().unwrap_or_default();
        let (_, both) = page.ask("GET", &format!("/files?id={task}&at={at}"), &Value::Null)?;
        let others = of("/other").map(|f| f["change"].as_str().map(String::from));
        if found["change"].as_str() != note
            || body(&both)? != json!({ "is": { "text": text }, "was": was })
            || others != other.map(|o| o.map(String::from))
        {
            return Err(format!("not {text} in task {task}: {list} {both}"));
        }
    }
    page.deletes(&task)
}

/// Spec `web-chat`, "A copy answers at once": a copy of a cell with many
/// files gets its message while they are still read.
pub(super) fn a_copy_waits_for_no_files(
    rhizo: &Path,
    state: &Path,
    ok: &dyn Fn(&[&str]) -> Result<String>,
) -> Result {
    let files: Vec<String> = (0..900).map(|i| format!("/{i}=x")).collect();
    let files = files.iter().flat_map(|f| ["--file", f]);
    let run: Vec<&str> = ["run", "idle", "--detach"]
        .into_iter()
        .chain(files)
        .collect();
    let cell = super::cell_in(&ok(&run)?)?.to_string();
    let mut page = Page::open(rhizo, state, &[&cell])?;
    let task = page.event()?["tasks"][0]["id"].clone();
    let tries = json!({ "do": "ideas", "task": task, "texts": ["a", "b"] });
    let ideas = page.does(&tries)?["tasks"].clone();
    while page.event()?["said"]["kind"] != "you" {}
    let known = |page: &Page| -> Result<Value> {
        let (_, list) = page.ask("GET", &format!("/files?id={}", ideas[0]), &Value::Null)?;
        body(&list)
    };
    let asked = Instant::now();
    let early = known(&page)?;
    if !early["why"]
        .as_str()
        .unwrap_or_default()
        .contains("being read")
    {
        return Err(format!("the copy waited for the files: {}", early["why"]));
    }
    let list = page.files(&ideas[0])?;
    let took = asked.elapsed();
    crate::report::text(&format!(
        "[xtask] control: the 900 files of a cell of the page read twice, to keep and to compare \
         them, in {took:?}"
    ));
    let rows = list["files"].as_array().map_or(0, Vec::len);
    if rows < 900 || !list["why"].is_null() || list.to_string().contains("changed") {
        return Err(format!("{rows} files, why: {}", list["why"]));
    }
    page.deletes(&task)
}

const FILE: &str = "/one three";

/// What has the fake model write `text` in [`FILE`].
fn writes(text: &str) -> String {
    write(FILE, text)
}

fn write(path: &str, text: &str) -> String {
    let arguments = json!({ "path": path, "content": text });
    format!(
        "call: {}",
        json!({ "name": "write_file", "arguments": arguments })
    )
}

/// Takes all the memory of the VM but `leave` MiB: the cell that has it.
fn fill(ok: &dyn Fn(&[&str]) -> Result<String>, leave: u64) -> Result<String> {
    let stats = ok(&["stats", "--json"])?;
    let stats: Value = serde_json::from_str(stats.lines().next().unwrap_or(""))
        .map_err(|e| format!("no JSON: {e}"))?;
    let free = stats["memory_free_bytes"].as_u64().unwrap_or_default() >> 20;
    let most = format!("{}M", free.saturating_sub(leave));
    let rest = ok(&["run", "idle", "--detach", "--mem", &most])?;
    let mut words = rest.split_whitespace().skip_while(|w| *w != "cell");
    let rest = words.nth(1).ok_or("`rhizo run` names no cell")?;
    Ok(rest.into())
}

/// What a snippet that a page's agent runs gives in `turns` tasks.
fn snippets(page: &mut Page, turns: usize, expected: &str) -> Result {
    let got = printed(&page.said(turns)?);
    match got.matches(&format!("printed {expected}.")).count() == turns {
        true => Ok(()),
        false => Err(format!("not {expected}: {got}")),
    }
}

/// A variable and a file, and the snippet that reads them, `40,one`.
const KEEPS: &str = "js: let n = 40; await Bun.write('/tmp/f', 'one'); n + 1";
const KEPT: &str = "[n, await Bun.file('/tmp/f').text()].join()";

/// Spec `web-chat`, "Tools in a cell of their own", in a VM of the size that
/// `rhizo` names for Bun: what snippets kept is as before a message that was
/// stopped, and no cell of the copy is listed. Two ideas do not fit there, a
/// new task takes the room of a copy, and without room for a copy the message
/// is answered.
pub(super) fn a_page_with_bun(
    rhizo: &Path,
    state: &Path,
    llm: &str,
    ok: &dyn Fn(&[&str]) -> Result<String>,
) -> Result {
    let words = ["--llm", llm, "--model", "fake", "--tools", "bun"];
    let mut page = Page::open(rhizo, state, &[&words[..], &["--yes"]].concat())?;
    let task = page.does(&json!({ "do": "new", "text": KEEPS }))?["task"].clone();
    snippets(&mut page, 1, "41")?;
    // What is listed of it, also what ended: the agent, its tools' cell and
    // the template of that one, once the copies are gone.
    let alone = || -> Result {
        let asked = Instant::now();
        loop {
            let ps = ok(&["ps"])?;
            if ps.lines().filter(|l| l.contains(" chat")).count() == 3 {
                return Ok(());
            }
            if asked.elapsed() > CHAT_STEP {
                return Err(format!("a copy is still listed: {ps}"));
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
    };
    let say =
        |page: &Page, text: &str| page.does(&json!({ "do": "say", "task": task, "text": text }));
    // The answer repeats what it printed, whose last word waits.
    let changes = "js: n = 7; await Bun.write('/tmp/f', 'two'); console.log('one three')";
    say(&page, changes)?;
    let stopped = page.stops("The snippet printed");
    hostnet::go_on();
    stopped?;
    say(&page, &format!("js: {KEPT}"))?;
    snippets(&mut page, 1, "'40,one'")?;
    alone()?;

    let tries = json!({ "do": "ideas", "task": task, "texts": ["a", "b"] });
    let (status, why) = page.command(&tries)?;
    if status != 409 || !why.contains("larger VM") {
        return Err(format!("two ideas had room: {status} {why}"));
    }
    alone()?;

    // Room for a copy, or for another task.
    let rest = fill(ok, 300)?;
    say(&page, changes)?;
    while page.event()?["task"]["stop"] != true {}
    let other = page.does(&json!({ "do": "new", "text": "js: 6 * 7" }))?["task"].clone();
    let said = page.said(1);
    hostnet::go_on();
    let got = printed(&said?);
    if !got.contains("printed 42.") || !page.no_stop.contains("another task") {
        return Err(format!("not in a copy's place: {got}, {}", page.no_stop));
    }
    page.said(1)?;
    page.deletes(&other)?;
    ok(&["kill", &rest])?;

    // Room for a copy of the agent, and not for the one of its tools.
    let rest = fill(ok, 224)?;
    page.no_stop.clear();
    say(&page, &format!("js: {KEPT}"))?;
    snippets(&mut page, 1, "'7,two'")?;
    if !page.no_stop.contains("no memory for the copy") {
        return Err(format!("not said why it cannot stop: {}", page.no_stop));
    }
    page.deletes(&task)?;
    ok(&["kill", &rest]).map(drop)
}

/// Reads `out` into `said` until it holds `what`.
fn until(out: &mut impl Read, said: &mut String, what: &str) -> Result {
    let mut part = [0; 512];
    while !said.contains(what) {
        match out.read(&mut part) {
            Ok(n) if n > 0 => said.push_str(&String::from_utf8_lossy(&part[..n])),
            other => return Err(format!("no `{what}` ({other:?}): {said}")),
        }
    }
    Ok(())
}

/// Spec `web-chat`, "Bun is asked for", before Bun was fetched: `rhizo web`
/// asks at a terminal and serves nothing until then; without one it refuses.
pub(super) fn bun_is_asked_for(rhizo: &Path, state: &Path, llm: &str) -> Result {
    let port = free_port()?;
    let web = "exec \"$RHIZO\" --state \"$STATE\" web --llm \"$LLM\" --model fake \
               --tools bun --port \"$PORT\"";
    let run = |program: &str, words: &[&str]| -> Result<Ended> {
        Command::new(program)
            .args(words)
            .env("RHIZO", rhizo)
            .env("STATE", state)
            .env("LLM", llm)
            .env("PORT", port.to_string())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .map(Ended)
            .map_err(|e| format!("cannot run `{program}`: {e}"))
    };
    let mut alone = run("sh", &["-c", &format!("{web} 2>&1")])?;
    let (mut out, mut said) = (alone.0.stdout.take().expect("it is piped"), String::new());
    until(&mut out, &mut said, "`--yes` lets it be fetched and run")?;
    if said.contains("[y/N]") || alone.0.wait().is_ok_and(|status| status.success()) {
        return Err(format!("not refused without a terminal: {said}"));
    }
    // `script`, of util-linux, gives it a terminal, whose text is its output.
    for (answer, then) in [
        ("n", "not approved: nothing fetched"),
        // It is ended here: a chat fetches it whole.
        ("y", "fetching Bun, "),
    ] {
        let mut asked = run("script", &["-qefc", web, "/dev/null"])?;
        let (mut out, mut said) = (asked.0.stdout.take().expect("it is piped"), String::new());
        until(&mut out, &mut said, "[y/N] ")?;
        for told in ["to fetch", "of the VM's memory", "for each chat"] {
            if !said.contains(told) {
                return Err(format!("`{told}` is not in the question: {said}"));
            }
        }
        if TcpStream::connect(("127.0.0.1", port)).is_ok() {
            return Err("a page is served before the answer".into());
        }
        let stdin = asked.0.stdin.as_mut().expect("it is piped");
        writeln!(stdin, "{answer}").map_err(|e| format!("cannot answer: {e}"))?;
        until(&mut out, &mut said, then)?;
    }
    Ok(())
}

/// The same of ideas, in a VM with room for two: each has what snippets kept.
pub(super) fn a_page_tries_ideas_with_bun(rhizo: &Path, state: &Path, llm: &str) -> Result {
    let words = ["--llm", llm, "--model", "fake", "--tools", "bun"];
    let mut page = Page::open(rhizo, state, &words)?;
    let task = page.does(&json!({ "do": "new", "text": KEEPS }))?["task"].clone();
    snippets(&mut page, 1, "41")?;
    let one = format!("js: n += 1; {KEPT}");
    let tries = json!({ "do": "ideas", "task": task, "texts": [one, one] });
    let ideas = page.does(&tries)?["tasks"].clone();
    snippets(&mut page, 2, "'41,one'")?;
    for task in [&ideas[0], &ideas[1], &task] {
        page.deletes(task)?;
    }
    Ok(())
}

/// Spec `web-chat`, "A task waits for room": in a VM with room for one agent,
/// a second task says why it has none and keeps its message, `rhizo chat`
/// says the same, and once the first is deleted the message is answered.
pub(super) fn a_page_in_a_full_vm(
    rhizo: &Path,
    state: &Path,
    llm: &str,
    ok: &dyn Fn(&[&str]) -> Result<String>,
) -> Result {
    const AGENT: u64 = 32;
    // Takes all but the room of so many agents, and a half.
    let fill = |agents: u64| fill(ok, AGENT * agents + AGENT / 2);
    let rest = fill(1)?;

    let words = ["--llm", llm, "--model", "fake", "--tools", "none"];
    let mut page = Page::open(rhizo, state, &words)?;
    let first = page.does(&json!({ "do": "new", "text": "One" }))?["task"].clone();
    page.said(1)?;
    let second = page.does(&json!({ "do": "new", "text": "Two" }))?["task"].clone();
    let why = loop {
        let event = page.event()?;
        if event["task"]["state"] == "unstarted" {
            break event["task"]["why"]
                .as_str()
                .unwrap_or_default()
                .to_string();
        }
    };
    let said = "the VM has no memory for one more agent: each takes 32 MiB";
    if !why.starts_with(said)
        || !why.contains("Delete a task")
        || !why.contains("rhizo up --memory ")
    {
        return Err(format!("not said why there is no agent: {why}"));
    }
    let chat = Command::new(rhizo)
        .arg("--state")
        .arg(state)
        .arg("chat")
        .args(words)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("cannot run `rhizo chat`: {e}"))?;
    let chat_said = String::from_utf8_lossy(&chat.stderr);
    if chat.status.success() || !chat_said.contains(said) || !chat_said.contains("rhizo kill N") {
        return Err(format!("`rhizo chat` does not say why: {chat_said}"));
    }
    page.does(&json!({ "do": "delete", "task": first }))?;
    // Its cell's end is told before that, and is not of the second.
    while page.event()?["gone"] != first {}
    page.does(&json!({ "do": "start", "task": second }))?;
    let got = printed(&page.said(1)?);
    if !got.starts_with("> Two\n") || !got.contains("No tools: message 1.") {
        return Err(format!("the message was not kept: {got}"));
    }
    let (status, _) = page.ask("GET", &format!("/task?id={first}"), &Value::Null)?;
    if status != 404 {
        return Err(format!("a deleted task is still there: {status}"));
    }
    if !page.no_stop.contains("no memory for the copy") {
        return Err(format!(
            "not said that it cannot be stopped: {}",
            page.no_stop
        ));
    }
    page.does(&json!({ "do": "delete", "task": second }))?;
    ok(&["kill", &rest])?;

    // Spec `web-chat`, "A new task needs the room".
    let rest = fill(2)?;
    let slow = page.does(&json!({ "do": "new", "text": hostnet::SLOWLY }))?["task"].clone();
    while page.event()?["task"]["stop"] != true {}
    let third = page.does(&json!({ "do": "new", "text": "Three" }))?["task"].clone();
    let said = page.said(1);
    hostnet::go_on();
    let got = printed(&said?);
    if !got.contains("No tools: message 1.") || !page.no_stop.contains("another task") {
        return Err(format!(
            "a copy was in a new task's place: {got}, {}",
            page.no_stop
        ));
    }
    page.said(1)?;
    for task in [slow, third] {
        page.deletes(&task)?;
    }
    ok(&["kill", &rest])?;

    // Without room for a copy that explains the page says so, and the task
    // goes on.
    let rest = fill(1)?;
    let task = page.does(&json!({ "do": "new", "text": "One" }))?["task"].clone();
    page.said(1)?;
    page.does(&json!({ "do": "say", "task": task, "text": hostnet::WRONG, "level": "quick" }))?;
    let said = page.said(1)?;
    let (status, why) = page.command(&offer(&task, &said)?)?;
    if status != 409 || !why.contains("no memory for a copy that explains") {
        return Err(format!("explained without room: {status} {why}"));
    }
    page.does(&json!({ "do": "say", "task": task, "text": "Three" }))?;
    let got = printed(&page.said(1)?);
    if !got.contains("No tools: message 3.") {
        return Err(format!("the task does not go on: {got}"));
    }
    page.deletes(&task)?;
    ok(&["kill", &rest])?;

    // Spec `web-chat`, "An idea makes room": what was set aside first goes.
    let rest = fill(3)?;
    // At once after an answer, whose copy for Stop may not have ended yet.
    let early = page.does(&json!({ "do": "new", "text": "Zero" }))?["task"].clone();
    page.said(1)?;
    page.does(&json!({ "do": "ideas", "task": early, "texts": ["a", "b"] }))?;
    page.said(2)?;
    page.deletes(&early)?;
    let origin = page.does(&json!({ "do": "new", "text": "One" }))?["task"].clone();
    page.said(1)?;
    let many = json!({ "do": "ideas", "task": origin, "texts": ["a", "b", "c", "d"] });
    let (status, why) = page.command(&many)?;
    if status != 409 || !why.contains("no memory for so many") {
        return Err(format!("four ideas had room: {status} {why}"));
    }
    let tries = json!({ "do": "ideas", "task": origin, "texts": ["a", "b"] });
    let ideas = page.does(&tries)?["tasks"].clone();
    page.said(2)?;
    page.does(&json!({ "do": "use", "task": ideas[0] }))?;
    let there = |page: &Page, task: &Value| -> Result<bool> {
        let (status, _) = page.ask("GET", &format!("/task?id={task}"), &Value::Null)?;
        Ok(status == 200)
    };
    // All that is set aside would not be enough: none of it goes.
    let many = json!({ "do": "ideas", "task": ideas[0], "texts": ["a", "b", "c", "d"] });
    let (status, _) = page.command(&many)?;
    if status != 409 || !there(&page, &origin)? || !there(&page, &ideas[1])? {
        return Err(format!("ended for ideas that were refused: {status}"));
    }
    let fourth = page.does(&json!({ "do": "new", "text": "Four" }))?["task"].clone();
    let got = printed(&page.said(1)?);
    if !got.contains("No tools: message 1.") {
        return Err(format!("no room was made for a task: {got}"));
    }
    if there(&page, &origin)? || !there(&page, &ideas[0])? || !there(&page, &ideas[1])? {
        return Err("not the one set aside first went".into());
    }
    // The other idea ends with the one that went on.
    for task in [&ideas[0], &fourth] {
        page.deletes(task)?;
    }
    ok(&["kill", &rest]).map(drop)
}

/// A conversation through the page's server (spec `web-chat`, "A page for
/// conversations"): the recorded messages answered as in the terminal, a
/// message sent in a turn given at its end, a model whose words look like a
/// turn's end ending none, and the cell left as it is when the server ends.
/// Returns the cells it leaves.
pub(super) fn a_page_talks_to_an_agent(
    rhizo: &Path,
    state: &Path,
    llm: &str,
    ps: &dyn Fn() -> Result<String>,
) -> Result<Vec<String>> {
    let before = ps()?;
    let mut page = Page::open(rhizo, state, &["--llm", llm, "--model", "fake"])?;
    a_stop_brings_the_files_back(&mut page)?;
    a_copy_changes_its_files(&mut page)?;
    let messages = &expected::CHAT_MESSAGES[..2];
    let new = page.does(&json!({ "do": "new", "text": messages[0] }))?;
    let task = &new["task"];
    page.does(&json!({ "do": "say", "task": task, "text": messages[1] }))?;
    let mut all = page.said(2)?;
    let third = format!("> {}", expected::CHAT_MESSAGES[2]);
    let recorded = expected::CHAT_TRANSCRIPT.split(&third).next().unwrap_or("");
    let got = printed(&all);
    if got.replace("=\n", "") != recorded || !got.contains("=\n> ") || !got.ends_with("=\n") {
        return Err(format!("not the recorded conversation: {got}"));
    }
    if page.bare {
        return Err("an agent with tools is said to have none".into());
    }
    for (message, holds) in [
        (
            "Say a marker line, please",
            "before\nturn model_ns=1 agent_ns=1\nafter\n=\n",
        ),
        (STRANGE, "=\n"),
    ] {
        page.does(&json!({ "do": "say", "task": task, "text": message }))?;
        let said = page.said(1)?;
        unended(&said, holds)?;
        all.extend(said);
    }
    let (_, reply) = page.ask("GET", &format!("/task?id={task}"), &Value::Null)?;
    if body(&reply)?["said"] != json!(all) {
        return Err(format!("`/task` is not what the events told: {reply}"));
    }
    for (command, status) in [
        (json!({ "do": "say", "task": 99, "text": "hi" }), 404),
        (json!({ "do": "kill", "task": task }), 400),
        (json!({ "do": "new", "text": " " }), 409),
    ] {
        let (got, _) = page.command(&command)?;
        if got != status {
            return Err(format!("{command} gives {got}, not {status}"));
        }
    }
    // Not their module children, which end with them.
    let agents = |n: usize| -> Result<Vec<String>> {
        let new =
            |l: &&str| l.contains(" running ") && !l.ends_with(" python") && !before.contains(l);
        let new = || {
            ps().map(|all| {
                all.lines()
                    .filter(new)
                    .map(|l| l.to_string() + "\n")
                    .collect()
            })
        };
        cells(&new, n)
    };
    let cell = &agents(1)?[0];
    drop(page);
    if agents(1)? != [cell.as_str()] {
        return Err(format!("the agent's cell does not go on: {}", ps()?));
    }
    // Its agent goes on with the conversation, on a page that has none of it.
    let mut page = Page::open(rhizo, state, &[cell])?;
    page.does(&json!({ "do": "say", "task": 1, "text": messages[0] }))?;
    page.said(1)?;
    // Killed before the turn's copy ended, it would leave it (design D2).
    agents(1)?;
    drop(page);
    let words = ["--llm", llm, "--model", "fake", "--agent", "python"];
    let mut page = Page::open(rhizo, state, &words)?;
    page.does(&json!({ "do": "new", "text": STRANGE }))?;
    unended(&page.said(1)?, "=\n")?;
    agents(2)?;
    drop(page);
    // Of 8 requests one is a review, and the last an answer.
    let words = ["--llm", llm, "--model", "fake", "--steps", "8"];
    let mut page = Page::open(rhizo, state, &words)?;
    page.does(&json!({ "do": "new", "text": hostnet::CALLING }))?;
    let said = page.said(1)?;
    let of = |kind: &str| {
        said.iter()
            .filter(|s| s["kind"] == kind)
            .collect::<Vec<_>>()
    };
    let reviews = of("review");
    if of("tool").len() != 6 || reviews.len() != 1 || reviews[0]["text"] != hostnet::REVIEWED {
        return Err(format!("not 6 calls and a review: {}", printed(&said)));
    }
    agents(3)
}
