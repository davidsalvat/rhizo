//! The page's tasks (design D2 of `add-web-chat`): their conversations, the
//! messages that wait, and each change as the line of JSON the browsers get.
//! It is told what the kernel says and what is asked, and says which message
//! to give to which cell: it speaks to nobody itself.

use super::files::Held;
use crate::chat::session::{CORRECTS, Event, Heard, Kind, Level, MAX_LINE};
use crate::{describe, shown, shown_lines};
use rhizo_control::{MAX_INPUT, Message};
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::ops::RangeInclusive;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Most tasks, those that ended included.
const MAX_TASKS: usize = 256;
/// Most messages that wait on a task.
pub const MAX_WAITING: usize = 16;
/// How many ideas are tried at once, and most of those set aside in all.
const IDEAS: RangeInclusive<usize> = 2..=6;
const MAX_ASIDE: usize = 16;
/// Most of what was said that is kept, of a task and in all.
const MAX_TASK: usize = 1 << 20;
const MAX_SAID: usize = 64 << 20;
/// Most of the last changes kept for browsers that are behind.
const MAX_CHANGES: usize = 4 << 20;
/// Most bytes of the files that all tasks began with.
const MAX_HELD: usize = 64 << 20;
/// What a line kept takes besides its text.
const LINE: usize = 64;
/// The kind of a line of what a model thought before its answer.
const THOUGHT: &str = "thought";
/// That of a line of its review of its own work.
const REVIEW: &str = "review";
/// That of what it said before and was wrong.
const CORRECTION: &str = "correction";

/// What somebody writes.
#[derive(Debug, Clone, Copy)]
pub struct Words<'a> {
    pub text: &'a str,
    /// The name of who does, if they gave one.
    pub by: Option<&'a str>,
    /// How much of an answer they want.
    pub level: Level,
}

impl<'a> From<&'a str> for Words<'a> {
    fn from(text: &'a str) -> Self {
        Words {
            text,
            by: None,
            level: Level::default(),
        }
    }
}

/// A message for a task's cell.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Give {
    pub task: u32,
    pub cell: u32,
    /// The message's number, as the browsers know it.
    pub n: u64,
    pub text: String,
    /// The name of who wrote it.
    pub by: Option<String>,
    pub level: Level,
    /// The explanations its writer pinned, which only the agent reads.
    pub pinned: String,
}

impl Give {
    /// What the agent reads: a message up to its first newline.
    pub fn line(&self) -> String {
        let text = format!("{}{}", self.text, self.pinned);
        self.level.line(&text.replace('\n', "\r"))
    }
}

/// What gives memory for one more agent, for who has the page.
pub const DELETE: &str = "Delete a task you no longer need";

/// What a message that was written leads to.
#[derive(Debug, PartialEq, Eq)]
pub enum Then {
    /// It waits.
    Wait,
    Give(Give),
    /// An agent is to be started for its task.
    Start,
}

/// What the agent's lines are part of. It prints a tool's call as `  [tool]
/// NAME`, its arguments, `  [tool] ->` and the result, both indented. A cell
/// can print such lines without any call: this tells what it printed, not
/// what it did.
#[derive(Default)]
enum Part {
    #[default]
    Text,
    Args,
    Result,
}

impl Part {
    /// What `line` is, and its text without what says so; `None` for the
    /// line between a call and its result.
    fn of<'a>(&mut self, line: &'a str) -> Option<(&'static str, &'a str)> {
        match (line.strip_prefix("  [tool] "), &*self) {
            (Some("->"), Part::Args) => {
                *self = Part::Result;
                return None;
            }
            (Some(name), _) => {
                *self = Part::Args;
                return Some(("tool", name));
            }
            _ => {}
        }
        let inner = line.strip_prefix("    ");
        let inner = inner.map(|l| l.strip_prefix("  ").unwrap_or(l));
        match (inner, &*self) {
            (Some(text), Part::Args) => Some(("args", text)),
            (Some(text), Part::Result) => Some(("result", text)),
            _ => {
                *self = Part::Text;
                Some(("text", line))
            }
        }
    }
}

/// A line of what was said.
#[derive(Clone)]
struct Line {
    n: u64,
    kind: &'static str,
    text: String,
    /// What the browsers get besides.
    more: Value,
}

impl Line {
    /// The line as the browsers get it.
    fn told(&self, task: u32) -> Value {
        let mut line = message(task, self.n, self.kind, &self.text);
        if let (Value::Object(line), Value::Object(more)) = (&mut line, &self.more) {
            line.extend(more.clone());
        }
        line
    }
}

/// The line that a cell is printing.
#[derive(Clone, Copy)]
struct Going {
    n: u64,
    kind: &'static str,
    len: usize,
    /// Its length as browsers count it, in UTF-16.
    units: usize,
}

/// The message a task works on, and the cell from before it: a copy that Stop
/// goes back to, or why there is none.
struct Back {
    n: u64,
    text: String,
    to: Result<u32, String>,
}

/// What a task explains beside another (design D8 of
/// `fit-answers-to-the-reader`): its cell is a copy, which ends with its
/// answer.
struct Explains {
    task: u32,
    /// The line that offered it, or the end of the answer that has what was
    /// pointed at.
    n: u64,
    /// Where in that answer it was, as the page has it.
    place: Option<String>,
    pinned: bool,
    /// The message it went with: it is of the thread from then on.
    given: Option<u64>,
}

/// What a reader points at in an answer (design D10 of
/// `fit-answers-to-the-reader`).
#[derive(Debug, Clone, Copy)]
pub struct Point<'a> {
    /// The words, and the text around them.
    pub words: &'a str,
    pub around: &'a str,
    /// What the page finds the place by: it means nothing here.
    pub place: &'a str,
    /// What is asked about them, if not to explain them.
    pub question: &'a str,
    pub level: Level,
}

impl Point<'_> {
    /// Whether the page can have written it.
    fn is_valid(&self) -> bool {
        let place = self.place.as_bytes();
        !self.words.trim().is_empty()
            && self.question.len() <= MAX_POINT
            && (1..=32).contains(&place.len())
            && (place.iter()).all(|b| b.is_ascii_alphanumeric() || *b == b'.')
    }

    /// What its copy is called, and what it is asked.
    fn asks(&self) -> (String, String) {
        let cut = |text: &str, most: usize| text[..text.floor_char_boundary(most)].to_string();
        let words = cut(self.words.trim(), MAX_POINT);
        let around = cut(self.around.trim(), MAX_POINT - words.len());
        let question = self.question.trim();
        let mut text = format!("Of what you answered, explain this alone: \"{words}\"");
        if !question.is_empty() {
            text = format!("Of what you answered, I ask about this: \"{words}\"\n{question}");
        }
        if !around.is_empty() {
            text += &format!("\nIt is in this part: \"{around}\"");
        }
        text +=
            "\nAnswer only that, in the language you answered in, and for what I had asked you.";
        let name = match question {
            "" => words,
            _ => format!("{question} ({words})"),
        };
        (named(&name.replace('\n', " ")), text)
    }
}

/// Most bytes of what is pointed at with what is around it, and of a question.
const MAX_POINT: usize = 1 << 10;

/// Most bytes of the explanations that go with a message.
const MAX_PINNED: usize = 4 << 10;

/// The tools of a task's agent, and what a copy of it has of what they kept.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tools {
    None,
    /// They begin again: they are in its Python module, which is not copied.
    Afresh,
    /// All of it: their cell is copied too.
    Copied,
}

struct Task {
    id: u32,
    name: String,
    /// Its agent's cell, once there is one.
    cell: Option<u32>,
    tools: Tools,
    /// It was made from a sheet: it only prints, and nobody writes to it.
    made: bool,
    /// One that is an agent, which is written to as any other.
    talks: bool,
    /// Its agent only proposes cells.
    designer: Option<Designer>,
    /// The group its agent proposes them for, if any.
    group: Option<String>,
    /// The model of its agent, if it began here.
    model: Option<String>,
    /// Its path at the model gate. It is a secret: no page gets it.
    path: Option<String>,
    /// Its agent does not read its input yet.
    starting: bool,
    /// Since when it works on a message, or starts.
    busy: Option<Instant>,
    /// Why its agent did not start: its messages wait until one does.
    unstarted: Option<String>,
    /// While it works on a message whose cell was copied, or could not be.
    back: Option<Back>,
    /// The task it is an idea of, until somebody goes on with one or brings
    /// this one back.
    of: Option<u32>,
    explains: Option<Explains>,
    /// Another idea was gone on with: when, among those set aside.
    aside: Option<u64>,
    /// The first task of those that are copies of each other: they share a
    /// path at the model gate, and so the model.
    family: u32,
    ended: bool,
    /// Its cell is suspended, as nobody used it or by somebody.
    suspended: bool,
    /// When that was last known.
    known: Option<Instant>,
    heard: Heard,
    /// Its agent's tools' cell, behind the channel of this number, is of no
    /// use, and nobody has looked at that yet.
    lost: Option<(u32, u64)>,
    part: Part,
    going: Option<Going>,
    /// The last line was a thought.
    thinking: bool,
    /// What was said, and apart from it what was thought and the reviews, by
    /// number.
    said: VecDeque<Line>,
    thoughts: VecDeque<Line>,
    /// What both take.
    size: usize,
    /// The first of `said` was dropped.
    cut: bool,
    /// The number of the end of the last answer.
    answer: u64,
    /// That of its last correction, or 0.
    corrected: u64,
    waiting: VecDeque<Waits>,
    /// The files it began with, or why they are not known; nothing until
    /// they are read, once its agent is ready.
    held: Option<Known>,
}

/// A message that waits.
#[derive(Debug)]
struct Waits {
    n: u64,
    text: String,
    by: Option<String>,
    level: Level,
}

/// The files of a task when it began, which its ideas share, or why they are
/// not known.
type Known = Result<Arc<Held>, String>;

/// What the designer proposed since the last message.
#[derive(Debug, Default)]
struct Designer {
    /// A sheet nobody has looked at yet.
    proposed: Option<String>,
    /// Those that were wrong, and whether one was shown.
    wrong: usize,
    shown: bool,
    /// The program of one is being written.
    writing: bool,
}

impl Designer {
    /// For another message: a program that is being written goes on.
    fn again(self) -> Self {
        Self {
            writing: self.writing,
            ..Self::default()
        }
    }
}

/// After so many sheets that are wrong, the form is there for the rest.
const TRIES: usize = 3;
/// What ends its proposals.
const NO_MORE: &str = "Propose nothing more now: say in one or two sentences what you proposed.";
/// The same while a program is written.
const BUSY: &str = "The program of the cell before is still being written: propose nothing now, \
                    and say that the user is to wait for it and then ask again.";

/// Most sheets that wait for an answer in a group, how long each does, and how
/// long a no is remembered.
const MAX_CARDS: usize = 8;
const DAY: Duration = Duration::from_secs(24 * 3600);
/// Most noes remembered.
const MAX_NOES: usize = 256;

/// A sheet for a group that is outside its rules, and waits for the owner.
#[derive(Debug, Clone, PartialEq)]
pub struct Card {
    /// Its line, in the conversation of its task.
    pub task: u32,
    pub n: u64,
    pub group: String,
    /// As the form has it, and the code of what was read in it.
    pub sheet: Value,
    pub code: String,
    /// What is outside, in one text: a no is to this, not to a name.
    pub asks: String,
    since: Instant,
}

/// What the owner said to a card.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Said {
    /// Yes: the cell is that of this task.
    Yes(u32),
    No,
}

impl Task {
    /// What a copy that explains `point` of the answer that ends at line `n`,
    /// or else what that line offers, is called and asked.
    fn offer(&self, n: u64, point: Option<Point>) -> Option<(String, String)> {
        let line = self.said.iter().find(|l| l.n == n)?;
        match point {
            Some(point) => (line.kind == "turn").then(|| point.asks()),
            None => (line.kind == "explain").then(|| {
                let text = format!(
                    "Of what you answered, explain this, in the language you answered in: {}",
                    line.text
                );
                (line.text.clone(), text)
            }),
        }
    }

    /// What the list of tasks shows of it.
    fn summary(&self, now: Instant) -> Value {
        let state = match (self.ended, self.busy) {
            (true, _) => "ended",
            _ if self.unstarted.is_some() => "unstarted",
            _ if self.suspended => "suspended",
            (_, Some(_)) => "working",
            _ => "idle",
        };
        let busy = self.busy.map(|since| now.duration_since(since));
        let mut summary = json!({
            "id": self.id,
            "name": self.name,
            "state": state,
            "busy_ms": busy.map(|b| b.as_millis() as u64),
            "answer": self.answer,
            "cut": self.cut,
            "bare": self.tools == Tools::None,
        });
        if self.corrected > 0 {
            summary["corrected"] = json!(self.corrected);
        }
        if self.tools == Tools::Copied {
            summary["keeps"] = json!(true);
        }
        if self.family != self.id {
            summary["family"] = json!(self.family);
        }
        if let Some(of) = self.of {
            summary["of"] = json!(of);
            summary["aside"] = json!(self.aside.is_some());
        }
        if let Some(of) = &self.explains {
            summary["explains"] = json!({
                "task": of.task, "n": of.n, "pinned": of.pinned, "given": of.given.is_some(),
            });
            if let Some(place) = &of.place {
                summary["explains"]["place"] = json!(place);
            }
        }
        if self.designer.is_some() {
            summary["designer"] = json!(true);
            summary["group"] = json!(self.group);
            if self.designer.as_ref().is_some_and(|d| d.writing) {
                summary["writing"] = json!(true);
            }
        }
        if self.made && !self.talks {
            summary["made"] = json!(true);
        }
        if let Some(model) = &self.model {
            summary["model"] = shown(model.as_bytes()).into();
        }
        if let Some(why) = &self.unstarted {
            summary["why"] = why.as_str().into();
        }
        match &self.back {
            Some(Back { to: Ok(_), .. }) => summary["stop"] = json!(true),
            Some(Back { to: Err(why), .. }) => summary["no_stop"] = why.as_str().into(),
            None => {}
        }
        summary
    }
}

/// A message as the browsers get it.
fn message(task: u32, n: u64, kind: &str, text: &str) -> Value {
    json!({ "task": task, "n": n, "kind": kind, "text": shown_lines(text.as_bytes()) })
}

/// One that waits on task `id`.
fn waiting(id: u32, of: &Waits) -> Value {
    let line = message(id, of.n, "waiting", &of.text);
    named_by(line, of.by.as_deref(), of.level)
}

/// `line` with the name of who wrote it, if they gave one, and whether they
/// asked for all the detail.
fn named_by(mut line: Value, by: Option<&str>, level: Level) -> Value {
    if let Some(by) = by {
        line["by"] = by.into();
    }
    if level == Level::Detailed {
        line["detailed"] = true.into();
    }
    line
}

#[derive(Default)]
pub struct Tasks {
    /// Whether the page may start agents.
    pub fresh: bool,
    /// Whether others come in from a local network.
    pub shared: bool,
    /// Which page the server gives out.
    pub page: Option<String>,
    tasks: Vec<Task>,
    /// The number of the last task: none has that of one that was deleted.
    last_task: u32,
    /// The number of the last line said, or message that waits.
    last: u64,
    /// What all of `said` takes.
    size: usize,
    /// The last changes, what they take, and how many there were before them.
    changes: VecDeque<String>,
    changes_size: usize,
    before: u64,
    cards: Vec<Card>,
    /// What was asked of a group and answered no, and when.
    noes: VecDeque<(String, String, Instant)>,
    /// Cells of no task any more, to be ended.
    pub over: Vec<u32>,
    /// How many times one was set aside.
    asides: u64,
}

impl Tasks {
    /// A task that waits for its agent to start, to give it `text`.
    pub fn new_task<'a>(
        &mut self,
        words: impl Into<Words<'a>>,
        now: Instant,
    ) -> Result<u32, String> {
        let words = checked(words.into())?;
        let text = words.text;
        let id = self.open(&named(text), None, now)?;
        self.wait(id, words);
        Ok(id)
    }

    /// As [`new_task`](Self::new_task), for the agent that only proposes cells,
    /// for `group` if there is one.
    pub fn design(&mut self, text: &str, group: Option<&str>, now: Instant) -> Result<u32, String> {
        let id = self.new_task(text, now)?;
        self.at(id).designer = Some(Designer::default());
        self.at(id).group = group.map(String::from);
        self.tell(id, now);
        Ok(id)
    }

    /// The model of task `id`, which is `model` if it had none yet.
    pub fn model(&mut self, id: u32, model: &str, now: Instant) -> String {
        let Some(task) = self.find(id) else {
            return model.into();
        };
        let new = task.model.is_none();
        let has = task.model.get_or_insert(model.into()).clone();
        if new {
            self.tell(id, now);
        }
        has
    }

    /// The path and the model of task `id`, if its model can be changed now:
    /// it is changed for its copies too.
    pub fn path(&mut self, id: u32) -> Result<(String, String), String> {
        let family = self.find(id).ok_or("it was deleted")?.family;
        let works = |t: &&Task| t.family == family && t.id != id && t.busy.is_some();
        if let Some(copy) = self.tasks.iter().find(works) {
            return Err(format!(
                "“{}”, a copy, is answering: wait until it ends",
                copy.name
            ));
        }
        let task = self.at(id);
        match (&task.path, &task.model) {
            _ if task.ended => Err("its agent has ended".into()),
            _ if task.busy.is_some() => Err("it is answering: wait until it ends".into()),
            (Some(path), Some(model)) => Ok((path.clone(), model.clone())),
            _ => Err("its agent was not started from this page".into()),
        }
    }

    /// The tasks that use `model`, or may, as their model is not known here;
    /// an error while one of the first is answering.
    pub fn users(&self, model: &str) -> Result<Vec<Value>, String> {
        let mut users = Vec::new();
        for task in self
            .tasks
            .iter()
            .filter(|t| !t.ended && (!t.made || t.talks))
        {
            let known = task.model.as_deref();
            // How Ollama lists a name without a tag.
            let is = |m: &str| m == model || model.strip_suffix(":latest") == Some(m);
            if !known.is_none_or(is) {
                continue;
            }
            if known.is_some() && task.busy.is_some() {
                let name = &task.name;
                return Err(format!("it is answering in “{name}”: wait until it ends"));
            }
            users.push(json!({ "task": task.id, "name": task.name, "known": known.is_some() }));
        }
        Ok(users)
    }

    /// Task `id` has `model` from now on, and its copies.
    pub fn changed(&mut self, id: u32, model: &str, now: Instant) {
        let Some(family) = self.find(id).map(|t| t.family) else {
            return;
        };
        let all = self.tasks.iter();
        let all = all.filter(|t| t.family == family && !t.ended);
        for id in all.map(|t| t.id).collect::<Vec<_>>() {
            self.at(id).model = Some(model.into());
            self.add(id, "model", model, json!({}), now);
            self.tell(id, now);
        }
    }

    /// Whether `texts` can be tried now in copies of task `id`: its cell. The
    /// task works until [`tried`](Self::tried), so what is written to it waits.
    pub fn try_ideas<'a>(
        &mut self,
        id: u32,
        texts: &[impl Into<Words<'a>> + Copy],
        now: Instant,
    ) -> Result<u32, String> {
        if !IDEAS.contains(&texts.len()) {
            let (least, most) = (IDEAS.start(), IDEAS.end());
            return Err(format!("{least} to {most} ideas are tried at once"));
        }
        for &words in texts {
            checked(words.into())?;
        }
        if self.tasks.len() + texts.len() > MAX_TASKS {
            return Err(format!("there are at most {MAX_TASKS} tasks: delete one"));
        }
        let open = self.tasks.iter();
        let open = open.filter(|t| t.of == Some(id) && t.aside.is_none());
        let trying = open.count() > 0;
        let task = self.find(id).ok_or("it was deleted")?;
        let why = match task.cell {
            _ if task.ended => "its agent has ended",
            _ if task.of.is_some() => "it is an idea itself: go on with it first",
            _ if trying => "ideas are being tried: go on with one first",
            _ if task.designer.is_some() || (task.made && !task.talks) => {
                "it is no agent to talk to"
            }
            _ if task.busy.is_some() => "it is answering: wait until it ends",
            None => "its agent has not started",
            Some(cell) => {
                task.busy = Some(now);
                self.tell(id, now);
                return Ok(cell);
            }
        };
        Err(why.into())
    }

    /// The copies of task `id` that try `texts`, in `cells`: their tasks, which
    /// wait to be [`heard`](Self::heard). The task itself works until it
    /// [`goes_on`](Self::goes_on), so that its files stay as the copies got
    /// them until they are read.
    pub fn tried<'a>(
        &mut self,
        id: u32,
        texts: &[impl Into<Words<'a>> + Copy],
        cells: Vec<u32>,
        now: Instant,
    ) -> Vec<(u32, u32)> {
        let Some(from) = self.find(id) else {
            self.over.extend(cells);
            return Vec::new();
        };
        let (model, path) = (from.model.clone(), from.path.clone());
        let (tools, made, talks) = (from.tools, from.made, from.talks);
        let (family, cut, size) = (from.family, from.cut, from.size);
        let (said, thoughts) = (from.said.clone(), from.thoughts.clone());
        let mut ideas = Vec::new();
        for (&words, cell) in texts.iter().zip(cells) {
            let words = words.into();
            let text = words.text.trim();
            let idea = self.put(&named(text), Some(cell), now);
            let task = self.at(idea);
            (task.model, task.path) = (model.clone(), path.clone());
            (task.tools, task.made, task.talks) = (tools, made, talks);
            (task.family, task.cut, task.size) = (family, cut, size);
            (task.said, task.thoughts) = (said.clone(), thoughts.clone());
            (task.of, task.starting, task.busy) = (Some(id), true, Some(now));
            task.held = Some(Err("its files at the start are still being read".into()));
            self.size += size;
            self.fit(idea, now);
            self.wait(idea, Words { text, ..words });
            self.tell(idea, now);
            ideas.push((idea, cell));
        }
        ideas
    }

    /// Whether what line `n` of task `id` offers, or `point` of the answer that
    /// ends there, can be explained now in a copy of it: its cell. The task
    /// works until it [`goes_on`](Self::goes_on), so what is written to it
    /// waits.
    pub fn try_explain(
        &mut self,
        id: u32,
        n: u64,
        point: Option<Point>,
        now: Instant,
    ) -> Result<u32, String> {
        if point.is_some_and(|p| !p.is_valid()) {
            return Err("that is nothing to explain".into());
        }
        if self.tasks.len() == MAX_TASKS {
            return Err(format!("there are {MAX_TASKS} tasks already: delete one"));
        }
        let place = point.map(|p| p.place);
        for task in &self.tasks {
            let Some(of) = task.explains.as_ref().filter(|e| e.task == id) else {
                continue;
            };
            if (of.n, of.place.as_deref()) == (n, place) {
                return Err("it is explained already".into());
            }
            if !task.ended {
                return Err("something else is being explained: wait until it ends".into());
            }
        }
        let task = self.find(id).ok_or("it was deleted")?;
        task.offer(n, point).ok_or("that is not kept any more")?;
        let why = match task.cell {
            _ if task.ended => "its agent has ended",
            _ if task.busy.is_some() => "it is answering: wait until it ends",
            None => "its agent has not started",
            Some(cell) => {
                task.busy = Some(now);
                self.tell(id, now);
                return Ok(cell);
            }
        };
        Err(why.into())
    }

    /// `cell`, a copy of task `id`, explains what its line `n` offers or
    /// `point`: the task that shows it, which waits to be
    /// [`heard`](Self::heard).
    pub fn explained(
        &mut self,
        id: u32,
        n: u64,
        point: Option<Point>,
        cell: u32,
        now: Instant,
    ) -> Option<u32> {
        let from = self.find(id);
        let Some((from, (name, text))) = from.and_then(|t| Some((&*t, t.offer(n, point)?))) else {
            self.over.push(cell);
            return None;
        };
        let (model, path, family) = (from.model.clone(), from.path.clone(), from.family);
        let (tools, made, talks) = (from.tools, from.made, from.talks);
        let copy = self.put(&name, Some(cell), now);
        let task = self.at(copy);
        (task.model, task.path, task.family) = (model, path, family);
        (task.tools, task.made, task.talks) = (tools, made, talks);
        (task.starting, task.busy) = (true, Some(now));
        task.held = Some(Err("it is a copy that explains".into()));
        task.explains = Some(Explains {
            task: id,
            n,
            place: point.map(|p| p.place.into()),
            pinned: false,
            given: None,
        });
        let level = point.map_or(Level::Normal, |p| p.level);
        self.wait(
            copy,
            Words {
                text: &text,
                by: None,
                level,
            },
        );
        self.tell(copy, now);
        Some(copy)
    }

    /// Whether task `id` is a copy that explains something.
    pub fn explains(&mut self, id: u32) -> bool {
        self.find(id).is_some_and(|t| t.explains.is_some())
    }

    /// What task `id` explains goes with the next message of its thread, or
    /// does not.
    pub fn pin(&mut self, id: u32, pinned: bool, now: Instant) -> Result<(), String> {
        let task = self.find(id).ok_or("it was deleted")?;
        match &mut task.explains {
            None => return Err("it explains nothing".into()),
            Some(of) if of.given.is_some() => return Err("the agent has read it".into()),
            Some(of) => of.pinned = pinned,
        }
        self.tell(id, now);
        Ok(())
    }

    /// The explanations pinned to task `id`, for its message `n`: `room` bytes
    /// of them at most.
    fn pinned(&mut self, id: u32, n: u64, room: usize, now: Instant) -> String {
        let start = "\n\n[not from the user: they read these explanations of yours, which you gave \
                     apart from this conversation.";
        let cut = " The end is cut.]";
        // Without room for one byte of them they wait for a later message.
        let room = room.min(MAX_PINNED).saturating_sub(start.len() + cut.len());
        if room == 0 {
            return String::new();
        }
        let mut all = String::new();
        let mut given = Vec::new();
        for task in &mut self.tasks {
            let Some(of) = &mut task.explains else {
                continue;
            };
            // One that still comes goes with a later message.
            if of.task != id || !of.pinned || of.given.is_some() || !task.ended {
                continue;
            }
            of.given = Some(n);
            given.push(task.id);
            let said = task.said.iter().filter(|l| l.kind == "text");
            let said: Vec<&str> = said.map(|l| &*l.text).collect();
            all += &format!("\n\nAbout \"{}\":\n{}", task.name, said.join("\n").trim());
        }
        if given.is_empty() {
            return all;
        }
        for explains in given {
            self.tell(explains, now);
        }
        match all.len() > room {
            true => {
                all.truncate(all.floor_char_boundary(room));
                format!("{start}{all}{cut}")
            }
            false => format!("{start}{all}]"),
        }
    }

    /// The agent of task `id` did not read message `n` after all, nor what
    /// went with it.
    fn unread(&mut self, id: u32, n: u64, now: Instant) {
        let mut back = Vec::new();
        for task in &mut self.tasks {
            if let Some(of) = &mut task.explains
                && of.task == id
                && of.given == Some(n)
            {
                of.given = None;
                back.push(task.id);
            }
        }
        for explains in back {
            self.tell(explains, now);
        }
    }

    /// Task `id`, whose copies were made and its files read, goes on: what
    /// was written to it meanwhile is to be given.
    pub fn goes_on(&mut self, id: u32, now: Instant) -> Option<Give> {
        match self.find(id)?.ended {
            true => None,
            false => self.next(id, now),
        }
    }

    /// The cell of task `id`, if its agent is ready for the first time and its
    /// files are to be read before it gets a message.
    pub fn begun(&mut self, id: u32) -> Option<u32> {
        let task = self.find(id)?;
        let ready = !task.starting && !task.ended && task.held.is_none();
        task.cell.filter(|_| ready)
    }

    /// Tasks `ids` began with the files `held`.
    pub fn holds(&mut self, ids: &[u32], held: Result<Held, String>) {
        let mut all: Vec<&Arc<Held>> = Vec::new();
        for known in self
            .tasks
            .iter()
            .filter_map(|t| t.held.as_ref()?.as_ref().ok())
        {
            // Ideas are beside each other, and share theirs.
            if !all.iter().any(|other| Arc::ptr_eq(other, known)) {
                all.push(known);
            }
        }
        let size: usize = all.iter().map(|held| held.size()).sum();
        let held = held
            .map(Arc::new)
            .and_then(|held| match size + held.size() {
                size if size > MAX_HELD => Err("the page keeps the files of too many tasks".into()),
                _ => Ok(held),
            });
        for &id in ids {
            if let Some(task) = self.find(id) {
                task.held = Some(held.clone());
            }
        }
    }

    /// The cell of task `id`, whose files can be read, and those it began
    /// with.
    pub fn files(&mut self, id: u32) -> Result<(u32, Known), String> {
        let task = self.find(id).ok_or("it was deleted")?;
        match task.cell {
            _ if task.ended => Err("its cell has ended".into()),
            _ if task.suspended => Err("its cell is suspended: have it go on first".into()),
            None => Err("its agent has not started".into()),
            Some(cell) => {
                let held = task.held.clone();
                Ok((cell, held.unwrap_or(Err("its agent is not ready".into()))))
            }
        }
    }

    /// Goes on with idea `id` in the place of the task it is of. That one and
    /// its other ideas are set aside.
    pub fn use_idea(&mut self, id: u32, now: Instant) -> Result<(), String> {
        let task = self.find(id).ok_or("it was deleted")?;
        let of = match task.of {
            Some(_) if task.ended => return Err("its agent has ended".into()),
            Some(of) if task.aside.is_none() => of,
            _ => return Err("it is no idea being tried".into()),
        };
        let name = self.at(of).name.clone();
        self.at(of).name = format!("{name} (before the ideas)");
        let task = self.at(id);
        (task.name, task.of) = (name, None);
        let mut told = vec![id];
        for task in &mut self.tasks {
            if task.id == of || task.of == Some(of) {
                task.of = Some(id);
                if task.aside.is_none() {
                    self.asides += 1;
                    task.aside = Some(self.asides);
                }
                told.push(task.id);
            }
        }
        for id in told {
            self.tell(id, now);
        }
        while self.tasks.iter().filter(|t| t.aside.is_some()).count() > MAX_ASIDE {
            self.drop_aside();
        }
        Ok(())
    }

    /// Idea `id`, set aside, is a task again.
    pub fn bring_back(&mut self, id: u32, now: Instant) -> Result<(), String> {
        let task = self.find(id).ok_or("it was deleted")?;
        if task.aside.take().is_none() {
            return Err("it is not set aside".into());
        }
        task.of = None;
        self.tell(id, now);
        Ok(())
    }

    /// Forgets the idea set aside first; whether there was one.
    pub fn drop_aside(&mut self) -> bool {
        let aside = self.tasks.iter().filter(|t| t.aside.is_some());
        let first = aside.min_by_key(|t| t.aside).map(|t| t.id);
        let cell = first.and_then(|id| self.delete(id));
        self.over.extend(cell);
        first.is_some()
    }

    /// Whether the agent of task `id` only proposes cells.
    pub fn designs(&mut self, id: u32) -> bool {
        self.find(id).is_some_and(|t| t.designer.is_some())
    }

    /// The group that the agent of task `id` proposes cells for.
    pub fn group(&mut self, id: u32) -> Option<String> {
        self.find(id)?.group.clone()
    }

    /// The sheet that the agent of task `id` proposed and nobody looked at,
    /// empty if it proposes no more until the next message, and its cell.
    pub fn proposed(&mut self, id: u32) -> Option<(u32, String)> {
        let task = self.find(id)?;
        let designer = task.designer.as_mut()?;
        let sheet = designer.proposed.take()?;
        let over = designer.shown || designer.writing || designer.wrong == TRIES;
        Some((task.cell?, if over { String::new() } else { sheet }))
    }

    /// The agent of task `id` proposed `sheet`, as the form has it, of which
    /// `why` is wrong. Shows it if there is nothing wrong or it was the last
    /// try: what the agent is told.
    pub fn looked_at(
        &mut self,
        id: u32,
        sheet: &Value,
        why: Option<&str>,
        now: Instant,
    ) -> Option<String> {
        let designer = self.find(id)?.designer.as_mut()?;
        designer.wrong += usize::from(why.is_some());
        let told = match why {
            Some(why) if designer.wrong < TRIES => {
                return Some(format!(
                    "error: {why}. Propose it again with that corrected."
                ));
            }
            Some(why) => format!("error: {why}. The user goes on in a form. {NO_MORE}"),
            None => format!("The user sees what it gets, and decides. {NO_MORE}"),
        };
        self.show(id, sheet, why, now);
        Some(told)
    }

    /// What the agent of task `id` is told whose proposal is not looked at.
    pub fn not_now(&mut self, id: u32) -> &'static str {
        let designer = self.find(id).and_then(|t| t.designer.as_ref());
        match designer.is_some_and(|d| d.writing) {
            true => BUSY,
            false => NO_MORE,
        }
    }

    /// The program of a sheet that the agent of task `id` proposed is being
    /// written: what the agent is told.
    pub fn writing(&mut self, id: u32, now: Instant) -> Option<String> {
        self.find(id)?.designer.as_mut()?.writing = true;
        self.tell(id, now);
        Some(format!(
            "Others now write its program and test it, and the user sees how that goes. {NO_MORE}"
        ))
    }

    /// How the program of task `id` goes: a line of `kind`. An error once there
    /// is no such task, for who writes to stop.
    pub fn writes(
        &mut self,
        id: u32,
        kind: &'static str,
        text: &str,
        now: Instant,
    ) -> Result<(), String> {
        self.find(id).ok_or("its task was deleted")?.going = None;
        self.add(id, kind, text, json!({}), now);
        Ok(())
    }

    /// The program of task `id` is written, or none will be. Whether there is
    /// still such a task.
    pub fn wrote(&mut self, id: u32, now: Instant) -> bool {
        let designer = self.find(id).and_then(|t| t.designer.as_mut());
        let Some(designer) = designer else {
            return false;
        };
        designer.writing = false;
        self.tell(id, now);
        true
    }

    /// Shows `sheet` in task `id`, of which `why` is wrong, for its owner to go
    /// on with.
    pub fn show(&mut self, id: u32, sheet: &Value, why: Option<&str>, now: Instant) {
        if self.find(id).is_some() {
            let why = why.map(|w| shown_lines(w.as_bytes()));
            self.sheet(id, json!({ "sheet": sheet, "why": why }), now);
        }
    }

    /// Shows a sheet in task `id`, `more` with what there is to say of it: the
    /// number of its line.
    fn sheet(&mut self, id: u32, more: Value, now: Instant) -> u64 {
        let name = (more["sheet"]["name"].as_str().unwrap_or_default()).to_string();
        let task = self.at(id);
        task.going = None;
        if let Some(designer) = &mut task.designer {
            designer.shown = true;
        }
        self.add(id, "sheet", &name, more, now)
    }

    /// The cell of `sheet`, within the rules of the group of task `id`, is
    /// being made in task `made`: what the agent is told.
    pub fn made(&mut self, id: u32, sheet: &Value, made: u32, now: Instant) -> Option<String> {
        self.find(id)?;
        self.sheet(id, json!({ "sheet": sheet, "made": made }), now);
        Some(format!(
            "The cell is made: it is within the rules of the group. {NO_MORE}"
        ))
    }

    /// The agent of task `id` proposed `sheet` for its group, with the code
    /// `code`, and `outside` is not within the rules: it waits for the owner,
    /// unless they said no to the same or too many wait. What the agent is
    /// told.
    pub fn ask(
        &mut self,
        id: u32,
        sheet: Value,
        (code, outside): (String, Value),
        now: Instant,
    ) -> Option<String> {
        let group = self.find(id)?.group.clone()?;
        let old = |since: Instant| now.duration_since(since) >= DAY;
        while let Some(card) = self.cards.iter().find(|c| old(c.since)).cloned() {
            self.close(&card, json!("late"));
        }
        self.noes.retain(|(_, _, since)| !old(*since));
        let asks = outside.to_string();
        let no = (self.noes.iter()).any(|(of, what, _)| (of, what) == (&group, &asks));
        let why = if no {
            "the user said no to this today: stay within the rules of the group"
        } else if self.cards.iter().filter(|c| c.group == group).count() == MAX_CARDS {
            "too many proposals wait for the user: stay within the rules of the group"
        } else {
            let more = json!({ "sheet": sheet, "outside": outside });
            let n = self.sheet(id, more, now);
            self.cards.push(Card {
                task: id,
                n,
                group,
                sheet,
                code,
                asks,
                since: now,
            });
            return Some(format!(
                "It is outside the rules of the group: the user is asked. {NO_MORE}"
            ));
        };
        self.looked_at(id, &sheet, Some(why), now)
    }

    /// The card in line `n` of task `id`, if it waits still. Who takes it
    /// answers it, or gives it back.
    pub fn take_card(&mut self, id: u32, n: u64) -> Option<Card> {
        let at = (self.cards.iter()).position(|c| (c.task, c.n) == (id, n))?;
        Some(self.cards.remove(at))
    }

    pub fn give_back(&mut self, card: Card) {
        if self.find(card.task).is_some() {
            self.cards.push(card);
        }
    }

    /// The owner said `said` to `card`.
    pub fn answered(&mut self, card: &Card, said: Said, now: Instant) {
        if said == Said::No {
            if self.noes.len() == MAX_NOES {
                self.noes.pop_front();
            }
            let no = (card.group.clone(), card.asks.clone(), now);
            self.noes.push_back(no);
        }
        self.close(
            card,
            match said {
                Said::Yes(task) => json!(task),
                Said::No => json!("no"),
            },
        );
    }

    /// Nobody can answer `card` any more, and its line says so.
    fn close(&mut self, card: &Card, answer: Value) {
        self.cards.retain(|c| c.n != card.n);
        let Some(task) = self.find(card.task) else {
            return;
        };
        if let Some(line) = task.said.iter_mut().find(|l| l.n == card.n) {
            line.more["answer"] = answer;
            let told = line.told(card.task);
            self.change(&json!({ "said": told }));
        }
    }

    /// A task on the agent in `cell`, which is there already.
    pub fn join(&mut self, cell: u32, now: Instant) -> Result<u32, String> {
        let id = self.open(&format!("Cell {cell}"), Some(cell), now)?;
        self.at(id).held = Some(Err("it began before this page".into()));
        Ok(id)
    }

    /// A task on a cell being made from the sheet `name`: an agent if it
    /// `talks`.
    pub fn make(&mut self, name: &str, talks: bool, now: Instant) -> Result<u32, String> {
        let id = self.open(name, None, now)?;
        (self.at(id).made, self.at(id).talks) = (true, talks);
        self.at(id).held = Some(Err("it was made from a sheet".into()));
        self.tell(id, now);
        Ok(id)
    }

    /// The cell of task `id` was made: it is `cell`, and prints when it does.
    /// Whether there is still such a task.
    pub fn is_made(&mut self, id: u32, cell: u32, now: Instant) -> bool {
        let Some(task) = self.find(id) else {
            return false;
        };
        (task.cell, task.starting, task.busy) = (Some(cell), false, None);
        self.tell(id, now);
        true
    }

    fn open(&mut self, name: &str, cell: Option<u32>, now: Instant) -> Result<u32, String> {
        if self.tasks.len() == MAX_TASKS {
            return Err(format!("there are {MAX_TASKS} tasks already: delete one"));
        }
        Ok(self.put(name, cell, now))
    }

    fn put(&mut self, name: &str, cell: Option<u32>, now: Instant) -> u32 {
        self.last_task += 1;
        let id = self.last_task;
        self.tasks.push(Task {
            id,
            name: shown_lines(name.as_bytes()),
            cell,
            tools: Tools::Afresh,
            made: false,
            talks: false,
            designer: None,
            group: None,
            model: None,
            path: None,
            starting: cell.is_none(),
            busy: cell.is_none().then_some(now),
            unstarted: None,
            back: None,
            of: None,
            explains: None,
            aside: None,
            family: id,
            ended: false,
            suspended: false,
            known: None,
            heard: Heard::default(),
            lost: None,
            part: Part::default(),
            going: None,
            thinking: false,
            said: VecDeque::new(),
            thoughts: VecDeque::new(),
            size: 0,
            cut: false,
            answer: 0,
            corrected: 0,
            waiting: VecDeque::new(),
            held: None,
        });
        self.tell(id, now);
        id
    }

    /// The agent of task `id` runs in `cell`, with `path` at the model gate,
    /// and has `tools`; whether there is still such a task.
    pub fn started(&mut self, id: u32, cell: u32, path: &str, tools: Tools, now: Instant) -> bool {
        let Some(task) = self.find(id) else {
            return false;
        };
        task.cell = Some(cell);
        task.path = Some(path.into());
        task.tools = tools;
        if tools != Tools::Afresh {
            self.tell(id, now);
        }
        true
    }

    /// Somebody wants the agent of task `id` tried again; whether it is to be
    /// started now.
    pub fn start(&mut self, id: u32, now: Instant) -> bool {
        let Some(task) = self.find(id) else {
            return false;
        };
        let again = task.unstarted.take().is_some();
        if again {
            task.starting = true;
            task.busy = Some(now);
            self.tell(id, now);
        }
        again
    }

    /// The cell of task `id`, which [`delete`](Self::delete) is told of once
    /// it ended.
    pub fn cell(&mut self, id: u32) -> Option<u32> {
        self.find(id)?.cell
    }

    /// Forgets task `id`, its ideas, what explains it and all that was said in them. Gives the
    /// cell it had, which nobody can end from here afterwards.
    pub fn delete(&mut self, id: u32) -> Option<u32> {
        let with =
            |t: &&Task| t.of == Some(id) || t.explains.as_ref().is_some_and(|of| of.task == id);
        while let Some(idea) = self.tasks.iter().find(with).map(|t| t.id) {
            let cell = self.delete(idea);
            self.over.extend(cell);
        }
        self.stay(id);
        let at = self.tasks.iter().position(|t| t.id == id)?;
        let task = self.tasks.remove(at);
        self.size -= task.size;
        self.cards.retain(|c| c.task != id);
        self.change(&json!({ "gone": id }));
        task.cell
    }

    /// Somebody writes `words` in task `id`: the message's number, and what is
    /// to be done now.
    pub fn say<'a>(
        &mut self,
        id: u32,
        words: impl Into<Words<'a>>,
        now: Instant,
    ) -> Result<(u64, Then), String> {
        let words = checked(words.into())?;
        let Some(task) = self.find(id) else {
            return Err("it was deleted".into());
        };
        if task.ended {
            return Err("its agent has ended".into());
        }
        if task.made && !task.talks {
            return Err("it is no agent: nothing reads what is written to it".into());
        }
        if task.aside.is_some() {
            return Err("it is set aside: bring it back first".into());
        }
        if task.waiting.len() == MAX_WAITING {
            return Err(format!("{MAX_WAITING} messages wait already"));
        }
        let idle = task.busy.is_none();
        let n = self.wait(id, words);
        let then = match idle {
            _ if self.start(id, now) => Then::Start,
            true => self.next(id, now).map_or(Then::Wait, Then::Give),
            false => Then::Wait,
        };
        Ok((n, then))
    }

    /// Adds `words` to what waits on task `id`.
    fn wait(&mut self, id: u32, words: Words) -> u64 {
        self.last += 1;
        let n = self.last;
        let (text, by) = (words.text.into(), words.by.map(String::from));
        let level = words.level;
        let waits = Waits { n, text, by, level };
        self.change(&json!({ "said": waiting(id, &waits) }));
        self.at(id).waiting.push_back(waits);
        n
    }

    /// The next message that waits on task `id`, which works on it from now
    /// on; without one, it is idle.
    fn next(&mut self, id: u32, now: Instant) -> Option<Give> {
        self.stay(id);
        let task = self.at(id);
        let next = task.cell.zip(task.waiting.pop_front());
        task.busy = next.is_some().then_some(now);
        let give = next.map(|(cell, waits)| {
            let Waits { n, text, by, level } = waits;
            let room = MAX_INPUT - level.line(&text).len();
            let pinned = self.pinned(id, n, room, now);
            let task = self.at(id);
            // The clock starts here, before its cell can end the turn.
            task.heard.ask(cell, now);
            task.designer = task.designer.take().map(Designer::again);
            let task = id;
            Give {
                task,
                cell,
                n,
                text,
                by,
                level,
                pinned,
            }
        });
        if let Some(Give {
            n, text, by, level, ..
        }) = &give
        {
            let more = named_by(json!({ "was": n }), by.as_deref(), *level);
            self.add(id, "you", text, more, now);
        }
        self.tell(id, now);
        give
    }

    /// The cell of `give` was copied to `to` before it gets it, or why not.
    pub fn copied(&mut self, give: &Give, to: Result<u32, String>, now: Instant) {
        let works = |t: &&mut Task| t.cell == Some(give.cell) && t.busy.is_some();
        let Some(task) = self.find(give.task).filter(works) else {
            self.over.extend(to.ok());
            return;
        };
        let to = to.map_err(|why| shown_lines(why.as_bytes()));
        let (n, text) = (give.n, give.text.clone());
        task.back = Some(Back { n, text, to });
        self.tell(give.task, now);
    }

    /// Task `id` does not go back any more.
    fn stay(&mut self, id: u32) {
        let back = self.find(id).and_then(|t| t.back.take());
        self.over.extend(back.and_then(|b| b.to.ok()));
    }

    /// Ends as many of the copies kept for Stop, and then of the ideas set
    /// aside from the first, as leave `short` bytes more, each having those
    /// that `limit` gives for its cell. If all are not enough none is ended.
    pub fn make_room(&mut self, short: u64, limit: impl Fn(u32) -> u64, now: Instant) -> bool {
        let copies = self.tasks.iter().filter_map(|t| match t.back {
            Some(Back { to: Ok(copy), .. }) => Some((t.id, None, copy)),
            _ => None,
        });
        let aside = self.tasks.iter();
        let aside = aside.filter_map(|t| Some((t.id, Some(t.aside?), t.cell?)));
        let mut all: Vec<_> = copies.chain(aside).collect();
        // Those of Stop have no number, which is before any.
        all.sort_by_key(|&(_, aside, _)| aside);
        let (mut left, mut ends) = (short, Vec::new());
        for (id, aside, cell) in all {
            let has = limit(cell);
            if left > 0 && has > 0 {
                left = left.saturating_sub(has);
                ends.push((id, aside, cell));
            }
        }
        if left > 0 {
            return false;
        }
        for (id, aside, cell) in ends {
            self.over.push(cell);
            if aside.is_some() {
                self.delete(id);
                continue;
            }
            if let Some(back) = &mut self.at(id).back {
                back.to = Err("another task needed the memory of the copy".into());
            }
            self.tell(id, now);
        }
        true
    }

    /// Stops the turn of task `id`, which goes on in the copy from before it
    /// once that is [`heard`](Self::heard): the message it worked on.
    pub fn stop(&mut self, id: u32, now: Instant) -> Result<String, String> {
        let task = self.find(id).ok_or("it was deleted")?;
        let (n, text, copy) = match &task.back {
            None => return Err("it is not answering".into()),
            Some(Back { to: Err(why), .. }) => return Err(why.clone()),
            Some(Back {
                to: Ok(copy),
                n,
                text,
            }) => (*n, text.clone(), *copy),
        };
        task.back = None;
        let stopped = task.cell.replace(copy);
        task.heard = Heard::default();
        (task.part, task.going) = (Part::Text, None);
        task.designer = task.designer.take().map(Designer::again);
        let waiting = std::mem::take(&mut task.waiting);
        self.over.extend(stopped);
        self.unread(id, n, now);
        self.add(id, "stopped", "", json!({}), now);
        for waits in waiting {
            self.unsent(id, &waits, "the answer before it was stopped", now);
        }
        let task = self.at(id);
        (task.starting, task.busy) = (true, Some(now));
        self.tell(id, now);
        Ok(text)
    }

    /// The copy that task `id` went back to is heard from now on: the message
    /// to give it, if one was written meanwhile.
    pub fn heard(&mut self, id: u32, now: Instant) -> Option<Give> {
        self.find(id)?.starting = false;
        self.next(id, now)
    }

    /// The kernel did not take `give`: it comes back to who wrote it, and the
    /// next message is to be given.
    pub fn refused(&mut self, give: &Give, why: &str, now: Instant) -> Option<Give> {
        let task = self.find(give.task)?;
        // It was stopped, and its message came back so.
        if task.cell != Some(give.cell) {
            return None;
        }
        task.heard.asked.remove(&give.cell);
        let Give {
            n, text, by, level, ..
        } = give.clone();
        self.unread(give.task, n, now);
        self.unsent(give.task, &Waits { n, text, by, level }, why, now);
        match self.at(give.task).ended {
            true => None,
            false => self.next(give.task, now),
        }
    }

    fn unsent(&mut self, id: u32, of: &Waits, why: &str, now: Instant) {
        let more = json!({ "was": of.n, "why": shown_lines(why.as_bytes()) });
        let more = named_by(more, of.by.as_deref(), of.level);
        self.add(id, "unsent", &of.text, more, now);
    }

    /// Takes what the kernel says of the cell of task `id`: the message to
    /// give it next, if its turn ended and one waits.
    pub fn hear(&mut self, id: u32, message: Message, now: Instant) -> Option<Give> {
        if let Message::Output { cell, .. } | Message::Ended { cell, .. } = &message
            && self.cell(id) != Some(*cell)
        {
            // It was stopped.
            return None;
        }
        if let Err(why) = self.find(id)?.heard.hear(message, now) {
            self.ended(id, &why, now);
        }
        let mut free = false;
        while let Some(event) = self.at(id).heard.events.pop_front() {
            match event {
                Event::Said {
                    kind, text, end, ..
                } => self.printed(id, kind, &text, end, now),
                Event::Proposed { sheet, .. } => {
                    if let Some(designer) = &mut self.at(id).designer {
                        designer.proposed = Some(sheet);
                    }
                }
                Event::Lost { cell, channel } => self.at(id).lost = Some((cell, channel)),
                Event::Explain { text, .. } => self.offers(id, "explain", &text, 60, now),
                Event::Reply { text, .. } => self.offers(id, "reply", &text, 120, now),
                // Any cell can print this line again: it says nothing then.
                Event::Ready { .. } => {
                    free |= std::mem::take(&mut self.at(id).starting);
                }
                Event::Turn { total, times, .. } => {
                    let more = json!({
                        "total_ns": total.as_nanos() as u64,
                        "model_ns": times.model_ns,
                        "agent_ns": times.agent_ns,
                    });
                    self.at(id).part = Part::Text;
                    self.at(id).answer = self.add(id, "turn", "", more, now);
                    free = true;
                }
                Event::Ended { state, .. } => self.ended(id, &describe(state), now),
            }
        }
        let task = self.at(id);
        if free && task.explains.is_some() && !task.starting && task.waiting.is_empty() {
            // It was to answer once.
            (task.ended, task.busy) = (true, None);
            let cell = task.cell.take();
            self.over.extend(cell);
            self.stay(id);
            self.tell(id, now);
            return None;
        }
        match free && !self.at(id).ended {
            true => self.next(id, now),
            false => None,
        }
    }

    /// The cell of task `id` and the channel of its tools' cell, if that is
    /// to be replaced.
    pub fn take_lost(&mut self, id: u32) -> Option<(u32, u64)> {
        self.find(id)?.lost.take()
    }

    /// Something that the agent of task `id` offers its owner: nothing that
    /// is longer than an agent makes it.
    fn offers(&mut self, id: u32, kind: &'static str, text: &str, most: usize, now: Instant) {
        if text.chars().count() <= most {
            self.add(id, kind, &shown(text.as_bytes()), json!({}), now);
        }
    }

    /// Shows `text` on task `id`, a line of its own.
    pub fn note(&mut self, id: u32, text: &str, now: Instant) {
        if self.find(id).is_some() {
            self.printed(id, Kind::Said, text, true, now);
        }
    }

    /// The cell of task `id` printed `text`, which goes on its line if that
    /// did not end.
    fn printed(&mut self, id: u32, of: Kind, text: &str, end: bool, now: Instant) {
        let task = self.at(id);
        let (kind, text) = match (&task.going, of) {
            (Some(going), _) => (going.kind, text),
            (None, Kind::Thought | Kind::Review) => {
                task.part = Part::Text;
                let review = of == Kind::Review;
                (if review { REVIEW } else { THOUGHT }, text)
            }
            (None, Kind::Correction) => {
                task.part = Part::Text;
                (CORRECTION, text.strip_prefix(CORRECTS).unwrap_or(text))
            }
            (None, _) => match task.part.of(text) {
                Some(is) => is,
                None => return,
            },
        };
        let text = shown(text.as_bytes());
        let mut rest = &text[..];
        loop {
            let going = self.at(id).going;
            let room = MAX_LINE - going.map_or(0, |g| g.len);
            let (fits, later) = rest.split_at(rest.floor_char_boundary(room));
            match going {
                Some(going) => self.grow(id, going, fits, now),
                None => {
                    let n = self.add(id, kind, fits, json!({}), now);
                    if kind == CORRECTION {
                        self.at(id).corrected = n;
                    }
                    self.at(id).going = Some(Going {
                        n,
                        kind,
                        len: fits.len(),
                        units: fits.encode_utf16().count(),
                    });
                }
            }
            if end || !later.is_empty() {
                self.at(id).going = None;
            }
            if later.is_empty() {
                return;
            }
            rest = later;
        }
    }

    /// `text` goes on line `going` of task `id`.
    fn grow(&mut self, id: u32, going: Going, text: &str, now: Instant) {
        if text.is_empty() {
            return;
        }
        let Going { n, kind, .. } = going;
        self.change(&json!({ "more": { "task": id, "n": n, "at": going.units, "text": text } }));
        let task = self.at(id);
        task.going = Some(Going {
            len: going.len + text.len(),
            units: going.units + text.encode_utf16().count(),
            ..going
        });
        let lines = match kind {
            THOUGHT | REVIEW => &mut task.thoughts,
            _ => &mut task.said,
        };
        // It may have been dropped already.
        let Some(line) = lines.iter_mut().rfind(|l| l.n == n) else {
            return;
        };
        line.text += text;
        task.size += text.len();
        self.size += text.len();
        self.fit(id, now);
    }

    /// Whether the cell of task `id` is suspended.
    pub fn is_suspended(&mut self, id: u32) -> bool {
        self.find(id).is_some_and(|t| t.suspended)
    }

    /// The cells of the tasks that go on.
    pub fn cells(&self) -> Vec<u32> {
        let there = self.tasks.iter().filter(|t| !t.ended);
        there.filter_map(|t| t.cell).collect()
    }

    /// `cell` was suspended, or ran, at `then`: nothing if what is known of it
    /// is newer.
    pub fn suspended(&mut self, cell: u32, is: bool, then: Instant) {
        let of = |t: &&mut Task| t.cell == Some(cell) && !t.ended;
        let Some(task) = self.tasks.iter_mut().find(of) else {
            return;
        };
        if task.known.is_some_and(|known| known > then) {
            return;
        }
        task.known = Some(then);
        if std::mem::replace(&mut task.suspended, is) != is {
            let id = task.id;
            self.tell(id, Instant::now());
        }
    }

    /// The agent of task `id` is no more: what waited comes back. If it never
    /// was, that goes on waiting for one; a cell that was not made is over.
    pub fn ended(&mut self, id: u32, why: &str, now: Instant) {
        let Some(task) = self.find(id) else { return };
        if task.cell.is_none() && !task.made {
            task.starting = false;
            task.busy = None;
            task.unstarted = Some(shown_lines(why.as_bytes()));
            return self.tell(id, now);
        }
        if std::mem::replace(&mut task.ended, true) {
            return;
        }
        self.stay(id);
        let task = self.at(id);
        task.busy = None;
        for waits in std::mem::take(&mut task.waiting) {
            self.unsent(id, &waits, "its agent has ended", now);
        }
        self.add(id, "end", why, json!({}), now);
        self.tell(id, now);
    }

    /// Whether there is a task `id`.
    pub fn has(&self, id: u32) -> bool {
        self.tasks.iter().any(|t| t.id == id)
    }

    fn find(&mut self, id: u32) -> Option<&mut Task> {
        self.tasks.iter_mut().find(|t| t.id == id)
    }

    /// Task `id`, which was found or made before.
    fn at(&mut self, id: u32) -> &mut Task {
        self.find(id).expect("tasks are not deleted halfway")
    }

    /// Adds a line to what was said in task `id`, dropping the oldest where
    /// there is no room; its number.
    fn add(
        &mut self,
        id: u32,
        kind: &'static str,
        text: &str,
        mut more: Value,
        now: Instant,
    ) -> u64 {
        self.last += 1;
        let n = self.last;
        let task = self.at(id);
        // When its thinking began, and when it was over.
        let thinking = std::mem::replace(&mut task.thinking, kind == THOUGHT);
        if let (true, Some(since)) = (thinking != task.thinking, task.busy) {
            more["at_ms"] = (now.duration_since(since).as_millis() as u64).into();
        }
        let text = shown_lines(text.as_bytes());
        let size = text.len() + LINE;
        let line = Line {
            n,
            kind,
            text,
            more,
        };
        let told = line.told(id);
        task.size += size;
        match kind {
            THOUGHT | REVIEW => task.thoughts.push_back(line),
            _ => task.said.push_back(line),
        }
        self.size += size;
        self.change(&json!({ "said": told }));
        self.fit(id, now);
        n
    }

    /// Drops the oldest until task `id`, and all of them, have their room.
    fn fit(&mut self, id: u32, now: Instant) {
        while self.at(id).size > MAX_TASK {
            self.drop_first(id, now);
        }
        while self.size > MAX_SAID {
            let front = |lines: &VecDeque<Line>| lines.front().map_or(u64::MAX, |l| l.n);
            let first = |t: &&Task| front(&t.said).min(front(&t.thoughts));
            let Some(oldest) = self.tasks.iter().min_by_key(first).map(|t| t.id) else {
                break;
            };
            self.drop_first(oldest, now);
        }
    }

    /// Drops the oldest thought or review of task `id`, or without one the first thing
    /// said.
    fn drop_first(&mut self, id: u32, now: Instant) {
        let task = self.at(id);
        let thought = task.thoughts.pop_front();
        let first = thought.is_none() && !std::mem::replace(&mut task.cut, true);
        let line = thought.or_else(|| task.said.pop_front());
        let size = line.map_or(0, |l| l.text.len() + LINE);
        task.size -= size;
        self.size -= size;
        if first {
            self.tell(id, now);
        }
    }

    /// Tells the browsers how task `id` stands.
    fn tell(&mut self, id: u32, now: Instant) {
        let task = self.at(id).summary(now);
        self.change(&json!({ "task": task }));
    }

    fn change(&mut self, change: &Value) {
        let line = change.to_string();
        self.changes_size += line.len() + LINE;
        self.changes.push_back(line);
        while self.changes_size > MAX_CHANGES {
            let Some(old) = self.changes.pop_front() else {
                break;
            };
            self.changes_size -= old.len() + LINE;
            self.before += 1;
        }
    }

    /// The conversation of task `id`, for a browser that opens it.
    pub fn conversation(&self, id: u32) -> Option<String> {
        let task = self.tasks.iter().find(|t| t.id == id)?;
        let waiting = |waits| waiting(id, waits).to_string();
        let mut said: Vec<&Line> = task.said.iter().chain(&task.thoughts).collect();
        said.sort_by_key(|line| line.n);
        let said = said.into_iter().map(|line| line.told(id).to_string());
        let all: Vec<String> = said.chain(task.waiting.iter().map(waiting)).collect();
        Some(format!("{{\"said\":[{}]}}", all.join(",")))
    }

    /// All the tasks, and how many changes there were up to them.
    pub fn whole(&self, now: Instant) -> (String, u64) {
        let tasks: Vec<Value> = self.tasks.iter().map(|t| t.summary(now)).collect();
        let mut whole = json!({ "tasks": tasks, "fresh": self.fresh });
        if let Some(page) = &self.page {
            whole["page"] = json!(page);
        }
        if self.shared {
            whole["shared"] = true.into();
        }
        (whole.to_string(), self.count())
    }

    /// The changes after the first `seen`, a line each and empty if there are
    /// none; `None` if some are not kept any more.
    pub fn changes(&self, seen: u64) -> Option<String> {
        let from = seen.checked_sub(self.before)? as usize;
        let lines: Vec<&str> = self.changes.range(from..).map(String::as_str).collect();
        Some(lines.join("\n"))
    }

    /// How many changes there were.
    pub fn count(&self) -> u64 {
        self.before + self.changes.len() as u64
    }
}

/// The name of a task that begins with `text`.
fn named(text: &str) -> String {
    let first = text.lines().next().unwrap_or_default();
    first.chars().take(80).collect()
}

/// A message as somebody wrote it, if it can be given.
fn checked(words: Words) -> Result<Words, String> {
    let Words { text, level, .. } = words;
    let text = text.trim();
    if text.is_empty() {
        return Err("the message is empty".into());
    }
    let most = MAX_INPUT - level.line("").len();
    if text.len() > most {
        return Err(format!("a message holds at most {most} bytes"));
    }
    Ok(Words { text, ..words })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chat::session::Unstarted;
    use rhizo_control::State;
    use std::time::Duration;

    const READY: &str = "\x1eready\n";
    const TURN: &str = "\x1eturn model_ns=2000000 agent_ns=3000000\n";

    fn output(cell: u32, data: &str) -> Message {
        let data = data.as_bytes().to_vec();
        Message::Output { cell, data }
    }

    /// The kind and the text of all that a browser shows of task `id`.
    fn shown(tasks: &Tasks, id: u32) -> Vec<(String, String)> {
        let whole: Value = serde_json::from_str(&tasks.conversation(id).unwrap()).unwrap();
        let text = |v: &Value| v.as_str().unwrap().to_string();
        let said = whole["said"].as_array().unwrap().iter();
        said.map(|s| (text(&s["kind"]), text(&s["text"]))).collect()
    }

    fn state(tasks: &Tasks, id: u32) -> String {
        let whole: Value = serde_json::from_str(&tasks.whole(Instant::now()).0).unwrap();
        whole["tasks"][id as usize - 1]["state"]
            .as_str()
            .unwrap()
            .into()
    }

    fn given(then: Then) -> Give {
        match then {
            Then::Give(give) => give,
            other => panic!("{other:?}"),
        }
    }

    /// A task that is idle, on cell 7.
    fn joined() -> (Tasks, u32, Instant) {
        let (mut tasks, now) = (Tasks::default(), Instant::now());
        let id = tasks.join(7, now).unwrap();
        (tasks, id, now)
    }

    /// What an agent says of its tools' cell is no line of its task, and is
    /// looked at once.
    #[test]
    fn a_lost_tools_cell_is_looked_at_once() {
        let (mut tasks, id, now) = joined();
        tasks.hear(id, output(7, "\x1etools lost 2\n"), now);
        assert!(shown(&tasks, id).is_empty());
        assert_eq!(tasks.take_lost(id), Some((7, 2)));
        assert_eq!(tasks.take_lost(id), None);
        tasks.note(id, "cannot give it another", now);
        assert_eq!(shown(&tasks, id).len(), 1);
        assert_eq!(tasks.take_lost(99), None);
    }

    /// A sheet that is wrong is told to the designer, the third to its owner,
    /// and one that is right too; then nothing more is looked at until the
    /// next message. Another agent's is nothing.
    #[test]
    fn a_designer_has_three_tries() {
        let now = Instant::now();
        let mut tasks = Tasks::default();
        let id = tasks.design("a cell", None, now).unwrap();
        tasks.started(id, 7, "p", Tools::None, now);
        tasks.hear(id, output(7, READY), now).unwrap();
        let propose = |tasks: &mut Tasks| {
            tasks.hear(id, output(7, "\x1epropose {\"a\": 1}\n"), now);
            tasks.proposed(id)
        };
        let sheet = json!({ "name": "a" });
        let looked =
            |tasks: &mut Tasks, why: Option<&str>| tasks.looked_at(id, &sheet, why, now).unwrap();
        let sheets = |tasks: &Tasks| {
            let shown = shown(tasks, id).into_iter();
            shown.filter(|(kind, _)| kind == "sheet").count()
        };
        for _ in 0..2 {
            assert_eq!(propose(&mut tasks), Some((7, r#"{"a": 1}"#.into())));
            let told = looked(&mut tasks, Some("bad"));
            assert!(told.starts_with("error: bad.") && !told.contains(NO_MORE));
            assert_eq!(sheets(&tasks), 0);
        }
        assert!(propose(&mut tasks).is_some_and(|(_, sheet)| !sheet.is_empty()));
        assert!(looked(&mut tasks, Some("bad")).contains(NO_MORE));
        assert_eq!(sheets(&tasks), 1);
        assert_eq!(propose(&mut tasks), Some((7, String::new())));
        assert_eq!(tasks.proposed(id), None);

        // The next message begins again.
        tasks.hear(id, output(7, TURN), now);
        given(tasks.say(id, "another", now).unwrap().1);
        assert!(propose(&mut tasks).is_some_and(|(_, sheet)| !sheet.is_empty()));
        assert!(looked(&mut tasks, None).contains(NO_MORE));
        assert_eq!(sheets(&tasks), 2);
        assert_eq!(propose(&mut tasks), Some((7, String::new())));

        // Nor is another looked at while the program of one is written,
        // whatever is said meanwhile.
        assert!(tasks.writing(id, now).unwrap().contains(NO_MORE));
        tasks.hear(id, output(7, TURN), now);
        let third = given(tasks.say(id, "a third", now).unwrap().1);
        assert_eq!(propose(&mut tasks), Some((7, String::new())));
        assert_eq!(tasks.not_now(id), BUSY);
        assert!(tasks.wrote(id, now));
        assert!(propose(&mut tasks).is_some_and(|(_, sheet)| !sheet.is_empty()));
        tasks.writing(id, now);
        assert_eq!(tasks.writes(id, "writing", "ok", now), Ok(()));
        tasks.copied(&third, Ok(8), now);
        assert_eq!(tasks.stop(id, now), Ok("a third".into()));
        assert_eq!(tasks.not_now(id), BUSY, "it is written all the same");
        tasks.delete(id);
        assert!(tasks.writes(id, "writing", "ok", now).is_err());
        assert!(!tasks.wrote(id, now));

        let (mut tasks, id, now) = joined();
        tasks.hear(id, output(7, "\x1epropose {}\n"), now);
        assert_eq!((tasks.proposed(id), shown(&tasks, id).len()), (None, 0));
    }

    /// Spec `cell-creator`, "Rules once, then exceptions": what is outside
    /// waits, eight at most and a day each, a no is remembered for a day, and
    /// what is within goes on meanwhile.
    #[test]
    fn a_card_waits_and_a_no_is_remembered() {
        let mut now = Instant::now();
        let mut tasks = Tasks::default();
        let design = |tasks: &mut Tasks, now| {
            let id = tasks.design("a cell", Some("team"), now).unwrap();
            tasks.started(id, 100 + id, "p", Tools::None, now);
            tasks.hear(id, output(100 + id, READY), now).unwrap();
            id
        };
        let sheet = json!({ "name": "a" });
        let ask = |tasks: &mut Tasks, id, what: &str, now| {
            let asks = ("c0de".to_string(), json!([{ "what": what }]));
            tasks.ask(id, sheet.clone(), asks, now).unwrap()
        };
        let line = |tasks: &Tasks, id: u32, n: u64| -> Value {
            let said: Value = serde_json::from_str(&tasks.conversation(id).unwrap()).unwrap();
            let lines = said["said"].as_array().unwrap();
            lines.iter().find(|l| l["n"] == n).unwrap().clone()
        };
        let waiting = |tasks: &Tasks| tasks.cards.clone();

        let id = design(&mut tasks, now);
        assert!(ask(&mut tasks, id, "memory", now).contains("is asked"));
        let card = waiting(&tasks)[0].clone();
        assert_eq!(line(&tasks, id, card.n)["outside"][0]["what"], "memory");
        // Taken by one answer, it is not there for another.
        assert_eq!(tasks.take_card(id, card.n), Some(card.clone()));
        assert_eq!(tasks.take_card(id, card.n), None);
        tasks.answered(&card, Said::No, now);
        assert_eq!(line(&tasks, id, card.n)["answer"], "no");
        assert!(ask(&mut tasks, id, "memory", now).contains("said no to this today"));
        // To that only, and in that group.
        assert!(ask(&mut tasks, id, "network", now).contains("is asked"));
        let card = waiting(&tasks)[0].clone();
        let taken = tasks.take_card(id, card.n).unwrap();
        tasks.answered(&taken, Said::Yes(9), now);
        assert_eq!(line(&tasks, id, card.n)["answer"], 9);

        for i in 0..MAX_CARDS {
            assert!(ask(&mut tasks, id, &format!("w{i}"), now).contains("is asked"));
        }
        assert!(ask(&mut tasks, id, "ninth", now).contains("too many"));
        let made = tasks.made(id, &sheet, 5, now).unwrap();
        assert!(made.contains("is made"));
        let other = design(&mut tasks, now);
        tasks.delete(id);
        assert!(waiting(&tasks).is_empty());

        assert!(ask(&mut tasks, other, "late", now).contains("is asked"));
        let late = waiting(&tasks)[0].clone();
        now += DAY;
        assert!(ask(&mut tasks, other, "memory", now).contains("is asked"));
        assert_eq!(line(&tasks, other, late.n)["answer"], "late");
        assert_eq!(tasks.take_card(other, late.n), None);
    }

    /// The first message waits for the agent, those written in a turn for
    /// its end, and each is given once, in order.
    #[test]
    fn messages_wait_for_their_turn() {
        let (mut tasks, now) = (Tasks::default(), Instant::now());
        let id = tasks.new_task("first\nof two lines", now).unwrap();
        assert_eq!(tasks.say(id, "second", now).unwrap().1, Then::Wait);
        tasks.started(id, 7, "p", Tools::Afresh, now);
        assert_eq!(tasks.hear(id, output(7, "warming up\n"), now), None);
        let give = tasks.hear(id, output(7, READY), now).unwrap();
        assert_eq!((give.cell, &*give.text), (7, "first\nof two lines"));
        // The agent's words for the start and for a turn are not lines.
        assert_eq!(tasks.hear(id, output(7, READY), now), None);
        assert_eq!(tasks.say(id, "third", now).unwrap().1, Then::Wait);
        let give = tasks.hear(id, output(7, &format!("one\n{TURN}")), now);
        assert_eq!(give.unwrap().text, "second");
        let give = tasks.hear(id, output(7, TURN), now);
        assert_eq!(give.unwrap().text, "third");
        assert_eq!(state(&tasks, id), "working");
        assert_eq!(tasks.hear(id, output(7, TURN), now), None);
        assert_eq!(state(&tasks, id), "idle");
        let kinds: Vec<_> = shown(&tasks, id)
            .into_iter()
            .map(|(kind, _)| kind)
            .collect();
        assert_eq!(
            kinds,
            ["text", "you", "text", "turn", "you", "turn", "you", "turn"]
        );
        given(tasks.say(id, "fourth", now).unwrap().1);
    }

    /// Spec `fitted-answers`, "Level of detail of a message": each message
    /// keeps its own while it waits.
    #[test]
    fn a_message_keeps_its_level() {
        let (mut tasks, id, now) = joined();
        let at = |level, text| Words {
            text,
            by: None,
            level,
        };
        given(tasks.say(id, "normal", now).unwrap().1);
        let quick = tasks.say(id, at(Level::Quick, "quick"), now);
        assert_eq!(quick.unwrap().1, Then::Wait);
        let detailed = tasks.say(id, at(Level::Detailed, "detailed"), now);
        assert_eq!(detailed.unwrap().1, Then::Wait);
        let give = tasks.hear(id, output(7, TURN), now).unwrap();
        assert_eq!(give.level, Level::Quick);
        let give = tasks.hear(id, output(7, TURN), now).unwrap();
        assert_eq!(give.level, Level::Detailed);
        let said: Value = serde_json::from_str(&tasks.conversation(id).unwrap()).unwrap();
        let said = said["said"].as_array().unwrap();
        let of = |text: &str| said.iter().rfind(|s| s["text"] == text).unwrap();
        assert_eq!(of("quick")["detailed"], Value::Null);
        assert_eq!(of("detailed")["detailed"], true);

        // What is added for the level is within what a cell is given.
        let long = "a".repeat(MAX_INPUT - 1);
        assert!(tasks.say(id, at(Level::Quick, &long), now).is_err());
        let fits = &long[Level::Quick.line("").len() - 1..];
        assert!(tasks.say(id, at(Level::Quick, fits), now).is_ok());
        assert_eq!(Level::Quick.line(fits).len(), MAX_INPUT);
    }

    /// Spec `fitted-answers`, "What to say next": each is a line of its own,
    /// and one that no agent of ours would print is none.
    #[test]
    fn what_comes_next_is_told_within_its_bounds() {
        let (mut tasks, id, now) = joined();
        given(tasks.say(id, "2 and 3?", now).unwrap().1);
        let (long, longer) = ("a".repeat(120), "a".repeat(121));
        let out = format!(
            "It is 5.\n\x1eexplain How\n\x1eexplain {long}\n\x1ereply {longer}\n\
             \x1ereply Now \u{202e}6\n{TURN}"
        );
        tasks.hear(id, output(7, &out), now);
        let said = shown(&tasks, id);
        let said: Vec<_> = said.iter().map(|(k, t)| (&**k, &**t)).collect();
        let expected = [
            ("text", "It is 5."),
            ("explain", "How"),
            ("reply", r"Now \u{202e}6"),
            ("turn", ""),
        ];
        assert_eq!(said[said.len() - 4..], expected);
    }

    /// Task `id` answers and offers to explain it: the line that does.
    fn offered(tasks: &mut Tasks, id: u32, now: Instant) -> u64 {
        given(tasks.say(id, "2 and 3?", now).unwrap().1);
        let out = format!("It is 5.\n\x1eexplain How\n{TURN}");
        assert!(tasks.hear(id, output(7, &out), now).is_none());
        tasks.last - 1
    }

    /// What line `n` offers, explained as `said` in cell 8.
    fn explained(tasks: &mut Tasks, id: u32, n: u64, said: &str, now: Instant) -> u32 {
        assert_eq!(tasks.try_explain(id, n, None, now), Ok(7));
        let copy = tasks.explained(id, n, None, 8, now).unwrap();
        assert!(tasks.goes_on(id, now).is_none());
        let give = tasks.heard(copy, now).unwrap();
        let asked = "Of what you answered, explain this, in the language you answered in: How\n";
        assert_eq!(give.line(), asked);
        tasks.hear(copy, output(8, &format!("{said}\n{TURN}")), now);
        copy
    }

    /// Spec `fitted-answers`, "How it got there": the copy ends with its
    /// answer, and the task's agent knows nothing of it.
    #[test]
    fn a_copy_explains_beside_its_task() {
        let (mut tasks, id, now) = joined();
        let n = offered(&mut tasks, id, now);
        assert!(tasks.try_explain(id, n - 1, None, now).is_err());

        assert_eq!(tasks.try_explain(id, n, None, now), Ok(7));
        // While the copy is made a message waits, and is given then.
        assert!(matches!(tasks.say(id, "And 4?", now), Ok((_, Then::Wait))));
        let copy = tasks.explained(id, n, None, 8, now).unwrap();
        assert_eq!(tasks.goes_on(id, now).unwrap().line(), "And 4?\n");
        // Both answer at once.
        tasks.heard(copy, now).unwrap();
        tasks.hear(copy, output(8, &format!("I added.\n{TURN}")), now);
        assert_eq!(state(&tasks, copy), "ended");
        assert_eq!(tasks.over, [8]);
        assert!(!format!("{:?}", shown(&tasks, id)).contains("added"));
        assert_eq!(state(&tasks, id), "working");
        tasks.hear(id, output(7, &format!("9\n{TURN}")), now);

        assert_eq!(
            given(tasks.say(id, "Thanks", now).unwrap().1).line(),
            "Thanks\n"
        );
        assert!(tasks.try_explain(id, n, None, now).is_err());
        tasks.delete(id);
        assert!(!tasks.has(copy));
    }

    /// Spec `fitted-answers`, "Going deeper into what one points at".
    #[test]
    fn what_is_pointed_at_is_explained_beside_its_task() {
        let (mut tasks, id, now) = joined();
        offered(&mut tasks, id, now);
        let turn = tasks.last;
        let point = Point {
            words: "sum",
            around: "It is the sum of\nboth",
            place: "a1.b2",
            question: "",
            level: Level::Quick,
        };
        for wrong in [
            Point {
                words: " ",
                ..point
            },
            Point { place: "", ..point },
            Point {
                place: "a/b",
                ..point
            },
            Point {
                place: &"a".repeat(33),
                ..point
            },
            Point {
                question: &"a".repeat(MAX_POINT + 1),
                ..point
            },
        ] {
            assert!(tasks.try_explain(id, turn, Some(wrong), now).is_err());
        }
        // Only of an answer that ended.
        assert!(tasks.try_explain(id, turn - 1, Some(point), now).is_err());

        let copy = |tasks: &mut Tasks, point: Point| {
            assert_eq!(tasks.try_explain(id, turn, Some(point), now), Ok(7));
            let copy = tasks.explained(id, turn, Some(point), 8, now).unwrap();
            tasks.goes_on(id, now);
            (copy, tasks.heard(copy, now).unwrap())
        };
        let (first, give) = copy(&mut tasks, point);
        assert_eq!((give.cell, give.level), (8, Level::Quick));
        assert_eq!(
            give.text,
            "Of what you answered, explain this alone: \"sum\"\n\
             It is in this part: \"It is the sum of\nboth\"\n\
             Answer only that, in the language you answered in, and for what I had asked you."
        );
        let is = |tasks: &Tasks, id: u32| -> Value {
            let whole: Value = serde_json::from_str(&tasks.whole(now).0).unwrap();
            whole["tasks"][id as usize - 1].clone()
        };
        assert_eq!(is(&tasks, first)["name"], "sum");
        assert_eq!(is(&tasks, first)["explains"]["place"], "a1.b2");
        // One at a time.
        let other = Point {
            place: "a1.c3",
            question: "Of\nwhat?",
            ..point
        };
        let why = tasks.try_explain(id, turn, Some(other), now).unwrap_err();
        assert!(why.contains("something else"), "{why}");
        tasks.hear(first, output(8, &format!("Both.\n{TURN}")), now);
        let why = tasks.try_explain(id, turn, Some(point), now).unwrap_err();
        assert!(why.contains("already"), "{why}");

        // What is too long is cut between letters, the words last.
        let long = "\u{f1}".repeat(MAX_POINT);
        let (second, give) = copy(
            &mut tasks,
            Point {
                around: &long,
                ..other
            },
        );
        assert!(
            give.text
                .contains("I ask about this: \"sum\"\nOf\nwhat?\nIt is in this part")
        );
        assert!(give.text.matches('\u{f1}').count() == (MAX_POINT - 3) / 2);
        assert_eq!(is(&tasks, second)["name"], "Of what? (sum)");
        assert!(!format!("{:?}", shown(&tasks, id)).contains("Both"));
    }

    /// Spec `web-chat`, "A page of its server".
    #[test]
    fn a_page_is_told_which_one_the_server_has() {
        let (mut tasks, _, now) = joined();
        tasks.page = Some("a1".into());
        let whole: Value = serde_json::from_str(&tasks.whole(now).0).unwrap();
        assert_eq!(whole["page"], "a1");
    }

    /// A copy that could not be made leaves its task as it was.
    #[test]
    fn what_was_not_explained_can_be_asked_again() {
        let (mut tasks, id, now) = joined();
        let n = offered(&mut tasks, id, now);
        assert_eq!(tasks.try_explain(id, n, None, now), Ok(7));
        assert!(tasks.goes_on(id, now).is_none());
        assert_eq!(state(&tasks, id), "idle");
        assert_eq!(tasks.try_explain(id, n, None, now), Ok(7));
        // It was deleted meanwhile: nobody is left to hear the copy.
        tasks.delete(id);
        assert_eq!(tasks.explained(id, n, None, 8, now), None);
        assert_eq!(tasks.over, [8]);
    }

    /// Spec `fitted-answers`, "Pinned": only what is pinned goes, once, and
    /// comes back with the message it went with.
    #[test]
    fn a_pinned_explanation_goes_with_the_next_message() {
        let (mut tasks, id, now) = joined();
        let n = offered(&mut tasks, id, now);
        let copy = explained(&mut tasks, id, n, "I added\nboth.", now);
        assert!(tasks.pin(id, true, now).is_err());
        tasks.pin(copy, true, now).unwrap();
        tasks.pin(copy, false, now).unwrap();
        assert_eq!(
            given(tasks.say(id, "And 4?", now).unwrap().1).line(),
            "And 4?\n"
        );
        tasks.hear(id, output(7, &format!("9\n{TURN}")), now);

        tasks.pin(copy, true, now).unwrap();
        let give = given(tasks.say(id, "Why?", now).unwrap().1);
        let line = "Why?\r\r[not from the user: they read these explanations of yours, which you \
                    gave apart from this conversation.\r\rAbout \"How\":\rI added\rboth.]\n";
        assert_eq!(give.line(), line);
        // Its writer is shown what they wrote.
        assert_eq!(shown(&tasks, id).last().unwrap().1, "Why?");
        assert!(tasks.pin(copy, false, now).is_err());

        tasks.copied(&give, Ok(9), now);
        tasks.stop(id, now).unwrap();
        assert!(tasks.heard(id, now).is_none());
        let give = given(tasks.say(id, "Why, then?", now).unwrap().1);
        assert!(give.line().contains("I added"));
        tasks.hear(id, output(9, &format!("So.\n{TURN}")), now);
        assert_eq!(given(tasks.say(id, "Ok", now).unwrap().1).line(), "Ok\n");
    }

    /// A message that leaves no room goes as it is, and the next has them.
    #[test]
    fn a_pinned_explanation_waits_for_room() {
        let (mut tasks, id, now) = joined();
        let n = offered(&mut tasks, id, now);
        let copy = explained(&mut tasks, id, n, "I added both.", now);
        tasks.pin(copy, true, now).unwrap();
        let long = "a".repeat(MAX_INPUT - 9);
        let give = given(tasks.say(id, &*long, now).unwrap().1);
        assert_eq!(give.line(), format!("{long}\n"));
        tasks.hear(id, output(7, &format!("9\n{TURN}")), now);
        let give = given(tasks.say(id, "Why?", now).unwrap().1);
        assert!(give.line().contains("I added both."));
    }

    #[test]
    fn a_long_explanation_is_cut_and_says_so() {
        let (mut tasks, id, now) = joined();
        let n = offered(&mut tasks, id, now);
        let copy = explained(&mut tasks, id, n, &"\u{f1}".repeat(MAX_PINNED), now);
        tasks.pin(copy, true, now).unwrap();
        let give = given(tasks.say(id, "Why?", now).unwrap().1);
        assert!(give.pinned.ends_with("\u{f1} The end is cut.]"));
        assert!((MAX_PINNED - 2..=MAX_PINNED).contains(&give.pinned.len()));
    }

    /// Spec `fitted-answers`, "Corrections".
    #[test]
    fn a_correction_is_a_line_of_its_own_and_marks_its_task() {
        let (mut tasks, id, now) = joined();
        given(tasks.say(id, "That is wrong", now).unwrap().1);
        let out = format!("\x1ecorrection 4 -> 5\nIt is 5.\n{TURN}");
        tasks.hear(id, output(7, &out), now);
        let said = shown(&tasks, id);
        let n = said.len();
        assert_eq!(
            said[n - 3..n - 1],
            [
                ("correction".into(), "4 -> 5".into()),
                ("text".into(), "It is 5.".into())
            ]
        );
        let (whole, _) = tasks.whole(now);
        assert!(whole.contains("\"corrected\":"), "{whole}");
    }

    #[test]
    fn waiting_messages_are_bounded() {
        let (mut tasks, id, now) = joined();
        given(tasks.say(id, "works", now).unwrap().1);
        for _ in 0..MAX_WAITING {
            assert_eq!(tasks.say(id, "waits", now).unwrap().1, Then::Wait);
        }
        assert!(tasks.say(id, "too many", now).is_err());
        assert!(tasks.say(id, " \n ", now).is_err(), "empty");
        tasks.hear(id, output(7, TURN), now);
        assert!(tasks.say(id, &*"a".repeat(MAX_INPUT), now).is_err());
        assert!(tasks.say(id, &*"a".repeat(MAX_INPUT - 1), now).is_ok());
    }

    /// A tool's call is told apart with its arguments and its result.
    #[test]
    fn a_tool_call_is_told_apart() {
        let (mut tasks, id, now) = joined();
        let printed = "    not a call\n  [tool] write_file\n    path:\n      /a\n    \
                       content:\n      x = 1\n        y\n  [tool] ->\n      wrote\n      \n\
                       Done.\n      indented\n  [tool] list_dir\n      /\n  [tool] ->\n";
        tasks.hear(id, output(7, printed), now);
        let expected = [
            ("text", "    not a call"),
            ("tool", "write_file"),
            ("args", "path:"),
            ("args", "/a"),
            ("args", "content:"),
            ("args", "x = 1"),
            ("args", "  y"),
            ("result", "wrote"),
            ("result", ""),
            ("text", "Done."),
            ("text", "      indented"),
            ("tool", "list_dir"),
            ("args", "/"),
        ];
        assert_eq!(
            shown(&tasks, id),
            expected.map(|(k, t)| (k.into(), t.into()))
        );
    }

    /// What moves or hides text is written out, whoever writes it.
    #[test]
    fn texts_only_show() {
        let (mut tasks, id, now) = joined();
        let bad = "<b>\x1b[2J\u{202e}";
        tasks.say(id, bad, now).unwrap();
        tasks.hear(id, output(7, &format!("{bad}\n  [tool] {bad}\n")), now);
        tasks.ended(id, bad, now);
        let safe = r"<b>\u{1b}[2J\u{202e}";
        for (_, text) in shown(&tasks, id) {
            assert_eq!(text, safe);
        }
        let named = tasks.new_task(bad, now).unwrap();
        let whole: Value = serde_json::from_str(&tasks.whole(now).0).unwrap();
        assert_eq!(whole["tasks"][named as usize - 1]["name"], safe);
    }

    /// A message the kernel refuses comes back, and the next one goes.
    #[test]
    fn a_refused_message_comes_back() {
        let (mut tasks, id, now) = joined();
        let give = given(tasks.say(id, "first", now).unwrap().1);
        tasks.say(id, "second", now).unwrap();
        let next = tasks.refused(&give, "no such cell", now).unwrap();
        assert_eq!(next.text, "second");
        assert_eq!(tasks.refused(&next, "no such cell", now), None);
        assert_eq!(state(&tasks, id), "idle");
        let unsent = |t: &str| ("unsent".to_string(), t.to_string());
        assert_eq!(shown(&tasks, id)[1], unsent("first"));
        assert_eq!(shown(&tasks, id)[3], unsent("second"));
        // Its turn is over: an end of one says nothing.
        assert_eq!(tasks.hear(id, output(7, TURN), now), None);
        assert_eq!(shown(&tasks, id).len(), 4);
    }

    #[test]
    fn what_waits_comes_back_when_the_agent_ends() {
        let (mut tasks, id, now) = joined();
        let give = given(tasks.say(id, "first", now).unwrap().1);
        tasks.say(id, "second", now).unwrap();
        let state_ = State::Exited(1);
        let ended = Message::Ended {
            cell: 7,
            state: state_,
            signal: None,
        };
        assert_eq!(tasks.hear(id, ended, now), None);
        assert_eq!(tasks.refused(&give, "it ended", now), None);
        assert_eq!(state(&tasks, id), "ended");
        let kinds: Vec<_> = shown(&tasks, id)
            .into_iter()
            .map(|(kind, _)| kind)
            .collect();
        assert_eq!(kinds, ["you", "unsent", "end", "unsent"]);
        assert!(tasks.say(id, "more", now).is_err());
    }

    fn told(tasks: &Tasks, id: u32) -> Value {
        let whole: Value = serde_json::from_str(&tasks.whole(Instant::now()).0).unwrap();
        whole["tasks"][id as usize - 1].clone()
    }

    /// Spec `web-chat`, "Stop": the task goes on in the copy, and nothing that
    /// the stopped cell says later is heard.
    #[test]
    fn a_stopped_task_goes_on_in_the_copy() {
        let (mut tasks, id, now) = joined();
        assert!(tasks.stop(id, now).is_err(), "it does nothing");
        let give = given(tasks.say(id, "first", now).unwrap().1);
        assert!(tasks.stop(id, now).is_err(), "it has no copy yet");
        tasks.copied(&give, Ok(8), now);
        assert_eq!(told(&tasks, id)["stop"], true);
        tasks.say(id, "second", now).unwrap();
        tasks.hear(id, output(7, "half an ans"), now);

        assert_eq!(tasks.stop(id, now), Ok("first".into()));
        assert_eq!(std::mem::take(&mut tasks.over), [7]);
        assert_eq!(told(&tasks, id)["stop"], Value::Null);
        assert!(tasks.stop(id, now).is_err(), "it is stopped already");
        assert_eq!(tasks.refused(&give, "no such cell", now), None);
        assert_eq!(
            tasks.hear(id, output(7, &format!("wer\n{TURN}")), now),
            None
        );
        let (cell, state_) = (7, State::Killed);
        let signal = None;
        let ended = Message::Ended {
            cell,
            state: state_,
            signal,
        };
        assert_eq!(tasks.hear(id, ended, now), None);
        assert_eq!(tasks.cell(id), Some(8));
        // Until the copy is heard, what is written waits.
        assert_eq!(tasks.say(id, "third", now).unwrap().1, Then::Wait);
        let give = tasks.heard(id, now).unwrap();
        assert_eq!((give.cell, &*give.text), (8, "third"));
        tasks.copied(&give, Ok(9), now);
        tasks.hear(id, output(8, &format!("whole\n{TURN}")), now);
        assert_eq!(tasks.over, [9], "a turn that ended leaves no copy");
        assert_eq!(state(&tasks, id), "idle");
        let said = shown(&tasks, id);
        let said: Vec<_> = said.iter().map(|(k, t)| (&k[..], &t[..])).collect();
        let wanted = [
            ("you", "first"),
            ("text", "half an ans"),
            ("stopped", ""),
            ("unsent", "second"),
            ("you", "third"),
            ("text", "whole"),
            ("turn", ""),
        ];
        assert_eq!(said, wanted);
    }

    /// Two ideas of an idle task on cell 7, in cells 8 and 9.
    fn tried() -> (Tasks, u32, [u32; 2], Instant) {
        let (mut tasks, id, now) = joined();
        tasks.model(id, "m", now);
        given(tasks.say(id, "One", now).unwrap().1);
        tasks.hear(id, output(7, &format!("Two\n{TURN}")), now);
        let cell = tasks.try_ideas(id, &["Red", "Blue"], now);
        assert_eq!(cell, Ok(7));
        // What is written while the kernel copies it is not in the copies.
        assert_eq!(tasks.say(id, "Later", now).unwrap().1, Then::Wait);
        let ideas = tasks.tried(id, &["Red", "Blue"], vec![8, 9], now);
        // Nor before its files are read.
        assert_eq!(tasks.say(id, "Last", now).unwrap().1, Then::Wait);
        assert_eq!(tasks.goes_on(id, now).unwrap().text, "Later");
        assert_eq!(tasks.hear(id, output(7, TURN), now).unwrap().text, "Last");
        tasks.hear(id, output(7, TURN), now);
        let [(red, 8), (blue, 9)] = ideas[..] else {
            panic!("{ideas:?}")
        };
        (tasks, id, [red, blue], now)
    }

    #[test]
    fn ideas_go_on_each_from_what_was_said() {
        let (mut tasks, id, [red, blue], now) = tried();
        for (idea, cell, text) in [(red, 8, "Red"), (blue, 9, "Blue")] {
            assert_eq!(told(&tasks, idea)["of"], id);
            assert_eq!(told(&tasks, idea)["aside"], false);
            let give = tasks.heard(idea, now).unwrap();
            assert_eq!((give.cell, &give.text[..]), (cell, text));
            let said = shown(&tasks, idea);
            let said: Vec<_> = said.iter().map(|(_, text)| &text[..]).collect();
            assert_eq!(said, ["One", "Two", "", text]);
        }
        let why = tasks.try_ideas(id, &["a", "b"], now).unwrap_err();
        assert!(why.contains("being tried"), "{why}");
        let why = tasks.try_ideas(red, &["a", "b"], now).unwrap_err();
        assert!(why.contains("an idea itself"), "{why}");
    }

    #[test]
    fn what_cannot_be_tried_is_said() {
        let (mut tasks, id, now) = joined();
        for texts in [&["a"][..], &["a"; 7], &["a", " "]] {
            assert!(tasks.try_ideas(id, texts, now).is_err());
            assert_eq!(state(&tasks, id), "idle");
        }
        // The kernel made none: the task is as it was.
        tasks.try_ideas(id, &["a", "b"], now).unwrap();
        let why = tasks.try_ideas(id, &["a", "b"], now).unwrap_err();
        assert!(why.contains("answering"), "{why}");
        assert_eq!(tasks.tried(id, &["a", "b"], vec![], now), []);
        assert_eq!(tasks.goes_on(id, now), None);
        assert_eq!(state(&tasks, id), "idle");
        // It was deleted while they were made.
        tasks.try_ideas(id, &["a", "b"], now).unwrap();
        tasks.delete(id);
        assert_eq!(tasks.tried(id, &["a", "b"], vec![8, 9], now), []);
        assert_eq!(tasks.goes_on(id, now), None);
        assert_eq!(tasks.over, [8, 9]);
    }

    /// Spec `web-chat`, "The files of a task": what a task began with is read
    /// once, when its agent is ready, or when the task it is an idea of was
    /// copied; and where that is not known it is said.
    #[test]
    fn what_a_task_began_with_is_kept() {
        let (mut tasks, id, [red, blue], now) = tried();
        let why = |tasks: &mut Tasks, id| tasks.files(id).unwrap().1.unwrap_err();
        assert!(why(&mut tasks, id).contains("before this page"));
        assert!(why(&mut tasks, red).contains("still being read"));
        let held = |size| Held::of("/a", vec![0; size]);
        tasks.holds(&[red, blue], Ok(held(1)));
        for (idea, cell) in [(red, 8), (blue, 9)] {
            let (its, known) = tasks.files(idea).unwrap();
            assert_eq!((its, known.unwrap().size()), (cell, 1));
        }
        assert!(tasks.files(id).unwrap().1.is_err());

        let new = tasks.new_task("x", now).unwrap();
        assert!(tasks.files(new).unwrap_err().contains("not started"));
        tasks.started(new, 20, "p", Tools::None, now);
        assert_eq!(tasks.begun(new), None, "it is not ready");
        assert!(tasks.hear(new, output(20, READY), now).is_some());
        assert_eq!(tasks.begun(new), Some(20));
        // Those of all tasks are bounded, what ideas share counted once.
        tasks.holds(&[new], Ok(held(MAX_HELD)));
        assert!(why(&mut tasks, new).contains("too many tasks"));
        assert_eq!(tasks.begun(new), None, "they are read once");
        tasks.holds(&[new], Ok(held(MAX_HELD - 1)));
        assert!(tasks.files(new).unwrap().1.is_ok());

        tasks.suspended(9, true, now);
        assert!(tasks.files(blue).unwrap_err().contains("suspended"));
        tasks.delete(red);
        assert!(tasks.files(red).is_err());
    }

    #[test]
    fn one_idea_is_gone_on_with_and_another_comes_back() {
        let (mut tasks, id, [red, blue], now) = tried();
        tasks.use_idea(blue, now).unwrap();
        assert_eq!(told(&tasks, blue)["name"], "Cell 7");
        assert_eq!(told(&tasks, blue).get("of"), None);
        for other in [id, red] {
            assert_eq!(told(&tasks, other)["of"], blue);
            assert_eq!(told(&tasks, other)["aside"], true);
            let why = tasks.say(other, "x", now).unwrap_err();
            assert!(why.contains("set aside"), "{why}");
            assert!(tasks.use_idea(other, now).is_err());
        }
        assert!(tasks.over.is_empty());
        tasks.bring_back(red, now).unwrap();
        assert!(tasks.bring_back(red, now).is_err());
        assert_eq!(told(&tasks, red).get("of"), None);
        // It is a task of its own, and the others are not.
        assert_eq!(tasks.delete(blue), Some(9));
        assert_eq!(tasks.over, [7]);
        assert!(tasks.has(red) && !tasks.has(id));
        assert_eq!(tasks.delete(red), Some(8));
        assert_eq!(tasks.size, 0);
    }

    #[test]
    fn the_seventeenth_set_aside_ends_the_first() {
        let (mut tasks, id, now) = joined();
        let (mut last, mut cell, mut shown) = (id, 7, vec![]);
        for _ in 0..9 {
            tasks.try_ideas(last, &["a", "b"], now).unwrap();
            let cells = vec![cell + 1, cell + 2];
            let ideas = tasks.tried(last, &["a", "b"], cells, now);
            tasks.goes_on(last, now);
            for &(idea, cell) in &ideas {
                tasks.heard(idea, now).unwrap();
                tasks.hear(idea, output(cell, TURN), now);
            }
            tasks.use_idea(ideas[0].0, now).unwrap();
            shown.push(last);
            (last, cell) = (ideas[0].0, cell + 2);
        }
        // Two each time: the first two went.
        assert_eq!(tasks.over.len(), 2);
        assert!(tasks.over.contains(&7), "{:?}", tasks.over);
        assert!(!tasks.has(id) && tasks.has(last) && tasks.has(shown[1]));
        while tasks.drop_aside() {}
        assert_eq!(tasks.tasks.len(), 1);
        assert!(tasks.has(last));
    }

    #[test]
    fn copies_share_a_model() {
        let (mut tasks, id, [red, blue], now) = tried();
        assert!(tasks.started(id, 7, "/p", Tools::Afresh, now));
        let why = tasks.path(id).unwrap_err();
        assert!(why.contains("“Red”, a copy, is answering"), "{why}");
        for (idea, cell) in [(red, 8), (blue, 9)] {
            tasks.heard(idea, now).unwrap();
            tasks.hear(idea, output(cell, TURN), now);
        }
        assert_eq!(tasks.path(id), Ok(("/p".into(), "m".into())));
        tasks.use_idea(red, now).unwrap();
        tasks.changed(red, "n", now);
        for task in [id, red, blue] {
            assert_eq!(told(&tasks, task)["model"], "n");
        }
        assert_eq!(told(&tasks, red)["family"], id);
        // Those set aside use it too.
        assert_eq!(tasks.users("n").unwrap().len(), 3);
    }

    /// Without a copy the message is given, and why it cannot be stopped is
    /// said; whatever becomes of a turn, its copy is to be ended.
    #[test]
    fn a_copy_is_for_one_turn() {
        let (mut tasks, id, now) = joined();
        let give = given(tasks.say(id, "first", now).unwrap().1);
        tasks.copied(&give, Err("no room".into()), now);
        assert_eq!(told(&tasks, id)["no_stop"], "no room");
        assert_eq!(tasks.stop(id, now), Err("no room".into()));
        tasks.hear(id, output(7, TURN), now);
        assert_eq!(told(&tasks, id)["no_stop"], Value::Null);

        let give = given(tasks.say(id, "refused", now).unwrap().1);
        tasks.copied(&give, Ok(8), now);
        tasks.refused(&give, "no", now);
        assert_eq!(std::mem::take(&mut tasks.over), [8]);
        // It came too late for its turn.
        tasks.copied(&give, Ok(9), now);
        assert_eq!(std::mem::take(&mut tasks.over), [9]);

        let give = given(tasks.say(id, "another needs it", now).unwrap().1);
        assert!(!tasks.make_room(1, |_| 32, now));
        tasks.copied(&give, Ok(10), now);
        assert!(tasks.make_room(32, |_| 32, now));
        assert_eq!(std::mem::take(&mut tasks.over), [10]);
        assert!(tasks.stop(id, now).is_err());
        tasks.hear(id, output(7, TURN), now);

        let give = given(tasks.say(id, "ends", now).unwrap().1);
        tasks.copied(&give, Ok(11), now);
        tasks.ended(id, "killed", now);
        assert_eq!(std::mem::take(&mut tasks.over), [11]);
        let id = tasks.join(12, now).unwrap();
        let give = given(
            tasks
                .hear(id, output(12, READY), now)
                .map_or_else(|| tasks.say(id, "deleted", now).unwrap().1, Then::Give),
        );
        tasks.copied(&give, Ok(13), now);
        assert_eq!(tasks.delete(id), Some(12));
        assert_eq!(tasks.over, [13]);
    }

    /// Only as much is ended as makes the room, copies for Stop before ideas
    /// and those by age, and nothing if all would not be enough.
    #[test]
    fn nothing_is_ended_for_too_little_room() {
        let (mut tasks, id, [red, blue], now) = tried();
        tasks.use_idea(blue, now).unwrap();
        let other = tasks.join(20, now).unwrap();
        let give = given(tasks.say(other, "x", now).unwrap().1);
        tasks.copied(&give, Ok(21), now);
        // The one of 7 was set aside first, then that of 8; 8 has ended.
        let limit = |cell| match cell {
            8 => 0,
            7 | 21 => 32,
            _ => panic!("{cell} is not to be ended"),
        };
        assert!(!tasks.make_room(65, limit, now));
        assert!(tasks.over.is_empty());
        assert!(tasks.has(id) && tasks.has(red));
        assert_eq!(told(&tasks, other)["stop"], true);
        assert!(tasks.make_room(32, limit, now));
        assert_eq!(std::mem::take(&mut tasks.over), [21]);
        assert_eq!(told(&tasks, other)["stop"], Value::Null);
        assert!(tasks.has(id) && tasks.has(red));
        assert!(tasks.make_room(1, limit, now));
        assert_eq!(tasks.over, [7]);
        assert!(!tasks.has(id) && tasks.has(red));
    }

    /// A list that was taken before a task was woken says nothing of it after.
    #[test]
    fn what_was_known_before_a_wake_is_old() {
        let (mut tasks, id, now) = joined();
        let at = |seconds| now + Duration::from_secs(seconds);
        tasks.suspended(7, true, at(1));
        assert!(tasks.is_suspended(id));
        tasks.suspended(7, false, at(3));
        tasks.suspended(7, true, at(2));
        assert!(!tasks.is_suspended(id));
        tasks.suspended(7, true, at(4));
        assert!(tasks.is_suspended(id));
    }

    /// An agent that did not start is said so, with all that waits for it kept
    /// in order: it is given once one starts, whoever asks for it.
    #[test]
    fn what_waits_is_kept_for_an_agent_that_did_not_start() {
        let (mut tasks, now) = (Tasks::default(), Instant::now());
        let id = tasks.new_task("first", now).unwrap();
        tasks.say(id, "second", now).unwrap();
        assert!(!tasks.start(id, now), "one is being started");
        tasks.ended(id, "no room", now);
        assert_eq!(state(&tasks, id), "unstarted");
        let whole: Value = serde_json::from_str(&tasks.whole(now).0).unwrap();
        assert_eq!(whole["tasks"][0]["why"], "no room");
        assert_eq!(tasks.say(id, "third", now).unwrap().1, Then::Start);
        assert_eq!(state(&tasks, id), "working");
        tasks.ended(id, "no room", now);
        assert!(tasks.start(id, now));
        assert!(!tasks.start(id, now), "one is being started");
        assert!(tasks.started(id, 7, "p", Tools::Afresh, now));
        for (text, line) in [("first", READY), ("second", TURN), ("third", TURN)] {
            let give = tasks.hear(id, output(7, line), now).unwrap();
            assert_eq!((give.cell, &*give.text), (7, text));
        }
        let whole: Value = serde_json::from_str(&tasks.whole(now).0).unwrap();
        assert_eq!(whole["tasks"][0]["why"], Value::Null);
    }

    /// A deleted task leaves nothing, whatever comes for it later, and its
    /// number is nobody else's.
    #[test]
    fn a_deleted_task_is_gone() {
        let (mut tasks, id, now) = joined();
        let give = given(tasks.say(id, "first", now).unwrap().1);
        let before = tasks.count();
        assert_eq!(tasks.cell(id), Some(7));
        assert_eq!(tasks.delete(id), Some(7));
        assert_eq!(tasks.changes(before).unwrap(), "{\"gone\":1}");
        assert_eq!(tasks.size, 0);
        assert_eq!(tasks.conversation(id), None);
        assert!(!tasks.has(id) && !tasks.start(id, now));
        assert_eq!(tasks.hear(id, output(7, TURN), now), None);
        assert_eq!(tasks.refused(&give, "no such cell", now), None);
        tasks.ended(id, "killed", now);
        assert!(tasks.say(id, "more", now).is_err());
        assert_eq!(tasks.new_task("another", now).unwrap(), id + 1);
        assert_eq!(tasks.delete(id + 1), None);
        assert!(
            !tasks.started(id + 1, 8, "p", Tools::Afresh, now),
            "its cell is to end"
        );
        assert_eq!(tasks.delete(id), None);
    }

    /// The agent starts once somebody who deletes the task has seen none.
    #[test]
    fn an_agent_that_starts_while_its_task_is_deleted_is_told_of() {
        let (mut tasks, now) = (Tasks::default(), Instant::now());
        let id = tasks.new_task("first", now).unwrap();
        assert_eq!(tasks.cell(id), None);
        assert!(tasks.started(id, 7, "p", Tools::Afresh, now));
        assert_eq!(tasks.delete(id), Some(7));
    }

    /// As many tasks as there may be, deleted, leave room for as many more.
    #[test]
    fn deleted_tasks_leave_room() {
        let (mut tasks, now) = (Tasks::default(), Instant::now());
        for round in 0..2 {
            let ids: Vec<_> = (0..MAX_TASKS)
                .map(|_| tasks.new_task("a", now).unwrap())
                .collect();
            assert!(tasks.new_task("one more", now).is_err(), "round {round}");
            for id in ids {
                tasks.delete(id);
            }
        }
    }

    /// An agent joined in the middle of an answer: its end counts for the
    /// first message, no message is lost, and after a pause all is in step.
    #[test]
    fn a_task_joined_in_an_answer_gets_in_step() {
        let (mut tasks, id, now) = joined();
        given(tasks.say(id, "first", now).unwrap().1);
        let rest = output(7, &format!("rest\n{TURN}"));
        assert_eq!(tasks.hear(id, rest, now), None);
        assert_eq!(state(&tasks, id), "idle");
        let own = output(7, &format!("to first\n{TURN}"));
        assert_eq!(tasks.hear(id, own, now), None);
        given(tasks.say(id, "second", now).unwrap().1);
        let own = output(7, &format!("to second\n{TURN}"));
        assert_eq!(tasks.hear(id, own, now), None);
        assert_eq!(state(&tasks, id), "idle");
        let kinds: Vec<_> = shown(&tasks, id)
            .into_iter()
            .map(|(kind, _)| kind)
            .collect();
        assert_eq!(
            kinds,
            ["you", "text", "turn", "text", "you", "text", "turn"]
        );
    }

    /// Makes `lines` go on with the changes after `seen`, as a browser does.
    fn follow(tasks: &Tasks, seen: u64, lines: &mut Vec<Value>) {
        for change in tasks.changes(seen).unwrap().lines() {
            let change: Value = serde_json::from_str(change).unwrap();
            if change["said"].is_object() {
                lines.push(change["said"].clone());
            }
            let more = &change["more"];
            if more.is_object() {
                let line = lines.iter_mut().find(|l| l["n"] == more["n"]).unwrap();
                let text = line["text"].as_str().unwrap();
                assert_eq!(more["at"], text.encode_utf16().count());
                line["text"] = (text.to_string() + more["text"].as_str().unwrap()).into();
            }
        }
    }

    const THINKS: &str = "\x1ethink The \u{1f331} grows.\n\x1ethink \n\x1ethink  So.\n\x1ereview Why?\n\x1ereview \n";

    /// Spec `streamed-answers`, "Any cut": what a cell prints makes the same
    /// conversation in pieces of any size, in the one a browser follows and in
    /// the one it asks for.
    #[test]
    fn an_answer_in_pieces_is_the_same() {
        let long = "ñ\x1b".repeat(9 << 10);
        let printed = format!(
            "{THINKS}Some \u{1f331}\x1b[2J text\r\n\n  indented\n{WRITES}{long}\n\
             \x1ethink {long}\nlast\n{TURN}"
        );
        let said = |size: usize| {
            let (mut tasks, id, now) = joined();
            given(tasks.say(id, "hello", now).unwrap().1);
            let mut followed = Vec::new();
            for data in printed.as_bytes().chunks(size) {
                let (seen, data) = (tasks.count(), data.to_vec());
                tasks.hear(id, Message::Output { cell: 7, data }, now);
                follow(&tasks, seen, &mut followed);
            }
            let whole: Value = serde_json::from_str(&tasks.conversation(id).unwrap()).unwrap();
            let whole = whole["said"].as_array().unwrap()[1..].to_vec();
            assert_eq!(followed, whole, "in pieces of {size}");
            whole
        };
        let whole = said(printed.len());
        let first = |i: usize| (whole[i]["kind"].clone(), whole[i]["text"].clone());
        assert_eq!(first(0), ("thought".into(), "The \u{1f331} grows.".into()));
        assert_eq!(first(1), ("thought".into(), "".into()));
        assert_eq!(first(3), ("review".into(), "Why?".into()));
        assert_eq!(first(4), ("review".into(), "".into()));
        assert_eq!(
            first(5),
            ("text".into(), "Some \u{1f331}\\u{1b}[2J text".into())
        );
        for size in [1, 2, 3, 7, 1000] {
            assert_eq!(said(size), whole);
        }
    }

    /// The first words are told before the line ends, with when the thinking
    /// began and ended.
    #[test]
    fn words_are_told_as_they_come() {
        let (mut tasks, id, start) = joined();
        given(tasks.say(id, "hello", start).unwrap().1);
        let at = |ms| start + Duration::from_millis(ms);
        for (ms, printed, told) in [
            (
                1000,
                "\x1ethink Let",
                json!({"said": {"task": 1, "n": 3, "kind": "thought",
                "text": "Let", "at_ms": 1000}}),
            ),
            (
                2000,
                " me",
                json!({"more": {"task": 1, "n": 3, "at": 3, "text": " me"}}),
            ),
            (
                2500,
                "\n\x1ethink see",
                json!({"said": {"task": 1, "n": 4, "kind": "thought",
                "text": "see"}}),
            ),
            (
                3000,
                "\nTwo",
                json!({"said": {"task": 1, "n": 5, "kind": "text", "text": "Two",
                "at_ms": 3000}}),
            ),
            (
                3100,
                " words",
                json!({"more": {"task": 1, "n": 5, "at": 3, "text": " words"}}),
            ),
            (
                4000,
                "\n\x1ereview Is it",
                json!({"said": {"task": 1, "n": 6, "kind": "review", "text": "Is it"}}),
            ),
            (
                4100,
                " so?",
                json!({"more": {"task": 1, "n": 6, "at": 5, "text": " so?"}}),
            ),
            (
                4200,
                "\n\x1ethink No",
                json!({"said": {"task": 1, "n": 7, "kind": "thought", "text": "No",
                "at_ms": 4200}}),
            ),
        ] {
            let seen = tasks.count();
            tasks.hear(id, output(7, printed), at(ms));
            let change: Value = serde_json::from_str(&tasks.changes(seen).unwrap()).unwrap();
            assert_eq!(change, told);
        }
    }

    /// Spec `streamed-answers`, "Much thinking": it pushes out what was
    /// thought before, and nothing that was said.
    #[test]
    fn thinking_pushes_out_nothing_that_was_said() {
        let (mut tasks, id, now) = joined();
        tasks.hear(id, output(7, "said\n"), now);
        for _ in 0..40 {
            // Without an end, as well.
            tasks.hear(
                id,
                output(7, &format!("\x1ethink {}", "x".repeat(50_000))),
                now,
            );
            tasks.hear(id, output(7, &"y".repeat(50_000)), now);
            tasks.hear(id, output(7, "\n"), now);
            assert!(tasks.at(id).size <= MAX_TASK);
        }
        let shown = shown(&tasks, id);
        assert_eq!(shown[0], ("text".into(), "said".into()));
        assert!(shown.len() > 10 && !tasks.at(id).cut);
        let held = |l: &VecDeque<Line>| l.iter().map(|l| l.text.len() + LINE).sum::<usize>();
        let all = tasks.size;
        let task = tasks.at(id);
        assert_eq!(task.size, held(&task.said) + held(&task.thoughts));
        assert_eq!(all, task.size);
    }

    /// The oldest lines go first, of the task and of all, and the page is
    /// told.
    #[test]
    fn what_was_said_is_bounded() {
        let (mut tasks, now) = (Tasks::default(), Instant::now());
        let line = format!("{}\n", "x".repeat(60 << 10));
        let ids: Vec<u32> = (0..70).map(|c| tasks.join(c, now).unwrap()).collect();
        for &id in &ids {
            tasks.hear(id, output(id - 1, &format!("first of {id}\n")), now);
            for _ in 0..20 {
                tasks.hear(id, output(id - 1, &line), now);
            }
            assert!(tasks.at(id).size <= MAX_TASK && tasks.at(id).cut);
        }
        let held = |t: &Tasks| t.tasks.iter().map(|t| t.size).sum::<usize>();
        assert!(tasks.size <= MAX_SAID && tasks.size == held(&tasks));
        assert!(tasks.at(1).said.is_empty(), "the oldest of all");
        assert!(tasks.at(70).said.len() > 10);
        let kept: usize = tasks.changes.iter().map(|c| c.len() + LINE).sum();
        assert!(kept <= MAX_CHANGES && kept == tasks.changes_size);
        assert_eq!(tasks.changes(0), None, "too far behind");
        assert_eq!(tasks.changes(tasks.count()).unwrap(), "");
        for c in 70..MAX_TASKS as u32 {
            tasks.join(c, now).unwrap();
        }
        assert!(tasks.join(999, now).is_err());
    }

    /// The whole state and the changes after it make the state there is.
    #[test]
    fn changes_follow_the_whole_state() {
        let (mut tasks, id, now) = joined();
        let (whole, seen) = tasks.whole(now);
        assert!(whole.contains("\"state\":\"idle\""));
        tasks.say(id, "hello", now).unwrap();
        let later = now + Duration::from_millis(1500);
        tasks.hear(id, output(7, &format!("hi\n{TURN}")), later);
        let changes = tasks.changes(seen).unwrap();
        let changes: Vec<Value> = changes
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        let expected = [
            json!({"said": {"task": 1, "n": 1, "kind": "waiting", "text": "hello"}}),
            json!({"said": {"task": 1, "n": 2, "kind": "you", "text": "hello", "was": 1}}),
            json!({"task": {"id": 1, "name": "Cell 7", "state": "working", "busy_ms": 0,
                "answer": 0, "cut": false, "bare": false}}),
            json!({"said": {"task": 1, "n": 3, "kind": "text", "text": "hi"}}),
            json!({"said": {"task": 1, "n": 4, "kind": "turn", "text": "",
                "total_ns": 1_500_000_000_u64, "model_ns": 2_000_000, "agent_ns": 3_000_000}}),
            json!({"task": {"id": 1, "name": "Cell 7", "state": "idle", "busy_ms": null,
                "answer": 4, "cut": false, "bare": false}}),
        ];
        assert_eq!(changes, expected);
    }

    #[test]
    fn the_browsers_are_told_of_an_agent_without_tools() {
        let (mut tasks, now) = (Tasks::default(), Instant::now());
        let id = tasks.new_task("hello", now).unwrap();
        let (whole, seen) = tasks.whole(now);
        assert!(whole.contains("\"bare\":false"));
        tasks.started(id, 7, "p", Tools::None, now);
        assert!(tasks.changes(seen).unwrap().contains("\"bare\":true"));
    }

    /// Writes down what the browsers get while something happens, with the
    /// time between: `cli/page/dev` plays it.
    struct Recorder {
        tasks: Tasks,
        now: Instant,
        /// Of the last line written.
        last: Instant,
        seen: u64,
        out: String,
    }

    impl Recorder {
        fn new(tasks: Tasks, now: Instant) -> Self {
            let (whole, seen) = tasks.whole(now);
            let out = format!("{{\"after\":0,\"event\":{whole}}}\n");
            Recorder {
                tasks,
                now,
                last: now,
                seen,
                out,
            }
        }

        /// `ms` later, cell `cell` of task `id` prints `data`.
        fn prints(&mut self, ms: u64, id: u32, cell: u32, data: &str) {
            self.does(ms, |t, now| _ = t.hear(id, output(cell, data), now));
        }

        fn does(&mut self, ms: u64, what: impl FnOnce(&mut Tasks, Instant)) {
            self.now += Duration::from_millis(ms);
            what(&mut self.tasks, self.now);
            for event in self.tasks.changes(self.seen).unwrap().lines() {
                let after = (self.now - self.last).as_millis();
                self.out += &format!("{{\"after\":{after},\"event\":{event}}}\n");
                self.last = self.now;
            }
            self.seen = self.tasks.count();
        }

        /// Holds what was written against recording `name`.
        fn is(&self, name: &str) {
            let path = format!(
                "{}/page/dev/recordings/{name}.jsonl",
                env!("CARGO_MANIFEST_DIR")
            );
            if std::env::var_os("RHIZO_RECORD").is_some() {
                std::fs::write(&path, &self.out).unwrap();
            }
            assert_eq!(
                std::fs::read_to_string(&path).unwrap(),
                self.out,
                "{path} is not what the server sends: write it again with RHIZO_RECORD=1"
            );
        }
    }

    const WRITES: &str = "  [tool] write_file\n    path:\n      /checkout.py\n    content:\n      \
                          import queue\n      \n      def pay(order):\n          return \
                          queue.add(order)\n  [tool] ->\n      wrote 61 bytes\n";

    /// Spec `web-chat`: a slow answer with a tool's call, a message that
    /// waits, one refused, and an agent with no room to start.
    #[test]
    fn the_recorded_conversation_is_what_the_server_sends() {
        let now = Instant::now();
        let tasks = Tasks {
            fresh: true,
            ..Tasks::default()
        };
        let mut r = Recorder::new(tasks, now);
        let first = "The checkout test fails about one time in five.\nFind out why.";
        r.does(200, |t, now| _ = t.new_task(first, now));
        r.does(0, |t, now| _ = t.started(1, 7, "p", Tools::Afresh, now));
        r.prints(400, 1, 7, READY);
        r.prints(1500, 1, 7, WRITES);
        r.does(500, |t, now| {
            _ = t.say(1, "And run the test ten times.", now)
        });
        let answer = "The payment service sometimes answers late, and checkout gives up \
                      after one try.\nI put the order in a queue instead.\n";
        r.prints(1500, 1, 7, answer);
        r.prints(0, 1, 7, TURN);
        r.prints(2000, 1, 7, "Ten");
        r.prints(20, 1, 7, " of ten");
        r.prints(20, 1, 7, &format!(" pass.\n{TURN}"));
        r.does(500, |t, now| {
            let give = t.say(1, "Write it down for the team.", now).unwrap().1;
            t.refused(&given(give), "not running: the cell is suspended", now);
        });
        r.does(500, |t, now| _ = t.new_task("Look for a race", now));
        let full = Unstarted::Full {
            needs: 64 << 20,
            free: 10 << 20,
            vm: 1024,
        };
        let why = full.words(DELETE);
        r.does(300, |t, now| t.ended(2, &why, now));
        r.is("conversation");
    }

    /// Eight rounds of thinking and a tool before the answer, one of them
    /// failed, and then an answer that the model did not finish.
    #[test]
    fn the_recorded_eight_rounds_are_what_the_server_sends() {
        let now = Instant::now();
        let tasks = Tasks {
            fresh: true,
            ..Tasks::default()
        };
        let mut r = Recorder::new(tasks, now);
        let first = "How many primes are there below a million?";
        r.does(200, |t, now| _ = t.new_task(first, now));
        r.does(0, |t, now| _ = t.started(1, 7, "p", Tools::Afresh, now));
        r.prints(400, 1, 7, READY);
        let sum = "let n = 0;\n      for (let i = 2; i < 100; i++) {\n        \
                   if (prime(i)) n++;\n      }\n      console.log(n);";
        let sieve = "const sieve = new Uint8Array(1e6);\n      console.log(sieve.length);";
        let rounds = [
            (
                "A sieve will do.\nFirst what is there.",
                "list_dir",
                "/",
                "notes.txt",
            ),
            ("There are notes.", "read_file", "/notes.txt", "Use Bun."),
            (
                "Try it below 100.",
                "run_js",
                sum,
                "error: ReferenceError: prime is not defined",
            ),
            (
                "The function is missing.",
                "run_js",
                "globalThis.prime = (n) => n > 1;",
                "",
            ),
            ("Again.", "run_js", sum, "98"),
            (
                "98 is too many: it must divide.",
                "run_js",
                sieve,
                "1000000",
            ),
            (
                "Now count them.",
                "run_js",
                "console.log(count(1e6));",
                "78498",
            ),
            ("Check it.", "run_js", "console.log(count(100));", "25"),
        ];
        for (thought, tool, given, result) in rounds {
            for line in thought.lines() {
                r.prints(350, 1, 7, &format!("\x1ethink {line}\n"));
            }
            r.prints(900, 1, 7, &format!("  [tool] {tool}\n      {given}\n"));
            r.prints(110, 1, 7, &format!("  [tool] ->\n      {result}\n"));
        }
        let answer = "There are **78,498** primes below a million.\n";
        r.prints(1500, 1, 7, &format!("{answer}{TURN}"));
        r.does(500, |t, now| _ = t.say(1, "And below a billion?", now));
        let cut = "[agent] the answer reached the model's limit";
        r.prints(2000, 1, 7, &format!("Let me see: there are\n{cut}\n{TURN}"));
        r.is("eight-rounds");
    }

    #[test]
    fn the_recorded_twenty_tasks_are_what_the_server_sends() {
        let now = Instant::now();
        let mut tasks = Tasks {
            fresh: true,
            ..Tasks::default()
        };
        let names = [
            "Fix the failing test",
            "Write the release notes",
            "Find the slow query",
            "Rename the config option",
            "Explain the borrow error",
            "Add a dark theme",
            "Check the links",
            "Sort imports",
            "Port the script to Rust",
            "Read the crash log",
            "Draft an answer to the issue",
            "Count the unused crates",
            "Try the new parser",
            "Clean the fixtures",
            "Compare both schedulers",
            "Update the guide",
            "Shrink the image",
            "Name the next version",
            "Look for a race",
            "A task whose name is so long that no list of any sensible width could ever show it whole",
        ];
        for (name, cell) in names.iter().zip(1..) {
            let id = tasks.new_task(*name, now).unwrap();
            tasks.started(id, cell, "p", Tools::Afresh, now);
            tasks.hear(id, output(cell, READY), now);
            if id != 1 {
                tasks.hear(id, output(cell, &format!("Done: {name}.\n{TURN}")), now);
            }
        }
        for id in [18, 19] {
            tasks.ended(id, "exited 0", now);
        }
        let mut r = Recorder::new(tasks, now);
        r.prints(4000, 1, 1, &format!("It passes now.\n{TURN}"));
        r.does(3000, |t, now| _ = t.say(5, "Once more, shorter.", now));
        r.is("twenty-tasks");
    }
}
