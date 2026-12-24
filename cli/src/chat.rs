//! `rhizo chat`: talk to an agent in a cell (design D5 of
//! `add-interactive-chat`). Each line typed goes to the cell's standard
//! input; the agent (`cells/c/chat.c`, the static agent of design D6 of
//! `add-cell-modules`, or `cells/python/agent_chat.py` with `--agent
//! python`) answers on its output and
//! ends each answer with a line giving its times, which this splits into
//! the model's time and Rhizo's. Commands fork the conversation, switch
//! between its branches, suspend or end it. The kernel only executes: which
//! branch receives input is decided here. Lines are read on a thread of
//! their own, so that one typed while a turn runs is seen at once: it
//! waits for the turn to end, and the chat says so (change
//! `fix-chat-tools`).

use crate::client::{Client, Reply, duration};
use crate::unfinished::Unfinished;
use crate::{agent, args, describe, screen};
use rhizo_control::cell::{Allow, Modules, allow};
use rhizo_control::{Body, Egress, Limits, MAX_INPUT, Message, Request, Run, State};
use std::collections::{HashMap, HashSet};
use std::io::{BufRead, IsTerminal, Write};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Instant;
use xtask::control::{CHAT_READY, ChatTurn};
use xtask::vmm::Vmm;

pub const HELP: &str = "\
Type a message and press Enter: the agent answers, calling its tools (Python
snippets, files) inside the cell. Commands:
  /fork K      Fork the conversation into K new branches (copy-on-write);
               you stay on this one
  /branches    List the branches, their cells and states
  /switch N    Talk to branch (cell) N, resuming it if suspended
  /suspend     Suspend this branch and leave (`rhizo chat N` resumes it)
  /exit        End this branch and leave
  /help        This text
Ctrl-D closes the agent's input: it ends, and so does the chat.";

/// Most branches one `/fork` makes.
const MAX_FORK: u32 = 64;

/// What a line typed in the chat asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Line {
    /// A message for the agent.
    Say(String),
    Fork(u32),
    Branches,
    Switch(u32),
    Suspend,
    Exit,
    Help,
    /// An empty line.
    Nothing,
}

/// Reads one typed line.
pub fn parse_line(line: &str) -> Result<Line, String> {
    let line = line.trim();
    let Some(command) = line.strip_prefix('/') else {
        if line.len() >= MAX_INPUT {
            return Err(format!("a message holds at most {} bytes", MAX_INPUT - 1));
        }
        return Ok(if line.is_empty() {
            Line::Nothing
        } else {
            Line::Say(line.to_string())
        });
    };
    let words: Vec<&str> = command.split_whitespace().collect();
    let number = |what: &str, word: &str| {
        word.parse::<u32>()
            .map_err(|_| format!("{what}: `{word}` is not a number"))
    };
    Ok(match words.as_slice() {
        ["fork", k] => match number("/fork", k)? {
            k @ 1..=MAX_FORK => Line::Fork(k),
            _ => return Err(format!("/fork makes 1 to {MAX_FORK} branches")),
        },
        ["fork"] => Line::Fork(1),
        ["branches"] => Line::Branches,
        ["switch", n] => Line::Switch(number("/switch", n)?),
        ["suspend"] => Line::Suspend,
        ["exit" | "quit"] => Line::Exit,
        ["help"] => Line::Help,
        _ => return Err(format!("unknown command `{line}`: /help lists them")),
    })
}

fn rhizo(text: &str) -> String {
    screen::own(text, screen::stdout())
}

fn say(text: &str) {
    println!("{}", rhizo(text));
}

/// The time split of one turn: the model's, then Rhizo's (everything
/// else), which is the agent's own work in the cell plus the delivery of
/// the message and the answer (kernel, serial line, host).
pub fn turn_line(total_ns: u64, turn: ChatTurn) -> String {
    let rhizo = total_ns.saturating_sub(turn.model_ns);
    let cell = turn.agent_ns.saturating_sub(turn.model_ns);
    format!(
        "model {}, rhizo {} (agent in the cell {}, delivery {})",
        duration(turn.model_ns),
        duration(rhizo),
        duration(cell),
        duration(rhizo.saturating_sub(cell))
    )
}

/// Whether a typed line must wait: while the chat works on a line (a
/// turn, a command) and behind lines typed before it.
#[derive(Debug, Default)]
pub struct Queue {
    busy: bool,
    waiting: usize,
}

impl Queue {
    /// A line was typed: whether it waits.
    pub fn typed(&mut self) -> bool {
        self.waiting += 1;
        self.busy || self.waiting > 1
    }

    /// The chat is done with its line: whether another one is already
    /// waiting (then no prompt is shown for it: it was typed already).
    pub fn done(&mut self) -> bool {
        self.busy = false;
        self.waiting > 0
    }

    /// The chat takes the next line and works on it.
    pub fn take(&mut self) {
        self.waiting -= 1;
        self.busy = true;
    }
}

/// The chat is done with its line: tells `queue` first, then prints
/// `last`, the step's last output (if any), which announces the end of the
/// step, so that a line typed once it shows is not queued (issues #175,
/// #176). Whether another line already waits (then no prompt is shown for
/// it), looked at after `last` is shown.
fn finish(queue: &Mutex<Queue>, last: &str, out: &mut impl Write) -> bool {
    queue.lock().unwrap().done();
    if !last.is_empty() {
        let _ = writeln!(out, "{last}");
        let _ = out.flush();
    }
    queue.lock().unwrap().done()
}

/// Reads typed lines on a thread of their own and sends them, `None` at the
/// end of the input; says at once when a line must wait.
fn typed_lines(queue: Arc<Mutex<Queue>>) -> Receiver<Result<Option<String>, String>> {
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let mut input = std::io::stdin().lock();
        loop {
            let mut line = String::new();
            let read = match input.read_line(&mut line) {
                Ok(0) => Ok(None),
                Ok(_) => {
                    if queue.lock().unwrap().typed() {
                        say("queued for the next turn");
                    }
                    Ok(Some(line))
                }
                Err(e) => Err(e.to_string()),
            };
            let last = !matches!(read, Ok(Some(_)));
            if tx.send(read).is_err() || last {
                return;
            }
        }
    });
    rx
}

struct Session<'a> {
    client: &'a mut Client,
    /// The branch receiving input.
    current: u32,
    /// The branches known to this session, in the order met.
    branches: Vec<u32>,
    /// Cells whose output this session streams.
    watched: HashSet<u32>,
    /// Each cell's output after its last full line.
    partial: HashMap<u32, Vec<u8>>,
}

/// `rhizo chat`: starts or resumes the conversation, then talks.
pub fn run(client: &mut Client, chat: &args::Chat) -> Result<(), String> {
    let mut session = match chat {
        args::Chat::New { llm, model, python } => start(client, llm, model, *python)?,
        args::Chat::Cell(id) => {
            let mut session = Session::new(client, *id);
            let resumed = session.wake(*id)?;
            session.watch(*id)?;
            say(&format!(
                "talking to cell {id}{resumed}; /help for commands"
            ));
            session
        }
    };
    session.talk()
}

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
/// The version `rhizo chat` loads it as: the kernel's CPython's.
const PYTHON_VERSION: &str = "3.13";

/// Makes sure the module table holds a `python` module for the static
/// agent's snippets: when none is loaded, the CPython the kernel holds
/// serving `repl:python` (`rhizo_module.py`), frozen where it prints
/// `warm` and loaded unsigned (design D6 of
/// `add-cell-modules`). It comes from no file, so its digest is zero.
fn python_module(client: &mut Client) -> Result<(), String> {
    if crate::module_cmd::table(client)?
        .iter()
        .any(|m| m.name == b"python")
    {
        return Ok(());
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
    let (id, watch) = server.start(|| match client.call(&run)? {
        Reply {
            id: watch,
            body: Body::Cell(id),
            ..
        } => Ok((id, watch)),
        other => Err(format!("unexpected reply {:?}", other.body)),
    })?;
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
    Ok(())
}

fn start<'a>(
    client: &'a mut Client,
    llm: &str,
    model: &str,
    python: bool,
) -> Result<Session<'a>, String> {
    let t0 = Instant::now();
    let endpoint = agent::guest_endpoint(llm, Vmm::parse(&client.info.vmm)?)?;
    let url = format!("http://{endpoint}");
    let placement = agent::agent_placement(client, &endpoint)?;
    let run = if python {
        Run {
            image: b"cpython".to_vec(),
            files_from: b"cpython-files".to_vec(),
            argv: ["/usr/bin/python3", "/app/agent_chat.py", &url, model]
                .iter()
                .map(|a| a.as_bytes().to_vec())
                .collect(),
            input: true,
            placement,
            ..Run::default()
        }
    } else {
        python_module(client)?;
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
            argv: ["chat", &url, model]
                .iter()
                .map(|a| a.as_bytes().to_vec())
                .collect(),
            input: true,
            placement,
            modules: Some(Box::new(policy)),
            ..Run::default()
        }
    };
    let reply = client.call(&Request::Run(run))?;
    let &Body::Cell(id) = &reply.body else {
        return Err(format!("unexpected reply {:?}", reply.body));
    };
    say(&format!(
        "chat cell {id}: {}, model `{model}` at {url} as the guest sees it; started in {}",
        if python {
            "CPython with `agent_chat.py`"
        } else {
            "the static agent"
        },
        reply.timing()
    ));
    let mut session = Session::new(client, id);
    session.watch(id)?;
    if session.wait(|l| (l == CHAT_READY).then_some(()))?.is_none() {
        return Err(format!("the agent in cell {id} ended before it was ready"));
    }
    say(&format!(
        "ready {} after the request; type a message, /help for commands",
        duration(t0.elapsed().as_nanos() as u64)
    ));
    Ok(session)
}

impl<'a> Session<'a> {
    fn new(client: &'a mut Client, id: u32) -> Self {
        Session {
            client,
            current: id,
            branches: vec![id],
            watched: HashSet::new(),
            partial: HashMap::new(),
        }
    }

    /// Streams cell `id`'s output, once.
    fn watch(&mut self, id: u32) -> Result<(), String> {
        if self.watched.insert(id) {
            self.client.send(&Request::Output(id))?;
        }
        Ok(())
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
    fn wake(&mut self, id: u32) -> Result<String, String> {
        match self.state(id)? {
            State::Running => Ok(String::new()),
            State::Suspended { .. } => {
                let reply = self.client.call(&Request::Resume(id))?;
                Ok(format!(", resumed in {}", reply.timing()))
            }
            ended => Err(format!("cell {id} {}: nothing to talk to", describe(ended))),
        }
    }

    /// Shows the current branch's output until `done` takes one of its
    /// lines; `None` if the branch ended first. Lines of other branches
    /// are shown with their cell; the agent's marker lines are not shown.
    fn wait<T>(&mut self, mut done: impl FnMut(&str) -> Option<T>) -> Result<Option<T>, String> {
        let mut out = std::io::stdout();
        loop {
            match self.client.next()?.1 {
                Message::Output { cell, data } => {
                    let buf = self.partial.entry(cell).or_default();
                    buf.extend_from_slice(&data);
                    let mut lines = Vec::new();
                    while let Some(end) = buf.iter().position(|&b| b == b'\n') {
                        let line: Vec<u8> = buf.drain(..=end).collect();
                        lines.push(String::from_utf8_lossy(&line[..end]).into_owned());
                    }
                    for line in lines {
                        if cell == self.current
                            && let Some(found) = done(&line)
                        {
                            return Ok(Some(found));
                        }
                        if line.starts_with('\x1e') {
                            continue;
                        }
                        let name = (cell != self.current).then(|| format!("[cell {cell}]"));
                        let line = screen::line(name.as_deref(), &line, screen::stdout());
                        let _ = writeln!(out, "{line}");
                    }
                    let _ = out.flush();
                }
                Message::Ended { cell, state, .. } => {
                    self.watched.remove(&cell);
                    say(&format!("cell {cell} {}", describe(state)));
                    if cell == self.current {
                        return Ok(None);
                    }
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
        }
    }

    /// The current branch's name before a typed line.
    fn prompt(&self) -> String {
        screen::tag(&format!("[{}]", self.current), screen::stdout())
    }

    /// Reads lines until the conversation is left.
    fn talk(&mut self) -> Result<(), String> {
        let typed = std::io::stdin().is_terminal();
        let queue = Arc::new(Mutex::new(Queue::default()));
        let lines = typed_lines(queue.clone());
        let mut last = String::new();
        loop {
            let queued = finish(&queue, &last, &mut std::io::stdout());
            if typed && !queued {
                print!("{}> ", self.prompt());
                let _ = std::io::stdout().flush();
            }
            let line = lines.recv().map_err(|e| e.to_string())??;
            let Some(line) = line else {
                // Ctrl-D: the agent reads the end of its input and ends.
                if typed {
                    println!();
                }
                self.client.call(&Request::CloseInput(self.current))?;
                self.wait(|_| None::<()>)?;
                return Ok(());
            };
            queue.lock().unwrap().take();
            match (typed, queued) {
                (true, true) => println!("{}> {}", self.prompt(), line.trim_end()),
                (false, _) => println!("> {}", line.trim_end()),
                (true, false) => {}
            }
            let step = match parse_line(&line) {
                Ok(Line::Nothing) => Ok(Some(String::new())),
                Ok(Line::Help) => Ok(Some(HELP.to_string())),
                Ok(Line::Say(text)) => self.turn(&text),
                Ok(Line::Fork(k)) => self.fork(k),
                Ok(Line::Branches) => self.list(),
                Ok(Line::Switch(id)) => self.switch(id),
                Ok(Line::Suspend) => {
                    let reply = self.client.call(&Request::Suspend(self.current))?;
                    let kib = match reply.body {
                        Body::Bytes(b) => b / 1024,
                        _ => 0,
                    };
                    say(&format!(
                        "suspended cell {} ({kib} KiB snapshot) in {}; `rhizo chat {}` resumes it",
                        self.current,
                        reply.timing(),
                        self.current
                    ));
                    return Ok(());
                }
                Ok(Line::Exit) => {
                    let reply = self.client.call(&Request::Kill(self.current))?;
                    say(&format!(
                        "ended cell {} in {}",
                        self.current,
                        reply.timing()
                    ));
                    let others: Vec<u32> = self
                        .branches
                        .iter()
                        .copied()
                        .filter(|&b| b != self.current)
                        .collect();
                    if !others.is_empty() {
                        say(&format!(
                            "other branches may still run: {others:?} (`rhizo chat N`, `rhizo kill N`)"
                        ));
                    }
                    return Ok(());
                }
                Err(e) => Err(e),
            };
            last = match step {
                Ok(Some(text)) => text,
                Ok(None) => return Ok(()),
                Err(e) => rhizo(&format!("error: {e}")),
            };
        }
    }

    /// One message and its answer. Each step returns its last output, the
    /// line that announces its end, for `talk` to print once the step is
    /// done; `None` if the branch ended.
    fn turn(&mut self, text: &str) -> Result<Option<String>, String> {
        let t0 = Instant::now();
        self.client.call(&Request::Input {
            cell: self.current,
            data: format!("{text}\n").into_bytes(),
        })?;
        Ok(self
            .wait(ChatTurn::parse)?
            .map(|turn| rhizo(&turn_line(t0.elapsed().as_nanos() as u64, turn))))
    }

    fn fork(&mut self, k: u32) -> Result<Option<String>, String> {
        let reply = self
            .client
            .call(&Request::fork(self.current, k))
            .map_err(
                |e| match e.starts_with(rhizo_control::Error::NoMemory.as_str()) {
                    true => {
                        format!("{e}: make fewer branches, or a larger VM (`rhizo up --memory`)")
                    }
                    false => e,
                },
            )?;
        let Body::Cells(children) = &reply.body else {
            return Err(format!("unexpected reply {:?}", reply.body));
        };
        self.branches.extend(children);
        Ok(Some(rhizo(&format!(
            "forked cell {} into {children:?} (copy-on-write, the conversation shared) in {}; \
             still on {}",
            self.current,
            reply.timing(),
            self.current
        ))))
    }

    fn list(&mut self) -> Result<Option<String>, String> {
        let reply = self.client.list(&Request::List)?;
        let Body::List(cells) = &reply.body else {
            return Err(format!("unexpected reply {:?}", reply.body));
        };
        for &b in &self.branches {
            let state = cells
                .iter()
                .find(|c| c.id == b)
                .map_or("forgotten".to_string(), |c| describe(c.state));
            let mark = if b == self.current { '*' } else { ' ' };
            say(&format!("{mark} {b:<6} {state}"));
        }
        Ok(Some(rhizo(&format!(
            "{} branches, listed in {}",
            self.branches.len(),
            reply.timing()
        ))))
    }

    fn switch(&mut self, id: u32) -> Result<Option<String>, String> {
        let resumed = self.wake(id)?;
        if !self.branches.contains(&id) {
            self.branches.push(id);
        }
        self.watch(id)?;
        self.current = id;
        Ok(Some(rhizo(&format!("now talking to cell {id}{resumed}"))))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_are_messages_or_commands() {
        assert_eq!(
            parse_line("hello there\n"),
            Ok(Line::Say("hello there".into()))
        );
        assert_eq!(parse_line("  \n"), Ok(Line::Nothing));
        assert_eq!(parse_line("/fork 3"), Ok(Line::Fork(3)));
        assert_eq!(parse_line("/fork"), Ok(Line::Fork(1)));
        assert_eq!(parse_line("/branches"), Ok(Line::Branches));
        assert_eq!(parse_line("/switch 12\n"), Ok(Line::Switch(12)));
        assert_eq!(parse_line("/suspend"), Ok(Line::Suspend));
        assert_eq!(parse_line("/exit"), Ok(Line::Exit));
        assert_eq!(parse_line("/quit"), Ok(Line::Exit));
        assert_eq!(parse_line("/help"), Ok(Line::Help));
        assert!(parse_line("/fork 0").is_err());
        assert!(parse_line("/fork 65").is_err());
        assert!(parse_line("/fork many").is_err());
        assert!(parse_line("/switch").is_err());
        assert!(parse_line("/switch x").is_err());
        assert!(parse_line("/teleport").is_err());
        assert!(parse_line(&"a".repeat(MAX_INPUT)).is_err());
        assert!(parse_line(&"a".repeat(MAX_INPUT - 1)).is_ok());
    }

    #[test]
    fn lines_typed_while_the_chat_works_wait_without_a_prompt() {
        let mut queue = Queue::default();
        assert!(!queue.done(), "nothing typed: a prompt");
        assert!(!queue.typed(), "typed at the prompt: sent at once");
        queue.take();
        assert!(queue.typed(), "typed during the turn: queued");
        assert!(queue.typed(), "typed behind a queued line: queued");
        assert!(queue.done(), "turn over, a line waits: no prompt");
        queue.take();
        assert!(queue.done(), "the second queued line: still no prompt");
        queue.take();
        assert!(!queue.done(), "nothing waits: a prompt");
        assert!(!queue.typed(), "typed at the prompt again: sent at once");
    }

    /// An output that shows each line to the test and waits until the test
    /// has looked before it goes on.
    struct Shown {
        line: Vec<u8>,
        shown: mpsc::Sender<String>,
        seen: Receiver<()>,
    }

    impl Write for Shown {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.line.extend_from_slice(bytes);
            if self.line.ends_with(b"\n") {
                let line = String::from_utf8(std::mem::take(&mut self.line)).unwrap();
                self.shown.send(line).unwrap();
                self.seen.recv().unwrap();
            }
            Ok(bytes.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn a_line_typed_once_the_end_of_a_turn_shows_is_not_queued() {
        let queue = Arc::new(Mutex::new(Queue::default()));
        assert!(!queue.lock().unwrap().typed());
        queue.lock().unwrap().take();
        let (shown_tx, shown) = mpsc::channel();
        let (seen, seen_rx) = mpsc::channel();
        let chat = {
            let queue = queue.clone();
            thread::spawn(move || {
                let mut out = Shown {
                    line: Vec::new(),
                    shown: shown_tx,
                    seen: seen_rx,
                };
                finish(&queue, "[rhizo] model 8.0 ms", &mut out)
            })
        };
        assert_eq!(shown.recv().unwrap(), "[rhizo] model 8.0 ms\n");
        // Typed the moment the end of the turn shows, before the chat goes on.
        assert!(
            !queue.lock().unwrap().typed(),
            "typed once the turn's end shows: sent, not queued"
        );
        seen.send(()).unwrap();
        assert!(chat.join().unwrap(), "the line typed waits: no prompt");
    }

    #[test]
    fn a_turn_splits_model_and_rhizo_time() {
        let turn = ChatTurn {
            model_ns: 2_000_000_000,
            agent_ns: 2_030_000_000,
        };
        assert_eq!(
            turn_line(2_045_000_000, turn),
            "model 2000.0 ms, rhizo 45.0 ms (agent in the cell 30.0 ms, delivery 15.0 ms)"
        );
        // Clocks of the cell and the host never make a negative time.
        assert!(turn_line(1, turn).contains("rhizo 0 us"));
    }
}
