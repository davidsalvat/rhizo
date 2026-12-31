//! `cargo xtask questions` (change `measure-chat-answers`): fixed tasks asked
//! of a real model through `rhizo chat`, to compare the instructions the agent
//! gives it. Not run in CI: it needs a model.

pub mod counts;
pub mod relay;
pub mod tasks;

use crate::vmm::Accel;
use crate::{Profile, Result, build_kernel, target_dir};
use counts::{Counts, End, Log, digest, keep, order, table};
use relay::{Exchange, Relay};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant};
use tasks::{ROOT, Right, Task};

const USAGE: &str = "usage: cargo xtask questions --llm http://HOST:PORT --model NAME \
    [--words FILE|own [--words FILE|own]] [--tools bun|python [--tools bun|python]] \
    [--rounds N] [--only odd|N,N...] [--accel <auto|kvm|tcg>]";

/// How long a conversation may take.
const LONGEST: Duration = Duration::from_secs(600);
/// How long a chat may take to start, the download of its tools included.
const START: Duration = Duration::from_secs(900);
/// Tokens a model writes in a conversation: a guess, for the time told before
/// there are any.
const WRITTEN: f64 = 2_500.0;

#[derive(Debug, PartialEq)]
struct Options {
    /// The model's `HOST:PORT`, and the path after it.
    llm: (String, String),
    model: String,
    /// What each side is told and what its tools run: a file, or `own` for the
    /// agent's words, and what `rhizo chat --tools` takes.
    sides: Vec<(String, String)>,
    rounds: usize,
    /// The numbers of the tasks, and whether they are all.
    only: Vec<usize>,
    whole: bool,
    accel: Accel,
}

fn parse(args: &[String]) -> Result<Options> {
    let count = tasks::all().len();
    let (mut llm, mut model) = (None, None);
    let (mut words, mut tools) = (Vec::new(), Vec::new());
    let (mut rounds, mut only, mut accel) = (3, None, Accel::Auto);
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        let value = it
            .next()
            .ok_or_else(|| format!("{arg} needs a value\n{USAGE}"))?;
        match arg.as_str() {
            "--llm" => {
                let rest = value.strip_prefix("http://");
                let rest = rest.ok_or("--llm: an address that starts with http://")?;
                let (host, path) = rest.split_once('/').unwrap_or((rest, ""));
                let host = if host.contains(':') {
                    host.into()
                } else {
                    format!("{host}:80")
                };
                llm = Some((host, path.trim_end_matches('/').to_string()));
            }
            "--model" => model = Some(value.clone()),
            "--words" => words.push(value.clone()),
            "--tools" if ["bun", "python"].contains(&value.as_str()) => tools.push(value.clone()),
            "--tools" => return Err(format!("--tools {value}: bun or python")),
            "--rounds" => {
                let n = value.parse().ok().filter(|n| (1..=100).contains(n));
                rounds = n.ok_or_else(|| format!("--rounds {value}: a number from 1 to 100"))?;
            }
            "--only" if value == "odd" => only = Some((1..=count).step_by(2).collect()),
            "--only" => {
                let number = |n: &str| n.trim().parse().ok().filter(|n| (1..=count).contains(n));
                let all: Option<Vec<usize>> = value.split(',').map(number).collect();
                let bad = || format!("--only {value}: odd, or numbers up to {count}");
                only = Some(all.ok_or_else(bad)?);
            }
            "--accel" => accel = Accel::parse(value)?,
            _ => return Err(format!("unknown option `{arg}`\n{USAGE}")),
        }
    }
    // What is named once holds for both sides.
    let sides = match (&words[..], &tools[..]) {
        (w @ ([] | [_]), t @ ([] | [_])) => vec![(w.first(), t.first())],
        ([a, b], t @ ([] | [_])) => vec![(Some(a), t.first()), (Some(b), t.first())],
        (w @ ([] | [_]), [a, b]) => vec![(w.first(), Some(a)), (w.first(), Some(b))],
        _ => return Err("two texts, or two languages, are compared at a time".into()),
    };
    let named = |name: Option<&String>, or: &str| name.map_or(or.into(), String::clone);
    let sides = (sides.into_iter()).map(|(w, t)| (named(w, "own"), named(t, "bun")));
    let model = model.filter(|m| !m.is_empty() && !m.contains(char::is_whitespace));
    Ok(Options {
        llm: llm.ok_or(USAGE)?,
        model: model.ok_or(USAGE)?,
        sides: sides.collect(),
        rounds,
        whole: only.is_none(),
        only: only.unwrap_or_else(|| (1..=count).collect()),
        accel,
    })
}

fn repository() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..")
}

/// The files of the agent and of its tools, to know one version from another.
fn agent() -> Result<String> {
    let cells = repository().join("cells");
    let mut left = vec![
        cells.join("chat/src"),
        cells.join("chat/words"),
        cells.join("bun/tools.js"),
        cells.join("python/tools.py"),
    ];
    let mut texts = BTreeMap::new();
    while let Some(path) = left.pop() {
        if let Ok(entries) = fs::read_dir(&path) {
            left.extend(entries.filter_map(|e| Some(e.ok()?.path())));
        } else if path.exists() {
            let text = fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
            texts.insert(path, text);
        }
    }
    Ok(texts.into_values().collect())
}

/// The requests to the model that the `agent` makes for a message at most.
fn limit(agent: &str) -> Option<usize> {
    let line = agent
        .lines()
        .find_map(|l| l.trim_start_matches("pub ").strip_prefix("const STEPS: "))?;
    line.split_once("= ")?.1.trim_end_matches(';').parse().ok()
}

/// Runs what is asked for, or goes on with it, and prints the tables.
pub fn cmd(args: &[String]) -> Result {
    let opts = parse(args)?;
    // `None` leaves the agent its own.
    let text = |(name, _): &(String, String)| match name.as_str() {
        "own" => Ok(None),
        path => fs::read_to_string(path)
            .map(Some)
            .map_err(|e| format!("{path}: {e}")),
    };
    let words = opts.sides.iter().map(text).collect::<Result<Vec<_>>>()?;
    let all = tasks::all();
    let agent = agent()?;
    let limit = limit(&agent).ok_or("cells/chat/src/agent.rs says no limit of requests")?;
    let known = |text: &str| format!("{:016x}", digest(text.as_bytes()));
    let what = json!({
        "model": opts.model, "llm": opts.llm.0, "agent": known(&agent),
        "tools": opts.sides.iter().map(|(_, tools)| tools).collect::<Vec<_>>(),
        "words": words.iter().map(|w| w.as_deref().map(known)).collect::<Vec<_>>(),
        "tasks": known(&format!("{all:?}")),
    });
    let dir = target_dir().join("questions");
    let mut log = Log::open(&dir, &what).map_err(|e| e.to_string())?;
    let kept = log.path.with_extension("");
    let mut left = order(&opts.only, opts.rounds, words.len());
    left.retain(|at| !log.has(*at));
    let (done, file) = (log.done.len(), log.path.display());
    println!(
        "{done} conversations done before, {} to go ({file})",
        left.len()
    );
    if !left.is_empty() {
        let relay = Relay::start(&opts.llm.0).map_err(|e| e.to_string())?;
        let mut vm = Vm {
            kernel: build_kernel(Profile::Release, &["control"])?,
            rhizo: crate::control::build_rhizo()?,
            state: dir.join("vm"),
            opts: &opts,
            relay,
            tools: "",
        };
        let asked = ask(&mut vm, &all, &words, &left, &mut log, &kept);
        let _ = vm.rhizo(&["down"]);
        asked?;
    }
    let ours = |c: &&Counts| opts.only.contains(&c.task) && c.round < opts.rounds;
    let done: Vec<Counts> = log.done.iter().filter(ours).cloned().collect();
    let names: Vec<_> = opts.sides.iter().map(name).collect();
    println!(
        "\nModel {}, the agent of `rhizo chat` (without what `rhizo web` adds)\n\n{}",
        opts.model,
        table(&done, &names, &all, limit)
    );
    if done.iter().any(|c| c.end != End::Right) {
        println!(
            "The conversations that were not right are in {}",
            kept.display()
        );
    }
    if !opts.whole {
        println!("Some of the tasks, to try something out: this is not a result.");
    }
    Ok(())
}

/// A side, in the table and the lines above it.
fn name((words, tools): &(String, String)) -> String {
    format!("{words}, {tools}")
}

/// Has the conversations of `left`, one after another.
fn ask(
    vm: &mut Vm,
    all: &[Task],
    words: &[Option<String>],
    left: &[(usize, usize, usize)],
    log: &mut Log,
    kept: &Path,
) -> Result {
    println!("Asking the model for its speed ...");
    let first = vm.converse(None, 0, words[0].as_deref())?;
    match first
        .seen
        .last()
        .and_then(|e| Some((e.tokens?.1 as f64, e.took.as_secs_f64())))
    {
        Some((written, spent)) if written > 0.0 => println!(
            "{:.0} tokens a second: about {} for all, if a conversation writes {WRITTEN} of them",
            written / spent,
            time(left.len() as f64 * WRITTEN * spent / written)
        ),
        _ => println!("The model's server counts no tokens: the time is told after a task."),
    }
    let began = Instant::now();
    for (i, &(number, round, side)) in left.iter().enumerate() {
        let task = &all[number - 1];
        let had = vm.converse(Some(task), side, words[side].as_deref())?;
        let model = had.seen.iter().map(|e| e.took).sum::<Duration>();
        let seconds = [had.took.as_secs_f64(), model.as_secs_f64()];
        let read = |name: &str| had.files.get(name).cloned();
        let counts = Counts::of((task, round, side), &had.seen, seconds, had.late, read);
        if counts.end != End::Right {
            let name = format!("{number:02}-round{}-{}.txt", round + 1, side + 1);
            keep(&kept.join(name), task, &had.seen).map_err(|e| e.to_string())?;
        }
        let each = began.elapsed().as_secs_f64() / (i + 1) as f64;
        println!(
            "{}/{} task {number} ({}), {}: {}, {:.0} s; about {} left",
            i + 1,
            left.len(),
            task.name,
            name(&vm.opts.sides[side]),
            counts.end.name(),
            seconds[0],
            time(each * (left.len() - i - 1) as f64)
        );
        log.add(counts).map_err(|e| e.to_string())?;
    }
    println!("It took {}", time(began.elapsed().as_secs_f64()));
    Ok(())
}

/// `seconds` in minutes, or hours and minutes.
fn time(seconds: f64) -> String {
    match (seconds / 60.0).ceil() as u64 {
        m if m < 60 => format!("{m} min"),
        m => format!("{} h {} min", m / 60, m % 60),
    }
}

/// The virtual machine the chats run in.
struct Vm<'a> {
    rhizo: PathBuf,
    state: PathBuf,
    kernel: PathBuf,
    opts: &'a Options,
    relay: Relay,
    /// What the tools run in this machine: a language of its own for each, as
    /// for who uses one.
    tools: &'a str,
}

/// What a conversation gave.
struct Had {
    seen: Vec<Exchange>,
    took: Duration,
    late: bool,
    files: BTreeMap<String, String>,
}

impl<'a> Vm<'a> {
    fn command(&self, words: &[&str]) -> Command {
        let mut cmd = Command::new(&self.rhizo);
        cmd.arg("--state").arg(&self.state).args(words);
        cmd
    }

    fn rhizo(&self, words: &[&str]) -> Result {
        let mut cmd = self.command(words);
        // A file: the server that `up` leaves behind would hold a pipe open.
        let said = self.state.with_extension("log");
        let file = fs::File::create(&said).map_err(|e| format!("{}: {e}", said.display()))?;
        cmd.stdout(Stdio::null()).stderr(file).stdin(Stdio::null());
        match cmd
            .status()
            .map_err(|e| format!("cannot run rhizo: {e}"))?
            .success()
        {
            true => Ok(()),
            false => Err(fs::read_to_string(&said).unwrap_or_default()),
        }
    }

    /// Starts it anew, as one that was left may still run, with the tools
    /// ready: the first chat waits for them.
    fn up(&self) -> Result {
        let _ = self.rhizo(&["down"]);
        let kernel = self.kernel.to_string_lossy();
        let accel = self.opts.accel.id();
        self.rhizo(&[
            "up", "--memory", "1024", "--accel", accel, "--kernel", &kernel,
        ])
        .map_err(|e| format!("`rhizo up` failed: {e}"))?;
        self.chat()?.leave(START);
        Ok(())
    }

    fn chat(&self) -> Result<Chat> {
        let url = format!("http://127.0.0.1:{}/{}", self.relay.port, self.opts.llm.1);
        let model = &self.opts.model;
        Chat::start(self.command(&[
            "chat", "--llm", &url, "--model", model, "--tools", self.tools, "--yes",
        ]))
    }

    /// A new conversation of `side` about `task`, or one that shows how fast the model
    /// is. If the chat fails it is had again, once, in a new machine.
    fn converse(&mut self, task: Option<&Task>, side: usize, words: Option<&str>) -> Result<Had> {
        let opts: &'a Options = self.opts;
        let tools = &opts.sides[side].1;
        if self.tools != tools {
            self.tools = tools;
            self.up()?;
        }
        let had = self.once(task, words).or_else(|why| {
            self.relay.seen()?; // an agent it does not know stays one
            eprintln!("{why}\nOnce more, in a new virtual machine.");
            self.up()?;
            self.once(task, words)
        })?;
        if had.late {
            // Its cells still work.
            self.up()?;
        }
        Ok(had)
    }

    fn once(&self, task: Option<&Task>, words: Option<&str>) -> Result<Had> {
        self.relay.begin(words);
        let mut chat = self.chat()?;
        let files = task.map_or(&[][..], |t| &t.files);
        if !files.is_empty() {
            let calls = writes(files);
            let count = calls.len();
            self.relay.answer(calls);
            if !chat.say("Prepare the files.", START)? {
                return Err("the files of the task took too long".into());
            }
            let done = |r: &&String| r.starts_with("wrote ") || r.starts_with("added ");
            let results = self.relay.results();
            if results.iter().filter(done).count() != count {
                return Err(format!(
                    "the files of the task were not written: {results:?}"
                ));
            }
        }
        let speed = "Write the numbers from 1 to 200 in words. Use no tool.";
        let asked = Instant::now();
        // The first words of a chat wait until it has started.
        let longest = if files.is_empty() { START } else { LONGEST };
        let ended = chat.say(task.map_or(speed, |t| &t.question), longest)?;
        let mut had = Had {
            took: asked.elapsed(),
            seen: self.relay.seen()?,
            late: !ended,
            files: BTreeMap::new(),
        };
        if had.late {
            return Ok(had);
        }
        let names: Vec<&String> = match task.map(|t| &t.right) {
            Some(Right::Files(files)) => files.iter().map(|(name, _)| name).collect(),
            Some(Right::Json(name, _)) => vec![name],
            _ => vec![],
        };
        if !names.is_empty() {
            let path = |name: &&String| json!({"path": format!("{ROOT}{name}")});
            let read = |name| json!({"name": "read_file", "arguments": path(name)});
            self.relay.answer(names.iter().map(read).collect());
            if !chat.say("Show the files.", LONGEST)? {
                return Err("reading the files of the task took too long".into());
            }
            had.files = names
                .into_iter()
                .cloned()
                .zip(self.relay.results())
                .collect();
        }
        chat.leave(Duration::from_secs(30));
        Ok(had)
    }
}

/// The calls that write `files`, in parts that fit a message to the tools.
fn writes(files: &[(String, String)]) -> Vec<Value> {
    const PART: usize = 24_000;
    let mut calls = Vec::new();
    for (name, text) in files {
        let mut from = 0;
        while from < text.len() || from == 0 {
            let mut to = text.len().min(from + PART);
            while !text.is_char_boundary(to) {
                to -= 1;
            }
            let arguments = json!({
                "path": format!("{ROOT}{name}"), "content": text[from..to], "append": from > 0
            });
            calls.push(json!({"name": "write_file", "arguments": arguments}));
            from = to.max(1);
        }
    }
    calls
}

/// `rhizo chat`, typed into through a pipe.
struct Chat {
    child: Child,
    stdin: ChildStdin,
    lines: Receiver<String>,
}

impl Chat {
    fn start(mut command: Command) -> Result<Self> {
        let command = command.stdin(Stdio::piped()).stdout(Stdio::piped());
        let mut child = command
            .spawn()
            .map_err(|e| format!("cannot run rhizo: {e}"))?;
        let pipes = child.stdin.take().zip(child.stdout.take());
        let (stdin, stdout) = pipes.ok_or("rhizo has no pipes")?;
        let (tell, lines) = mpsc::channel();
        thread::spawn(move || {
            let lines = BufReader::new(stdout).split(b'\n');
            for line in lines.map_while(std::result::Result::ok) {
                let _ = tell.send(String::from_utf8_lossy(&line).into_owned());
            }
        });
        Ok(Self {
            child,
            stdin,
            lines,
        })
    }

    /// Says `text` and waits for the end of the answer; `false` if it does not
    /// come within `longest`.
    fn say(&mut self, text: &str, longest: Duration) -> Result<bool> {
        writeln!(self.stdin, "{text}").map_err(|e| format!("the chat ended: {e}"))?;
        let end = Instant::now() + longest;
        loop {
            match self
                .lines
                .recv_timeout(end.saturating_duration_since(Instant::now()))
            {
                Ok(line) if line.starts_with("[rhizo] model ") => return Ok(true),
                Ok(line) if line.starts_with("[rhizo] error") => return Err(line),
                Ok(_) => {}
                Err(RecvTimeoutError::Timeout) => return Ok(false),
                Err(RecvTimeoutError::Disconnected) => return Err("the chat ended".into()),
            }
        }
    }

    /// Ends the agent's cell, once it has started, within `longest`.
    fn leave(mut self, longest: Duration) {
        let _ = writeln!(self.stdin, "/exit");
        let end = Instant::now() + longest;
        let left = || end.saturating_duration_since(Instant::now());
        while self.lines.recv_timeout(left()).is_ok() {}
    }
}

impl Drop for Chat {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[cfg(test)]
mod tests;
