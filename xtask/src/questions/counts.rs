//! What is counted of a conversation, the file a run goes on from, and when a
//! difference counts (designs D4 to D6 of `measure-chat-answers`).

use super::relay::Exchange;
use super::tasks::{Task, answer};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};

/// How a conversation ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum End {
    Right,
    Wrong,
    /// No line starts with `ANSWER:`.
    Unsaid,
    /// It took longer than a conversation may.
    Late,
}

impl End {
    const ALL: [(Self, &'static str); 4] = [
        (Self::Right, "right"),
        (Self::Wrong, "wrong"),
        (Self::Unsaid, "no answer in that form"),
        (Self::Late, "late"),
    ];

    pub fn name(self) -> &'static str {
        let of = Self::ALL.iter().find(|(end, _)| *end == self);
        of.map_or("", |(_, name)| name)
    }
}

/// One conversation.
#[derive(Debug, Clone, PartialEq)]
pub struct Counts {
    pub task: usize,
    pub round: usize,
    pub side: usize,
    pub end: End,
    /// Of the whole, and of the model.
    pub seconds: [f64; 2],
    /// Read and written, if the model's server told them of every request.
    pub tokens: Option<(u64, u64)>,
    pub requests: usize,
    /// Those of the requests in which the model looks at its own work.
    pub reviews: usize,
    pub calls: usize,
    pub repeated: usize,
    pub failures: usize,
}

/// The text of an answer that came in pieces or whole.
fn said(answer: &str) -> String {
    let whole = serde_json::from_str::<Value>(answer).into_iter();
    let pieces = answer.lines().filter_map(|l| l.strip_prefix("data:"));
    let pieces = pieces.filter_map(|l| serde_json::from_str::<Value>(l).ok());
    whole
        .map(|v| v["choices"][0]["message"]["content"].clone())
        .chain(pieces.map(|v| v["choices"][0]["delta"]["content"].clone()))
        .filter_map(|v| v.as_str().map(str::to_string))
        .collect()
}

/// How the agent's note starts that has the model review its work (design
/// D4 of `guide-chat-agents`).
const REVIEW: &str = "Stop for a moment and review this work as a senior colleague";

fn is_review(request: &str) -> bool {
    let request: Value = serde_json::from_str(request).unwrap_or_default();
    let last = request["messages"].as_array().and_then(|all| all.last());
    last.is_some_and(|m| m["content"].as_str().is_some_and(|t| t.contains(REVIEW)))
}

/// A call without what may differ when the same is asked again: spaces, and how
/// many more calls the model expects to need.
fn plain(function: &Value) -> String {
    let arguments = function["arguments"].as_str().unwrap_or_default();
    let mut arguments: Value = serde_json::from_str(arguments).unwrap_or_else(|_| arguments.into());
    if let Some(all) = arguments.as_object_mut() {
        all.remove("calls_left");
    }
    let mut call = json!([function["name"], arguments]).to_string();
    call.retain(|c| !c.is_whitespace());
    call
}

/// Whether a tool's `result` tells of a failure.
fn failed(result: &str) -> bool {
    let exception = |line: &str| {
        let name = line.split(':').next().unwrap_or("");
        let plain = name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "._".contains(c));
        line.starts_with("Traceback") || (line.contains(':') && plain && name.ends_with("Error"))
    };
    result.starts_with("error:")
        || result.contains("[stopped after ")
        || result.lines().any(exception)
}

impl Counts {
    /// Of the conversation about `task` whose requests were `seen`, which took
    /// `seconds` in all and at the model, and was `late` or not. `read` finds
    /// the files it left.
    pub fn of(
        (task, round, side): (&Task, usize, usize),
        seen: &[Exchange],
        seconds: [f64; 2],
        late: bool,
        read: impl Fn(&str) -> Option<String>,
    ) -> Self {
        // Each request repeats what was said before it.
        let last = seen.last().map_or("", |e| &e.request);
        let last: Value = serde_json::from_str(last).unwrap_or_default();
        let messages = last["messages"].as_array().map_or(&[][..], |all| all);
        let (mut calls, mut repeated) = (BTreeSet::new(), 0);
        let mut failures = seen.iter().filter(|e| e.status != 200).count();
        for message in messages {
            for call in message["tool_calls"].as_array().into_iter().flatten() {
                repeated += usize::from(!calls.insert(plain(&call["function"])));
            }
            let result = message["content"].as_str().unwrap_or_default();
            failures += usize::from(message["role"] == "tool" && failed(result));
        }
        let reply = seen.last().map_or_else(String::new, |e| said(&e.answer));
        let end = match answer(&reply) {
            _ if late => End::Late,
            None => End::Unsaid,
            Some(answer) if task.right.is(answer, read) => End::Right,
            Some(_) => End::Wrong,
        };
        let add = |all: (u64, u64), e: &Exchange| e.tokens.map(|t| (all.0 + t.0, all.1 + t.1));
        Self {
            task: task.number,
            round,
            side,
            end,
            seconds,
            tokens: seen.iter().try_fold((0, 0), add),
            requests: seen.len(),
            reviews: seen.iter().filter(|e| is_review(&e.request)).count(),
            calls: calls.len() + repeated,
            repeated,
            failures,
        }
    }

    fn line(&self) -> Value {
        json!({
            "task": self.task, "round": self.round, "side": self.side, "end": self.end.name(),
            "seconds": self.seconds, "tokens": self.tokens.map(|(r, w)| [r, w]),
            "requests": self.requests, "reviews": self.reviews, "calls": self.calls, "repeated": self.repeated,
            "failures": self.failures,
        })
    }

    fn read(line: &str) -> Option<Self> {
        let v: Value = serde_json::from_str(line).ok()?;
        let n = |name: &str| v[name].as_u64().map(|n| n as usize);
        let tokens = |i: usize| v["tokens"][i].as_u64();
        Some(Self {
            task: n("task")?,
            round: n("round")?,
            side: n("side")?,
            end: End::ALL.iter().find(|(_, name)| v["end"] == *name)?.0,
            seconds: [v["seconds"][0].as_f64()?, v["seconds"][1].as_f64()?],
            tokens: tokens(0).zip(tokens(1)),
            requests: n("requests")?,
            reviews: n("reviews")?,
            calls: n("calls")?,
            repeated: n("repeated")?,
            failures: n("failures")?,
        })
    }
}

/// The conversations of a run in their order, as `(task, round, side)`: each
/// round has every task once for each side, which take turns at being first.
pub fn order(tasks: &[usize], rounds: usize, sides: usize) -> Vec<(usize, usize, usize)> {
    let mut all = Vec::new();
    for round in 0..rounds {
        for (i, task) in tasks.iter().enumerate() {
            all.extend((0..sides).map(|s| (*task, round, (s + i + round) % sides)));
        }
    }
    all
}

/// A run's file: what was compared, then a line for each conversation.
#[derive(Debug)]
pub struct Log {
    file: File,
    pub path: PathBuf,
    pub done: Vec<Counts>,
}

impl Log {
    /// The one in `dir` for `what` is compared, begun or gone on with.
    pub fn open(dir: &Path, what: &Value) -> io::Result<Self> {
        fs::create_dir_all(dir)?;
        let head = what.to_string();
        let path = dir.join(format!("{:016x}.jsonl", digest(head.as_bytes())));
        let text = match fs::read_to_string(&path) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => String::new(),
            text => text?,
        };
        // A line without its end is one that was being written.
        let whole = text.rfind('\n').map_or(0, |end| end + 1);
        let mut lines = text[..whole].lines();
        let first = lines.next();
        if first.is_some_and(|first| first != head) {
            let why = format!("{} is of another comparison", path.display());
            return Err(io::Error::new(io::ErrorKind::InvalidData, why));
        }
        let done = lines.filter_map(Counts::read).collect();
        let mut file = OpenOptions::new().create(true).append(true).open(&path)?;
        file.set_len(whole as u64)?;
        if first.is_none() {
            file.write_all((head + "\n").as_bytes())?;
        }
        Ok(Self { file, path, done })
    }

    pub fn has(&self, (task, round, side): (usize, usize, usize)) -> bool {
        let at = |c: &Counts| (c.task, c.round, c.side) == (task, round, side);
        self.done.iter().any(at)
    }

    pub fn add(&mut self, counts: Counts) -> io::Result<()> {
        self.file
            .write_all(format!("{}\n", counts.line()).as_bytes())?;
        self.done.push(counts);
        Ok(())
    }
}

/// FNV-1a, to tell texts and files apart.
pub fn digest(bytes: &[u8]) -> u64 {
    let step = |h: u64, b: &u8| (h ^ u64::from(*b)).wrapping_mul(0x100_0000_01b3);
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, step)
}

/// Writes a conversation that was not right where it can be read.
pub fn keep(path: &Path, task: &Task, seen: &[Exchange]) -> io::Result<()> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    let mut text = format!("{}\n\nRight: {:?}\n", task.question, task.right);
    for (i, e) in seen.iter().enumerate() {
        let n = i + 1;
        write!(
            text,
            "\n== request {n}\n{}\n\n== answer {n}: status {}\n{}\n",
            e.request, e.status, e.answer
        )
        .expect("a string");
    }
    fs::write(path, text)
}

/// How likely sides that are equal differ by at least as much as `a` against
/// `b` tasks (two-sided sign test).
fn chance(a: usize, b: usize) -> f64 {
    let n = a + b;
    let mut ways = 1.0;
    let mut sum = 0.0;
    for k in 0..=a.min(b) {
        sum += ways;
        ways = ways * (n - k) as f64 / (k + 1) as f64;
    }
    (2.0 * sum / 2f64.powi(n as i32)).min(1.0)
}

/// In how many tasks each of two sides is better, `score` telling how good a
/// conversation was. Only rounds that both sides have count.
fn better(done: &[Counts], score: impl Fn(&Counts) -> f64) -> [usize; 2] {
    let tasks: BTreeSet<usize> = done.iter().map(|c| c.task).collect();
    let mut wins = [0, 0];
    for task in tasks {
        let mut sums = [0.0, 0.0];
        for c in done.iter().filter(|c| c.task == task) {
            let other = |o: &&Counts| (o.task, o.round, o.side) == (task, c.round, 1 - c.side);
            if done.iter().any(|o| other(&o)) {
                sums[c.side] += score(c);
            }
        }
        if sums[0] != sums[1] {
            wins[usize::from(sums[1] > sums[0])] += 1;
        }
    }
    wins
}

/// What the rule says of `wins`.
fn verdict(names: &[String], wins: [usize; 2]) -> String {
    let [a, b] = wins;
    let p = chance(a, b);
    let more = usize::from(b > a);
    let tasks = format!("{a} tasks against {b}, {:.0} % by chance", 100.0 * p);
    if p <= 0.05 {
        format!("**{}** ({tasks})", names[more])
    } else {
        format!("no difference shown ({tasks})")
    }
}

fn median(mut all: Vec<f64>) -> f64 {
    all.sort_by(f64::total_cmp);
    match all.len() {
        0 => 0.0,
        n => (all[(n - 1) / 2] + all[n / 2]) / 2.0,
    }
}

/// The tables of `done`, with the `names` of the sides, the `tasks` and the
/// `limit` of requests of the agent.
pub fn table(done: &[Counts], names: &[String], tasks: &[Task], limit: usize) -> String {
    let of = |side: usize| done.iter().filter(move |c| c.side == side);
    let mut text = format!(
        "| | {} |\n|---|{}\n",
        names.join(" | "),
        "---|".repeat(names.len())
    );
    let mut row = |what: &str, cell: &dyn Fn(usize) -> String| {
        let cells: Vec<_> = (0..names.len()).map(cell).collect();
        writeln!(text, "| {what} | {} |", cells.join(" | ")).expect("a string");
    };
    row("Conversations", &|s| of(s).count().to_string());
    for (end, name) in End::ALL {
        row(name, &|s| {
            of(s).filter(|c| c.end == end).count().to_string()
        });
    }
    let mid = |s: usize, f: &dyn Fn(&Counts) -> f64| median(of(s).map(f).collect());
    row("Seconds, median", &|s| {
        format!("{:.1}", mid(s, &|c| c.seconds[0]))
    });
    row("of them the model", &|s| {
        format!("{:.1}", mid(s, &|c| c.seconds[1]))
    });
    row("Tokens read and written", &|s| {
        let sum = of(s).try_fold((0, 0), |n, c| c.tokens.map(|t| (n.0 + t.0, n.1 + t.1)));
        sum.map_or("not told".into(), |(r, w)| format!("{r} and {w}"))
    });
    row(&format!("Requests, median (limit {limit})"), &|s| {
        format!("{:.1}", mid(s, &|c| c.requests as f64))
    });
    row("Without a tool, right and not", &|s| {
        let right = of(s)
            .filter(|c| c.calls == 0 && c.end == End::Right)
            .count();
        let all = of(s).filter(|c| c.calls == 0).count();
        format!("{right} and {}", all - right)
    });
    let sum = |s: usize, f: fn(&Counts) -> usize| of(s).map(f).sum::<usize>().to_string();
    row("Reviews", &|s| sum(s, |c| c.reviews));
    row("Calls", &|s| sum(s, |c| c.calls));
    row("Repeated calls", &|s| sum(s, |c| c.repeated));
    row("Failures", &|s| sum(s, |c| c.failures));

    if names.len() == 2 {
        let right = |c: &Counts| f64::from(u8::from(c.end == End::Right));
        let even: Vec<_> = done.iter().filter(|c| c.task % 2 == 0).cloned().collect();
        let all = [
            ("Better", better(done, right)),
            ("Better, even tasks alone", better(&even, right)),
            ("Fewer requests", better(done, |c| -(c.requests as f64))),
        ];
        for (what, wins) in all {
            write!(text, "\n{what}: {}.\n", verdict(names, wins)).expect("a string");
        }
    }
    write!(
        text,
        "\n| Task | {} |\n|---|{}\n",
        names.join(" | "),
        "---|".repeat(names.len())
    )
    .expect("a string");
    for task in tasks
        .iter()
        .filter(|t| done.iter().any(|c| c.task == t.number))
    {
        let cell = |s: usize| {
            let right = of(s)
                .filter(|c| c.task == task.number && c.end == End::Right)
                .count();
            format!(
                "{right} of {}",
                of(s).filter(|c| c.task == task.number).count()
            )
        };
        let cells: Vec<_> = (0..names.len()).map(cell).collect();
        writeln!(
            text,
            "| {} {} | {} |",
            task.number,
            task.name,
            cells.join(" | ")
        )
        .expect("a string");
    }
    text
}

#[cfg(test)]
mod tests;
