//! A conversation with agents in cells and its branches (design D1 of
//! `add-web-chat`): what `rhizo chat` shows on a terminal. It sends what is
//! asked to the kernel, and makes events of what comes back. It prints
//! nothing and reads no keyboard.

use super::tools;
use crate::args::Agent;
use crate::client::{Client, Reply, duration};
use crate::gate::Way;
use crate::image::ask;
use crate::unfinished::Unfinished;
use crate::{agent, describe, volume};
use rhizo_control::cell::{Allow, Modules, allow};
use rhizo_control::{
    Body, Budgets, Egress, Error, Limits, MAX_INPUT, Message, OnDeadline, Request, Run, State,
};
use std::collections::{HashMap, HashSet, VecDeque};
use std::time::{Duration, Instant};
use xtask::control::{CHAT_READY, ChatTurn};

/// What the `python` module the static agent adds needs at least, and
/// the module budget `rhizo chat` gives the agent: room for one. A module
/// child shares its template's frames (published) and holds little of its
/// own.
pub const PYTHON_MEMORY: u64 = 32 << 20;
/// Its sockets: the channel to its agent, and one more.
pub const PYTHON_SOCKETS: u32 = 2;
/// The static agent's limits: its module budget, and as much again for
/// itself and its conversation; a module budget needs limited memory,
/// sockets and descendants (one: its module child).
const STATIC_LIMITS: Limits = Limits {
    memory: 2 * PYTHON_MEMORY,
    cpu_ns: u64::MAX,
    sockets: 8,
    cells: 1,
};
/// Its limits without tools: what it has for itself with them, and no child.
const BARE_LIMITS: Limits = Limits {
    memory: PYTHON_MEMORY,
    cells: 0,
    ..STATIC_LIMITS
};
/// The version `rhizo chat` loads it as: the kernel's CPython's.
const PYTHON_VERSION: &str = "3.13";

/// Makes sure the module table holds a `python` module for the static
/// agent's snippets: when none is loaded, the CPython the kernel holds
/// serving `repl:python` (`rhizo_module.py`), frozen where it prints
/// `warm` and loaded unsigned (design D6 of
/// `add-cell-modules`). It comes from no file, so its digest is zero.
/// `false` when the kernel holds no CPython.
fn python_module(client: &mut Client, say: fn(&str)) -> Result<bool, String> {
    if crate::module_cmd::table(client)?
        .iter()
        .any(|m| m.name == b"python")
    {
        return Ok(true);
    }
    let server = Unfinished::new(&client.dir);
    let run = Request::Run(Run {
        image: b"cpython".to_vec(),
        files_from: b"cpython-files".to_vec(),
        argv: [
            "/usr/bin/python3",
            "/app/rhizo_module.py",
            "serve",
            "repl:python",
        ]
        .iter()
        .map(|a| a.as_bytes().to_vec())
        .collect(),
        watch: true,
        ..Run::default()
    });
    let started = server.start(|| match client.call(&run)? {
        Reply {
            id: watch,
            body: Body::Cell(id),
            ..
        } => Ok((id, watch)),
        other => Err(format!("unexpected reply {:?}", other.body)),
    });
    let (id, watch) = match started {
        Err(why) if why.starts_with(Error::NoImage.as_str()) => return Ok(false),
        started => started?,
    };
    crate::build::until(client, id, watch, None, "warm", None)
        .and_then(|_| client.call(&Request::Freeze(id)))
        .and_then(|_| {
            client.call(&Request::LoadModule {
                template: id,
                name: b"python".to_vec(),
                version: PYTHON_VERSION.as_bytes().to_vec(),
                digest: [0; 64],
                unsigned: true,
                egress: Egress::None,
                min: Limits {
                    memory: PYTHON_MEMORY,
                    cpu_ns: u64::MAX,
                    sockets: PYTHON_SOCKETS,
                    cells: 0,
                },
            })
        })
        .map_err(|e| format!("cannot load module python: {e}"))?;
    server.keep();
    say(&format!(
        "loaded module python {PYTHON_VERSION} (unsigned) as template {id}, for the agent's \
         snippets"
    ));
    Ok(true)
}

/// Most of a line that is held until its end tells what it is: past it, it is
/// something said.
pub const MAX_LINE: usize = 64 << 10;

/// Why no agent started.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Unstarted {
    /// The VM, of `vm` MiB, has `free` bytes left of the `needs` an agent has
    /// set aside for it.
    Full {
        needs: u64,
        free: u64,
        vm: u32,
    },
    Other(String),
}

impl Unstarted {
    /// In words for people, `end` being how one of the others is ended.
    pub fn words(&self, end: &str) -> String {
        match self {
            Unstarted::Full { needs, free, vm } => format!(
                "the VM has no memory for one more agent: each takes {} MiB, and {} MiB are \
                 free. {end}, or have a larger VM: `rhizo down`, which ends every conversation, \
                 and then `rhizo up --memory {}` with the options it had",
                needs >> 20,
                free >> 20,
                2 * vm
            ),
            Unstarted::Other(why) => why.clone(),
        }
    }
}

impl From<String> for Unstarted {
    fn from(why: String) -> Self {
        Unstarted::Other(why)
    }
}

/// What a branch, named by its cell, did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    /// Its agent printed `text`, which goes on what it printed last until an
    /// `end` of the line: part of an answer, or a tool's call, whose lines
    /// come whole, unless `kind` says that it is another thing.
    Said {
        cell: u32,
        kind: Kind,
        text: String,
        end: bool,
    },
    /// Its agent proposes the cell of `sheet`, and waits for a line that says
    /// what of it is wrong. Any cell can print this: it grants nothing.
    Proposed {
        cell: u32,
        sheet: String,
    },
    /// What of its last answer it can explain, one thing each, and what the
    /// user may reply: one line without control characters.
    Explain {
        cell: u32,
        text: String,
    },
    Reply {
        cell: u32,
        text: String,
    },
    /// Its agent reads its input from now on.
    Ready {
        cell: u32,
    },
    /// Its tools' cell, behind the channel of this number, is of no use.
    Lost {
        cell: u32,
        channel: u64,
    },
    /// The answer to the message given to it is whole, `total` after it.
    Turn {
        cell: u32,
        total: Duration,
        times: ChatTurn,
    },
    /// Its cell ended.
    Ended {
        cell: u32,
        state: State,
    },
}

/// What a line the agent prints is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Said,
    /// What the model thought before it answered.
    Thought,
    /// What it said of its own work so far, when asked to doubt it.
    Review,
    /// What was wrong in an earlier answer and what is right, a whole line.
    Correction,
    /// It is for `rhizo`, whole.
    Mark,
}

/// How much the answer to a message is to say (change
/// `fit-answers-to-the-reader`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Level {
    Quick,
    #[default]
    Normal,
    Detailed,
}

impl Level {
    pub fn called(name: &str) -> Option<Self> {
        match name {
            "quick" => Some(Self::Quick),
            "normal" => Some(Self::Normal),
            "detailed" => Some(Self::Detailed),
            _ => None,
        }
    }

    /// The line that gives the static agent `text` at this level. Only this
    /// says what level a message is.
    pub fn line(self, text: &str) -> String {
        let text = text.trim_start_matches('\x1e');
        match self {
            Self::Quick => format!("\x1equick {text}\n"),
            Self::Normal => format!("{text}\n"),
            Self::Detailed => format!("\x1edetailed {text}\n"),
        }
    }
}

/// How a line of thinking starts.
const THINK: &str = "\x1ethink ";
/// How a line of a review does.
const REVIEW: &str = "\x1ereview ";
/// How a correction does, and how it reads.
const CORRECTION: &str = "\x1ecorrection ";
pub const CORRECTS: &str = "Correction: ";
/// How a line with a proposal does.
const PROPOSE: &str = "\x1epropose ";
/// How one with a thing to explain does, and with what the user may reply.
const EXPLAIN: &str = "\x1eexplain ";
const REPLY: &str = "\x1ereply ";

impl Kind {
    /// What the line that starts with `text` is, if that says it already. One
    /// that starts with a space may be a tool's: that is told by all of it.
    fn of(text: &str, whole: bool) -> Option<Kind> {
        match text.chars().next() {
            _ if text.starts_with(THINK) => Some(Kind::Thought),
            _ if text.starts_with(REVIEW) => Some(Kind::Review),
            _ if text.starts_with(CORRECTION) => Some(Kind::Correction),
            _ if text.len() > MAX_LINE => Some(Kind::Said),
            Some('\x1e') => whole.then_some(Kind::Mark),
            None | Some(' ') => whole.then_some(Kind::Said),
            _ => Some(Kind::Said),
        }
    }
}

/// The line a cell is printing.
#[derive(Debug, Default)]
struct Partial {
    /// The start of a character.
    bytes: Vec<u8>,
    /// What was not told of the line.
    text: String,
    /// What it is, once that is known.
    kind: Option<Kind>,
}

impl Partial {
    /// Adds `data` to the text, but for a character that is not whole yet.
    fn read(&mut self, data: &[u8]) {
        self.bytes.extend_from_slice(data);
        let bytes = std::mem::take(&mut self.bytes);
        let mut chunks = bytes.utf8_chunks().peekable();
        while let Some(chunk) = chunks.next() {
            self.text += chunk.valid();
            let bad = chunk.invalid();
            // Only at the end can one still become a character.
            let short = std::str::from_utf8(bad).is_err_and(|e| e.error_len().is_none());
            if short && chunks.peek().is_none() {
                self.bytes = bad.to_vec();
            } else if !bad.is_empty() {
                self.text.push(char::REPLACEMENT_CHARACTER);
            }
        }
    }

    /// The next of the text that can be told: what it is, and whether its
    /// line ends there. However the output is cut, it makes the same lines.
    fn next(&mut self) -> Option<(Kind, String, bool)> {
        let end = self.text.find('\n');
        let line = &self.text[..end.unwrap_or(self.text.len())];
        let kind = match self.kind {
            Some(kind) => kind,
            None => {
                let kind = Kind::of(line, end.is_some())?;
                match kind {
                    Kind::Thought => _ = self.text.drain(..THINK.len()),
                    Kind::Review => _ = self.text.drain(..REVIEW.len()),
                    Kind::Correction => self.text.replace_range(..CORRECTION.len(), CORRECTS),
                    _ => {}
                }
                kind
            }
        };
        self.kind = Some(kind);
        let Some(end) = self.text.find('\n') else {
            // It may be of the line's end.
            let held = self.text.ends_with('\r').then(|| self.text.pop());
            let text = std::mem::take(&mut self.text);
            self.text.extend(held.flatten());
            return (!text.is_empty()).then_some((kind, text, false));
        };
        self.kind = None;
        let mut line: String = self.text.drain(..=end).collect();
        line.pop();
        if line.ends_with('\r') {
            line.pop();
        }
        Some((kind, line, true))
    }
}

/// What the kernel says of the branches, made into events.
#[derive(Debug, Default)]
pub struct Heard {
    partial: HashMap<u32, Partial>,
    /// When each branch in a turn got its message.
    pub asked: HashMap<u32, Instant>,
    /// What happened and was not told yet.
    pub events: VecDeque<Event>,
    /// The tools' cells each branch said it lost since its last message.
    lost: HashMap<u32, u32>,
}

/// The tools' cells a branch gets anew for one message. The line that asks for
/// one comes from a cell, which can print it without end.
pub const RENEWALS: u32 = 4;

/// The channel an agent's line gives up, if it is such a line. The host counts
/// channels from 1, one at a time: no true number is past 32 bits.
fn lost(line: &str) -> Option<u64> {
    let number: u32 = line.strip_prefix("\x1etools lost ")?.parse().ok()?;
    Some(number.into())
}

impl Heard {
    /// Branch `cell` is given a message at `now`.
    pub fn ask(&mut self, cell: u32, now: Instant) {
        self.asked.insert(cell, now);
        self.lost.remove(&cell);
    }

    /// Takes `message`, which came at `now`.
    pub fn hear(&mut self, message: Message, now: Instant) -> Result<(), String> {
        match message {
            Message::Output { cell, data } => {
                let partial = self.partial.entry(cell).or_default();
                partial.read(&data);
                while let Some((kind, text, end)) = partial.next() {
                    let event = if kind != Kind::Mark {
                        Event::Said {
                            cell,
                            kind,
                            text,
                            end,
                        }
                    } else if let Some(sheet) = text.strip_prefix(PROPOSE) {
                        let sheet = sheet.into();
                        Event::Proposed { cell, sheet }
                    } else if let Some(text) = text.strip_prefix(EXPLAIN) {
                        let text = text.into();
                        Event::Explain { cell, text }
                    } else if let Some(text) = text.strip_prefix(REPLY) {
                        let text = text.into();
                        Event::Reply { cell, text }
                    } else if text == CHAT_READY {
                        Event::Ready { cell }
                    } else if let Some(times) = ChatTurn::parse(&text) {
                        // One that ends no turn says nothing.
                        let Some(asked) = self.asked.remove(&cell) else {
                            continue;
                        };
                        let total = now.duration_since(asked);
                        Event::Turn { cell, total, times }
                    } else if let Some(channel) = lost(&text) {
                        let lost = self.lost.entry(cell).or_default();
                        *lost = lost.saturating_add(1);
                        if *lost > RENEWALS + 1 {
                            continue;
                        }
                        match *lost <= RENEWALS {
                            true => Event::Lost { cell, channel },
                            false => Event::Said {
                                cell,
                                kind: Kind::Said,
                                text: format!(
                                    "{RENEWALS} tools' cells were lost: no other before the next \
                                     message"
                                ),
                                end: true,
                            },
                        }
                    } else {
                        continue;
                    };
                    self.events.push_back(event);
                }
            }
            Message::Ended { cell, state, .. } => {
                self.partial.remove(&cell);
                self.asked.remove(&cell);
                self.lost.remove(&cell);
                self.events.push_back(Event::Ended { cell, state });
            }
            Message::Failed { error, message, .. } => {
                return Err(format!(
                    "{}: {}",
                    error.as_str(),
                    String::from_utf8_lossy(&message)
                ));
            }
            _ => {}
        }
        Ok(())
    }
}

/// What an agent that only gives something to `rhizo` makes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    /// A sheet, for as long as its owner talks to it.
    Design,
    /// The checks of a program.
    Check,
    /// A program.
    Write,
}

impl Role {
    /// As the agent's program knows it.
    fn name(self) -> &'static str {
        match self {
            Role::Design => "design",
            Role::Check => "check",
            Role::Write => "write",
        }
    }

    fn what(self) -> &'static str {
        match self {
            Role::Design => "the designer of cells",
            Role::Check => "who writes the checks",
            Role::Write => "who writes the program",
        }
    }

    /// The time it has, held by the kernel: a command that is stopped leaves
    /// its agent behind.
    fn time(self) -> Option<u64> {
        (self != Role::Design).then_some(3_600_000_000_000)
    }
}

pub struct Session<'a> {
    client: &'a mut Client,
    /// The branches known to this session, in the order met.
    branches: Vec<u32>,
    /// Cells whose output this session streams.
    watched: HashSet<u32>,
    heard: Heard,
    /// The CPUs of a tools' cell made anew.
    cpus: u32,
}

impl<'a> Session<'a> {
    pub fn new(client: &'a mut Client) -> Self {
        Session {
            client,
            branches: Vec::new(),
            watched: HashSet::new(),
            heard: Heard::default(),
            cpus: tools::SIZE.cpus,
        }
    }

    pub fn client(&mut self) -> &mut Client {
        self.client
    }

    pub fn branches(&self) -> &[u32] {
        &self.branches
    }

    /// Starts an agent in a cell of its own: the new branch, which is
    /// [`Event::Ready`] later, the agent it is and its way to the model. It has
    /// `steps` requests for a message, or its own number of them. Its
    /// answers are for a `page` or a terminal. `say` gets what is done
    /// meanwhile.
    pub fn start(
        &mut self,
        llm: &str,
        model: &str,
        (agent, steps, page): (Agent, Option<u32>, bool),
        say: fn(&str),
    ) -> Result<(u32, Agent, Way), Unstarted> {
        let agent = match agent {
            Agent::Static if !python_module(self.client, say)? => {
                say("no Python in this kernel: the agent has no tools (`--tools none`)");
                Agent::Bare
            }
            agent => agent,
        };
        let warm = match agent {
            Agent::Apart {
                language,
                size,
                yes,
            } => {
                let asked = |question: &str| match yes {
                    true => Ok(Some(true)),
                    false => ask::at_terminal(question),
                };
                let made = tools::template(self.client, language, size.memory, asked, say)?;
                Some((made, size))
            }
            _ => None,
        };
        let way = crate::gate::open(self.client, llm, model)?;
        let url = way.url.as_str();
        let placement = agent::agent_placement(self.client, &way.endpoint)?;
        let words = |words: &[&str]| words.iter().map(|w| w.as_bytes().to_vec()).collect();
        let steps = steps.map(|n| n.to_string());
        let chat = |tools: &[&str]| {
            let steps = steps.iter().flat_map(|n| ["--steps", n]);
            words(
                &[
                    &["chat"][..],
                    if page { &["--page"] } else { &[] },
                    &steps.collect::<Vec<_>>()[..],
                    &[url, model],
                    tools,
                ]
                .concat(),
            )
        };
        let run = match agent {
            Agent::Python => Run {
                image: b"cpython".to_vec(),
                files_from: b"cpython-files".to_vec(),
                argv: words(&["/usr/bin/python3", "/app/agent_chat.py", url, model]),
                input: true,
                placement,
                ..Run::default()
            },
            Agent::Bare => Run {
                image: b"chat".to_vec(),
                argv: chat(&["no-tools"]),
                input: true,
                placement: rhizo_control::Placement {
                    limits: BARE_LIMITS,
                    ..placement
                },
                ..Run::default()
            },
            Agent::Apart { language, size, .. } => Run {
                image: b"chat".to_vec(),
                argv: chat(&[language.word()]),
                input: true,
                placement: rhizo_control::Placement {
                    limits: tools::agent_limits(size.memory, 1),
                    label: language.label().into(),
                    ..placement
                },
                ..Run::default()
            },
            Agent::Static => {
                // The agent may add `python`, unsigned as `rhizo chat` loads it,
                // one at a time, approved by no one.
                let policy = Modules {
                    children: 1,
                    memory: PYTHON_MEMORY,
                    cpu_ns: u64::MAX,
                    sockets: PYTHON_SOCKETS,
                    host: true,
                    entries: vec![Allow {
                        module: b"python".to_vec(),
                        version: Vec::new(),
                        memory: u64::MAX,
                        cpu_ns: u64::MAX,
                        sockets: u32::MAX,
                        flags: allow::UNSIGNED,
                    }],
                };
                let placement = rhizo_control::Placement {
                    limits: STATIC_LIMITS,
                    ..placement
                };
                Run {
                    image: b"chat".to_vec(),
                    argv: chat(&[]),
                    input: true,
                    placement,
                    modules: Some(Box::new(policy)),
                    ..Run::default()
                }
            }
        };
        let what = match agent {
            Agent::Python => "CPython with `agent_chat.py`".into(),
            Agent::Static => "the static agent".into(),
            Agent::Bare => "the static agent without tools".into(),
            Agent::Apart { language, .. } => format!(
                "the static agent, its tools in a cell with {}",
                language.name()
            ),
        };
        let what = format!("{what}, model `{model}` at {llm}");
        let id = self.begin(run, warm, &what, say)?;
        Ok((id, agent, way))
    }

    /// As [`start`](Self::start), an agent that only gives `rhizo` what its
    /// `role` makes, of what `there` is. It has no tools, no files and no child.
    pub fn giver(
        &mut self,
        (llm, model): (&str, &str),
        role: Role,
        there: &str,
        say: fn(&str),
    ) -> Result<(u32, Way), Unstarted> {
        let way = crate::gate::open(self.client, llm, model)?;
        let url = way.url.as_str();
        let placement = agent::agent_placement(self.client, &way.endpoint)?;
        let argv = ["chat", url, model, role.name(), there];
        let run = Run {
            image: b"chat".to_vec(),
            argv: argv.iter().map(|w| w.as_bytes().to_vec()).collect(),
            input: true,
            placement: rhizo_control::Placement {
                limits: BARE_LIMITS,
                ..placement
            },
            budgets: Budgets {
                deadline: role.time().map(|ns| Some((ns, OnDeadline::Kill))),
                ..Budgets::default()
            },
            ..Run::default()
        };
        let what = format!("{}, model `{model}` at {llm}", role.what());
        Ok((self.begin(run, None, &what, say)?, way))
    }

    /// Starts `run`, which is `what`, as a new branch, its tools a copy of the
    /// template in `warm`, if any.
    fn begin(
        &mut self,
        run: Run,
        warm: Option<(u32, tools::Size)>,
        what: &str,
        say: fn(&str),
    ) -> Result<u32, Unstarted> {
        let needs = run.placement.limits.memory;
        let reply = match self.client.call(&Request::Run(run)) {
            Ok(reply) => reply,
            Err(why) => return Err(self.unstarted(needs, why)),
        };
        let &Body::Cell(id) = &reply.body else {
            return Err(format!("unexpected reply {:?}", reply.body).into());
        };
        if let Some((template, size)) = warm {
            self.cpus = size.cpus;
            tools::give(self.client, id, template, size, 1).inspect_err(|_| {
                let _ = self.client.call(&Request::Kill(id));
            })?;
        }
        say(&format!(
            "chat cell {id}: {what}; started in {}",
            reply.timing()
        ));
        self.branches.push(id);
        self.watch(id)?;
        Ok(id)
    }

    /// Why an agent that has `needs` bytes set aside did not start, which the
    /// kernel refused with `why`.
    fn unstarted(&mut self, needs: u64, why: String) -> Unstarted {
        let vm = self.client.info.memory_mib;
        match self.client.call(&Request::Stats).map(|r| r.body) {
            Ok(Body::Stats(s)) if needs != u64::MAX && s.memory_free < needs => Unstarted::Full {
                needs,
                free: s.memory_free,
                vm,
            },
            _ => Unstarted::Other(why),
        }
    }

    /// Makes cell `id` a branch that listens, resuming it if suspended;
    /// returns what to say about that.
    pub fn join(&mut self, id: u32) -> Result<String, String> {
        let resumed = self.wake(id)?;
        if tools::are_apart(self.client, id)? {
            let _held = tools::locked(&self.client.dir)?;
            tools::settle(self.client, id, self.cpus, 0)?;
        }
        if !self.branches.contains(&id) {
            self.branches.push(id);
        }
        self.watch(id)?;
        Ok(resumed)
    }

    /// Streams cell `id`'s output, once.
    fn watch(&mut self, id: u32) -> Result<(), String> {
        if self.watched.insert(id) {
            self.client.send(&Request::Output(id))?;
        }
        Ok(())
    }

    /// The state of each of [`branches`](Self::branches), `None` for one the
    /// kernel forgot, and the reply that told them.
    pub fn states(&mut self) -> Result<(Vec<Option<State>>, Reply), String> {
        let reply = self.client.list(&Request::List)?;
        let Body::List(cells) = &reply.body else {
            return Err(format!("unexpected reply {:?}", reply.body));
        };
        let state = |&id: &u32| cells.iter().find(|c| c.id == id).map(|c| c.state);
        let states = self.branches.iter().map(state).collect();
        Ok((states, reply))
    }

    /// The state of cell `id`, as the kernel lists it.
    fn state(&mut self, id: u32) -> Result<State, String> {
        let reply = self.client.list(&Request::List)?;
        let Body::List(cells) = reply.body else {
            return Err(format!("unexpected reply {:?}", reply.body));
        };
        cells
            .iter()
            .find(|c| c.id == id)
            .map(|c| c.state)
            .ok_or_else(|| format!("no cell {id}"))
    }

    /// Makes cell `id` run: resumes it if suspended; returns what to say
    /// about that.
    pub fn wake(&mut self, id: u32) -> Result<String, String> {
        match self.state(id)? {
            State::Running => Ok(String::new()),
            State::Suspended { .. } => {
                let resume = match tools::are_apart(self.client, id)? {
                    true => Request::ResumeTree(id),
                    false => Request::Resume(id),
                };
                let reply = self.client.call(&resume)?;
                Ok(format!(", resumed in {}", reply.timing()))
            }
            ended => Err(format!("cell {id} {}: nothing to talk to", describe(ended))),
        }
    }

    /// The next thing a branch did.
    pub fn next(&mut self) -> Result<Event, String> {
        loop {
            if let Some(event) = self.heard.events.pop_front() {
                match event {
                    Event::Lost { cell, channel } => {
                        match tools::replace(self.client, cell, self.cpus, channel) {
                            Ok(()) => continue,
                            Err(why) => {
                                return Ok(Event::Said {
                                    cell,
                                    kind: Kind::Said,
                                    text: why,
                                    end: true,
                                });
                            }
                        }
                    }
                    Event::Ended { cell, .. } => _ = self.watched.remove(&cell),
                    _ => {}
                }
                return Ok(event);
            }
            let message = self.client.next()?.1;
            self.heard.hear(message, Instant::now())?;
        }
    }

    /// Gives branch `cell` a message; [`Event::Turn`] ends its answer.
    pub fn send(&mut self, cell: u32, level: Level, text: &str) -> Result<(), String> {
        let data = level.line(text).into_bytes();
        if data.len() > MAX_INPUT {
            return Err("the message is too long for its level".into());
        }
        let asked = Instant::now();
        self.client.call(&Request::Input { cell, data })?;
        self.heard.ask(cell, asked);
        Ok(())
    }

    /// Makes `k` branches that share the conversation of `cell` up to here:
    /// them, and how long it took.
    pub fn fork(&mut self, cell: u32, k: u32) -> Result<(Vec<u32>, String), String> {
        let more = |e: String| match e.starts_with(Error::NoMemory.as_str()) {
            true => format!("{e}: make fewer branches, or a larger VM (`rhizo up --memory`)"),
            false => e,
        };
        let (children, took) = if tools::are_apart(self.client, cell)? {
            if self.heard.asked.contains_key(&cell) {
                return Err("the agent answers: fork it after that".into());
            }
            let _held = tools::locked(&self.client.dir)?;
            let started = Instant::now();
            let children = tools::fork(self.client, cell, k).map_err(more)?;
            (children, duration(started.elapsed().as_nanos() as u64))
        } else {
            let reply = self.client.call(&Request::fork(cell, k)).map_err(more)?;
            let took = reply.timing();
            match reply.body {
                Body::Cells(children) => (children, took),
                other => return Err(format!("unexpected reply {other:?}")),
            }
        };
        self.branches.extend(&children);
        Ok((children, took))
    }

    /// Suspends branch `cell`: the bytes of its snapshot, and the reply.
    pub fn suspend(&mut self, cell: u32) -> Result<(u64, Reply), String> {
        if tools::are_apart(self.client, cell)? {
            let reply = self.client.call(&Request::SuspendTree(cell))?;
            let Some((both, _)) = volume::cells(&reply.body) else {
                return Err(format!("unexpected reply {:?}", reply.body));
            };
            let cells = tools::cells(self.client)?;
            let bytes = cells.iter().filter(|c| both.contains(&c.id));
            let bytes = bytes.map(|c| match c.state {
                State::Suspended { bytes } => bytes,
                _ => 0,
            });
            return Ok((bytes.sum(), reply));
        }
        let reply = self.client.call(&Request::Suspend(cell))?;
        let bytes = match reply.body {
            Body::Bytes(b) => b,
            _ => 0,
        };
        Ok((bytes, reply))
    }

    /// Ends branch `cell` at once.
    pub fn end(&mut self, cell: u32) -> Result<Reply, String> {
        self.client.call(&Request::Kill(cell))
    }

    /// Ends the input of branch `cell`: its agent answers what it has and
    /// ends.
    pub fn close(&mut self, cell: u32) -> Result<(), String> {
        self.client.call(&Request::CloseInput(cell)).map(|_| ())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn output(cell: u32, data: &str) -> Message {
        let data = data.as_bytes().to_vec();
        Message::Output { cell, data }
    }

    fn line(cell: u32, text: &str) -> Event {
        said(cell, Kind::Said, text, true)
    }

    fn said(cell: u32, kind: Kind, text: &str, end: bool) -> Event {
        let text = text.into();
        Event::Said {
            cell,
            kind,
            text,
            end,
        }
    }

    /// Two branches answer at once, in pieces that end anywhere: each has
    /// its own lines, whole, and its own turn with its own time.
    #[test]
    fn branches_answer_at_once() {
        let t0 = Instant::now();
        let at = |ms| t0 + Duration::from_millis(ms);
        let mut heard = Heard::default();
        heard.asked.insert(1, t0);
        heard.asked.insert(2, at(10));
        for (ms, cell, data) in [
            (20, 1, "  [tool] run_py"),
            (21, 2, "two ñ\nand"),
            (22, 1, "thon\n\x1eother\n"),
            (50, 2, " more\n\x1eturn model_ns=5 agent_ns=6\n"),
            (70, 1, "one\n\x1eturn model_ns=7 agent"),
            (80, 1, "_ns=8\n"),
        ] {
            heard.hear(output(cell, data), at(ms)).unwrap();
        }
        let turn = |cell, ms, model_ns, agent_ns| Event::Turn {
            cell,
            total: Duration::from_millis(ms),
            times: ChatTurn { model_ns, agent_ns },
        };
        let expected = [
            line(2, "two ñ"),
            said(2, Kind::Said, "and", false),
            line(1, "  [tool] run_python"),
            line(2, " more"),
            turn(2, 40, 5, 6),
            line(1, "one"),
            turn(1, 80, 7, 8),
        ];
        assert_eq!(Vec::from(heard.events), expected);
    }

    /// What follows a turn's end in the same piece is not lost, and a second
    /// end, which any cell can print, ends nothing.
    #[test]
    fn a_turn_ends_once() {
        let mut heard = Heard::default();
        heard.asked.insert(1, Instant::now());
        let end = "\x1eturn model_ns=1 agent_ns=2\n";
        let data = format!("{CHAT_READY}\n{end}late\n{end}");
        heard.hear(output(1, &data), Instant::now()).unwrap();
        let events = Vec::from(heard.events);
        assert_eq!(events[0], Event::Ready { cell: 1 });
        assert!(matches!(events[1], Event::Turn { cell: 1, .. }));
        assert_eq!(events[2..], [line(1, "late")]);
    }

    /// What an agent says of its tools' cell is no part of its answer, and
    /// only a whole line of its own says it.
    #[test]
    fn a_lost_tools_cell_is_told_apart() {
        let mut heard = Heard::default();
        let said = "\x1etools lost 3\n\x1etools lost\n\x1etools lost x\n a \x1etools lost 4\n\
                    \x1etools lost 18446744073709551615\n\x1etools lost 4294967296\n";
        heard.hear(output(1, said), Instant::now()).unwrap();
        let lost = Event::Lost {
            cell: 1,
            channel: 3,
        };
        let expected = [lost, line(1, " a \u{1e}tools lost 4")];
        assert_eq!(Vec::from(heard.events), expected);
    }

    /// Spec `fitted-answers`: a correction is told apart, in words, and one
    /// line; a message says its level, whatever its text begins with.
    #[test]
    fn a_correction_and_a_level_are_lines_of_their_own() {
        let mut heard = Heard::default();
        for piece in ["\x1ecorr", "ection 4 ->", " 5\nIt is 5.\n"] {
            heard.hear(output(1, piece), Instant::now()).unwrap();
        }
        let expected = [
            (Kind::Correction, "Correction: 4 -> 5".into(), true),
            (Kind::Said, "It is 5.".into(), true),
        ];
        assert_eq!(together(heard.events), expected);

        // What may come next is told by itself, and ends no line of an answer.
        let mut heard = Heard::default();
        let lines = "\x1eexplain How\n\x1ereply Now 6\n\x1eother\n";
        heard.hear(output(1, lines), Instant::now()).unwrap();
        let expected = [
            Event::Explain {
                cell: 1,
                text: "How".into(),
            },
            Event::Reply {
                cell: 1,
                text: "Now 6".into(),
            },
        ];
        assert_eq!(Vec::from(heard.events), expected);

        let line = |level: &str| Level::called(level).unwrap().line("\x1equick a");
        assert_eq!(line("quick"), "\x1equick quick a\n");
        assert_eq!(line("normal"), "quick a\n");
        assert_eq!(line("detailed"), "\x1edetailed quick a\n");
        assert_eq!(Level::called("loud"), None);
    }

    /// A line without an end is not kept, and nothing in it ends a turn.
    #[test]
    fn a_line_without_an_end_is_not_held() {
        let end = "\x1eturn model_ns=1 agent_ns=2";
        for (start, kind) in [
            ("a", Kind::Said),
            (" ", Kind::Said),
            ("\x1e", Kind::Said),
            (THINK, Kind::Thought),
            (REVIEW, Kind::Review),
        ] {
            let mut heard = Heard::default();
            heard.asked.insert(1, Instant::now());
            let long = format!("{start}{}", "ñ".repeat(MAX_LINE));
            for piece in [&long[..], end, "\n", "next\n"] {
                heard.hear(output(1, piece), Instant::now()).unwrap();
                assert!(heard.partial[&1].text.len() <= MAX_LINE);
            }
            assert!(heard.asked.contains_key(&1), "the turn goes on");
            let whole = long + end;
            let whole = match kind {
                Kind::Said => &whole,
                _ => &whole[start.len()..],
            };
            assert_eq!(
                together(heard.events),
                [
                    (kind, whole.into(), true),
                    (Kind::Said, "next".into(), true)
                ]
            );
        }
    }

    /// What was said, each line together: what it is, its text
    /// and whether it ended.
    fn together(events: VecDeque<Event>) -> Vec<(Kind, String, bool)> {
        let mut lines: Vec<(Kind, String, bool)> = Vec::new();
        for event in events {
            let Event::Said {
                kind, text, end, ..
            } = event
            else {
                lines.push((Kind::Mark, format!("{event:?}"), true));
                continue;
            };
            match lines.last_mut() {
                Some(last) if !last.2 => {
                    assert_eq!(last.0, kind, "a line is one thing");
                    last.1 += &text;
                    last.2 = end;
                }
                _ => lines.push((kind, text, end)),
            }
        }
        lines
    }

    /// The first word of a line is told before its end, unless the line may
    /// be another thing.
    #[test]
    fn words_are_told_as_they_come() {
        let mut heard = Heard::default();
        let mut tell = |data: &[u8]| {
            let data = data.to_vec();
            let output = Message::Output { cell: 1, data };
            heard.hear(output, Instant::now()).unwrap();
            Vec::from(std::mem::take(&mut heard.events))
        };
        assert_eq!(tell(b"Two"), [said(1, Kind::Said, "Two", false)]);
        assert_eq!(tell(b" w\xc3"), [said(1, Kind::Said, " w", false)]);
        assert_eq!(tell(b"\xb1\r"), [said(1, Kind::Said, "ñ", false)]);
        assert_eq!(tell(b"\n"), [line(1, "")]);
        assert_eq!(tell(b"\x1ethi"), []);
        assert_eq!(tell(b"nk so"), [said(1, Kind::Thought, "so", false)]);
        assert_eq!(tell(b"\n  [tool]"), [said(1, Kind::Thought, "", true)]);
        assert_eq!(tell(b" x\n"), [line(1, "  [tool] x")]);
    }

    proptest::proptest! {
        /// Any bytes, cut anywhere, are the same lines as whole.
        #[test]
        fn any_cut_tells_the_same(
            parts in proptest::collection::vec(proptest::sample::select(vec![
                &b"a"[..], b" ", b"\n", b"\r", b"\x1e", b"\x1ethink ", b"\x1eready", b"think",
                b"  [tool] x\n", b"\xc3", b"\xb1", b"\xf0\x9f\x8c\xb1", b"\xf0\x9f", b"\xff",
            ]), 0..40),
            cuts in proptest::collection::vec(1..9usize, 1..9),
        ) {
            let all = parts.concat();
            let mut whole = Heard::default();
            let now = Instant::now();
            whole.hear(Message::Output { cell: 1, data: all.clone() }, now).unwrap();
            let mut cut = Heard::default();
            let mut rest = &all[..];
            for size in cuts.iter().cycle() {
                if rest.is_empty() {
                    break;
                }
                let (data, later) = rest.split_at((*size).min(rest.len()));
                cut.hear(Message::Output { cell: 1, data: data.to_vec() }, now).unwrap();
                rest = later;
            }
            proptest::prop_assert_eq!(together(cut.events), together(whole.events));
        }
    }

    /// A branch that ends in a turn ends it: nothing it was asked is left, what
    /// it half said was told, and the others go on.
    #[test]
    fn a_branch_ends_in_its_turn() {
        let mut heard = Heard::default();
        let now = Instant::now();
        heard.asked.insert(1, now);
        heard.asked.insert(2, now);
        heard.hear(output(1, "half"), now).unwrap();
        let state = State::Exited(0);
        let ended = Message::Ended {
            cell: 1,
            state,
            signal: None,
        };
        heard.hear(ended, now).unwrap();
        heard
            .hear(output(2, "\x1eturn model_ns=1 agent_ns=2\n"), now)
            .unwrap();
        assert!(heard.asked.is_empty() && !heard.partial.contains_key(&1));
        let events = Vec::from(heard.events);
        assert_eq!(events[0], said(1, Kind::Said, "half", false));
        assert_eq!(events[1], Event::Ended { cell: 1, state });
        assert!(matches!(events[2], Event::Turn { cell: 2, .. }));
    }
}
