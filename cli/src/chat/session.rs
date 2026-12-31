//! A conversation with agents in cells and its branches (design D1 of
//! `add-web-chat`): what `rhizo chat` shows on a terminal. It sends what is
//! asked to the kernel, and makes events of what comes back. It prints
//! nothing and reads no keyboard.

use crate::args::Agent;
use crate::client::{Client, Reply};
use crate::unfinished::Unfinished;
use crate::{agent, describe};
use rhizo_control::cell::{Allow, Modules, allow};
use rhizo_control::{Body, Egress, Error, Limits, Message, Request, Run, State};
use std::collections::{HashMap, HashSet, VecDeque};
use std::time::{Duration, Instant};
use xtask::control::{CHAT_READY, ChatTurn};
use xtask::vmm::Vmm;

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

/// Most of a line without its end that is held: past it, what came is given
/// as a line, and so is what follows.
const MAX_LINE: usize = 64 << 10;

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
    /// Its agent printed a line: part of an answer, or a tool's call.
    Line { cell: u32, text: String },
    /// Its agent reads its input from now on.
    Ready { cell: u32 },
    /// The answer to the message given to it is whole, `total` after it.
    Turn {
        cell: u32,
        total: Duration,
        times: ChatTurn,
    },
    /// Its cell ended.
    Ended { cell: u32, state: State },
}

/// A cell's output after its last full line.
#[derive(Debug, Default)]
struct Partial {
    data: Vec<u8>,
    /// It goes on a line whose first [`MAX_LINE`] were given.
    goes_on: bool,
}

/// What the kernel says of the branches, made into events.
#[derive(Debug, Default)]
pub struct Heard {
    partial: HashMap<u32, Partial>,
    /// When each branch in a turn got its message.
    pub asked: HashMap<u32, Instant>,
    /// What happened and was not told yet.
    pub events: VecDeque<Event>,
}

/// How much of `buf` makes the next line, and what ends it.
fn line_end(buf: &[u8]) -> Option<(usize, usize)> {
    match buf.iter().position(|&b| b == b'\n') {
        Some(end) if end <= MAX_LINE => Some((end, 1)),
        None if buf.len() <= MAX_LINE => None,
        // Not within a character.
        _ => {
            let whole = |at: &usize| buf[*at] & 0xc0 != 0x80;
            let end = (MAX_LINE - 3..=MAX_LINE).rev().find(whole);
            Some((end.unwrap_or(MAX_LINE), 0))
        }
    }
}

impl Heard {
    /// Takes `message`, which came at `now`.
    pub fn hear(&mut self, message: Message, now: Instant) -> Result<(), String> {
        match message {
            Message::Output { cell, data } => {
                let Partial { data: buf, goes_on } = self.partial.entry(cell).or_default();
                buf.extend_from_slice(&data);
                while let Some((end, newline)) = line_end(buf) {
                    let line: Vec<u8> = buf.drain(..end + newline).collect();
                    let text = String::from_utf8_lossy(&line[..end]).into_owned();
                    // The agent's own lines are whole.
                    let within = std::mem::replace(goes_on, newline == 0);
                    let event = if within {
                        Event::Line { cell, text }
                    } else if text == CHAT_READY {
                        Event::Ready { cell }
                    } else if let Some(times) = ChatTurn::parse(&text) {
                        // One that ends no turn says nothing.
                        let Some(asked) = self.asked.remove(&cell) else {
                            continue;
                        };
                        let total = now.duration_since(asked);
                        Event::Turn { cell, total, times }
                    } else if text.starts_with('\x1e') {
                        continue;
                    } else {
                        Event::Line { cell, text }
                    };
                    self.events.push_back(event);
                }
            }
            Message::Ended { cell, state, .. } => {
                self.partial.remove(&cell);
                self.asked.remove(&cell);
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

pub struct Session<'a> {
    client: &'a mut Client,
    /// The branches known to this session, in the order met.
    branches: Vec<u32>,
    /// Cells whose output this session streams.
    watched: HashSet<u32>,
    heard: Heard,
}

impl<'a> Session<'a> {
    pub fn new(client: &'a mut Client) -> Self {
        Session {
            client,
            branches: Vec::new(),
            watched: HashSet::new(),
            heard: Heard::default(),
        }
    }

    pub fn branches(&self) -> &[u32] {
        &self.branches
    }

    /// Starts an agent in a cell of its own: the new branch, which is
    /// [`Event::Ready`] later, and the agent it is. `say` gets what is done
    /// meanwhile.
    pub fn start(
        &mut self,
        llm: &str,
        model: &str,
        agent: Agent,
        say: fn(&str),
    ) -> Result<(u32, Agent), Unstarted> {
        let endpoint = agent::guest_endpoint(llm, Vmm::parse(&self.client.info.vmm)?)?;
        let url = format!("http://{endpoint}");
        let placement = agent::agent_placement(self.client, &endpoint)?;
        let agent = match agent {
            Agent::Static if !python_module(self.client, say)? => {
                say("no Python in this kernel: the agent has no tools (`--tools none`)");
                Agent::Bare
            }
            agent => agent,
        };
        let words = |words: &[&str]| words.iter().map(|w| w.as_bytes().to_vec()).collect();
        let run = match agent {
            Agent::Python => Run {
                image: b"cpython".to_vec(),
                files_from: b"cpython-files".to_vec(),
                argv: words(&["/usr/bin/python3", "/app/agent_chat.py", &url, model]),
                input: true,
                placement,
                ..Run::default()
            },
            Agent::Bare => Run {
                image: b"chat".to_vec(),
                argv: words(&["chat", &url, model, "no-tools"]),
                input: true,
                placement: rhizo_control::Placement {
                    limits: BARE_LIMITS,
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
                    argv: words(&["chat", &url, model]),
                    input: true,
                    placement,
                    modules: Some(Box::new(policy)),
                    ..Run::default()
                }
            }
        };
        let needs = run.placement.limits.memory;
        let reply = match self.client.call(&Request::Run(run)) {
            Ok(reply) => reply,
            Err(why) => return Err(self.unstarted(needs, why)),
        };
        let &Body::Cell(id) = &reply.body else {
            return Err(format!("unexpected reply {:?}", reply.body).into());
        };
        say(&format!(
            "chat cell {id}: {}, model `{model}` at {url} as the guest sees it; started in {}",
            match agent {
                Agent::Python => "CPython with `agent_chat.py`",
                Agent::Static => "the static agent",
                Agent::Bare => "the static agent without tools",
            },
            reply.timing()
        ));
        self.branches.push(id);
        self.watch(id)?;
        Ok((id, agent))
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
                let reply = self.client.call(&Request::Resume(id))?;
                Ok(format!(", resumed in {}", reply.timing()))
            }
            ended => Err(format!("cell {id} {}: nothing to talk to", describe(ended))),
        }
    }

    /// The next thing a branch did.
    pub fn next(&mut self) -> Result<Event, String> {
        loop {
            if let Some(event) = self.heard.events.pop_front() {
                if let Event::Ended { cell, .. } = event {
                    self.watched.remove(&cell);
                }
                return Ok(event);
            }
            let message = self.client.next()?.1;
            self.heard.hear(message, Instant::now())?;
        }
    }

    /// Gives branch `cell` a message; [`Event::Turn`] ends its answer.
    pub fn send(&mut self, cell: u32, text: &str) -> Result<(), String> {
        let asked = Instant::now();
        self.client.call(&Request::Input {
            cell,
            data: format!("{text}\n").into_bytes(),
        })?;
        self.heard.asked.insert(cell, asked);
        Ok(())
    }

    /// Makes `k` branches that share the conversation of `cell` up to here.
    pub fn fork(&mut self, cell: u32, k: u32) -> Result<(Vec<u32>, Reply), String> {
        let reply = self.client.call(&Request::fork(cell, k)).map_err(|e| {
            match e.starts_with(rhizo_control::Error::NoMemory.as_str()) {
                true => format!("{e}: make fewer branches, or a larger VM (`rhizo up --memory`)"),
                false => e,
            }
        })?;
        let Body::Cells(children) = &reply.body else {
            return Err(format!("unexpected reply {:?}", reply.body));
        };
        let children = children.clone();
        self.branches.extend(&children);
        Ok((children, reply))
    }

    /// Suspends branch `cell`: the bytes of its snapshot, and the reply.
    pub fn suspend(&mut self, cell: u32) -> Result<(u64, Reply), String> {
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
        let text = text.into();
        Event::Line { cell, text }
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
            line(1, "  [tool] run_python"),
            line(2, "and more"),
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

    /// A line without an end is given in pieces, none within a character, and
    /// none of them ends a turn, whatever it holds.
    #[test]
    fn a_line_without_an_end_is_not_held() {
        let mut heard = Heard::default();
        heard.asked.insert(1, Instant::now());
        let end = "\x1eturn model_ns=1 agent_ns=2";
        // What follows it starts a piece, as a line of the agent's would.
        let long = format!("a{}", "ñ".repeat(MAX_LINE - 1));
        let mut all = String::new();
        for piece in [&long[..], end, "\n", "next\n"] {
            heard.hear(output(1, piece), Instant::now()).unwrap();
            assert!(heard.partial[&1].data.len() <= MAX_LINE);
        }
        assert!(heard.asked.contains_key(&1), "the turn goes on");
        assert_eq!(heard.events.pop_back(), Some(line(1, "next")));
        for event in heard.events {
            let Event::Line { text, .. } = event else {
                panic!("{event:?}")
            };
            assert!(text.len() <= MAX_LINE);
            all += &text;
        }
        assert_eq!(all, long + end);
    }

    /// A branch that ends in a turn ends it: nothing it was asked or half
    /// said is left, and the others go on.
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
        assert_eq!(events[0], Event::Ended { cell: 1, state });
        assert!(matches!(events[1], Event::Turn { cell: 2, .. }));
    }
}
