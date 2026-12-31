//! `rhizo chat`: talk to an agent in a cell (design D5 of
//! `add-interactive-chat`). Each line typed goes to the cell's standard
//! input; the agent (`cells/chat`, the static agent of design D6 of
//! `add-cell-modules`, or `cells/python/agent_chat.py` with `--agent
//! python`) answers on its output and
//! ends each answer with a line giving its times, which this splits into
//! the model's time and Rhizo's. Commands fork the conversation, switch
//! between its branches, suspend or end it. The conversation itself is in
//! [`session`], without the terminal. The kernel only executes: which
//! branch receives input is decided here. Lines are read on a thread of
//! their own, so that one typed while a turn runs is seen at once: it
//! waits for the turn to end, and the chat says so (change
//! `fix-chat-tools`).

pub mod session;
pub mod tools;

use crate::client::{Client, duration};
use crate::{args, describe, screen};
use rhizo_control::MAX_INPUT;
use session::{Event, Kind, Level, Session};
pub use session::{PYTHON_MEMORY, PYTHON_SOCKETS};
use std::collections::HashMap;
use std::io::{BufRead, IsTerminal, Write};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Instant;
use xtask::control::ChatTurn;

pub const HELP: &str = "\
Type a message and press Enter: the agent answers, calling its tools (Python
snippets, files) inside the cell. Commands:
  /fork K      Fork the conversation into K new branches (copy-on-write);
               you stay on this one
  /branches    List the branches, their cells and states
  /switch N    Talk to branch (cell) N, resuming it if suspended
  /suspend     Suspend this branch and leave (`rhizo chat N` resumes it)
  /exit        End this branch and leave
  /level L     Say little (quick), as asked (normal) or more (detailed) from
               the next message on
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
    /// How much the next answers are to say.
    Level(Level),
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
        ["level", level] => match Level::called(level) {
            Some(level) => Line::Level(level),
            None => return Err("/level: quick, normal or detailed".into()),
        },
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

/// What the branches say, as it is written: the current one's words as they
/// come, the lines of others whole.
#[derive(Default)]
struct Words {
    terminal: bool,
    /// The current branch is within a line.
    within: bool,
    /// What it is at that is only told of, if that was the last.
    told: Option<Kind>,
    /// Lines of other branches that go on.
    lines: HashMap<u32, String>,
}

impl Words {
    /// What to write for `text` of cell `cell`, the current branch if `own`.
    fn of(&mut self, cell: u32, own: bool, kind: Kind, text: &str, end: bool) -> String {
        let aside = match kind {
            Kind::Thought => Some("[thinking]"),
            Kind::Review => Some("[reviewing its work]"),
            _ => None,
        };
        if !own {
            if aside.is_some() {
                return String::new();
            }
            let line = self.lines.entry(cell).or_default();
            line.push_str(text);
            // One without an end is not held.
            if !end && line.len() < session::MAX_LINE {
                return String::new();
            }
            return self.held(cell);
        }
        // All of it would push the conversation away.
        if let Some(tag) = aside {
            return match self.told.replace(kind) == Some(kind) {
                true => String::new(),
                false => format!("{}\n", screen::tag(tag, self.terminal)),
            };
        }
        self.told = None;
        // From when it was another's.
        let before = self.lines.remove(&cell).unwrap_or_default();
        let mut shown = screen::line(None, &(before + text), self.terminal);
        self.within = !end && (self.within || !shown.is_empty());
        if end {
            shown.push('\n');
        }
        shown
    }

    /// The line of another branch, whole or not.
    fn held(&mut self, cell: u32) -> String {
        let line = self.lines.remove(&cell).unwrap_or_default();
        let line = screen::line(Some(&format!("[cell {cell}]")), &line, self.terminal);
        format!("{}{line}\n", self.fresh_line())
    }

    /// What to write before saying that `cell` ended: the line it was within
    /// has no end.
    fn ended(&mut self, cell: u32) -> String {
        match self.lines.contains_key(&cell) {
            true => self.held(cell),
            false => self.fresh_line().into(),
        }
    }

    /// What ends the line the current branch is within, for another's.
    fn fresh_line(&mut self) -> &'static str {
        match std::mem::take(&mut self.within) {
            true => "\n",
            false => "",
        }
    }
}

/// The conversation on the terminal.
struct Chat<'a> {
    session: Session<'a>,
    words: Words,
    /// The branch receiving input.
    current: u32,
    /// Of what is typed next.
    level: Level,
}

/// `rhizo chat`: starts or resumes the conversation, then talks.
pub fn run(client: &mut Client, chat: &args::Chat) -> Result<(), String> {
    let mut session = Session::new(client);
    match chat {
        args::Chat::New {
            llm,
            model,
            agent,
            steps,
        } => {
            let t0 = Instant::now();
            let started = session.start(llm, model, (*agent, *steps, false), say);
            let (current, ..) = started.map_err(|e| e.words("End one with `rhizo kill N`"))?;
            let mut chat = Chat::new(session, current);
            if (chat.show(|e| matches!(e, Event::Ready { .. }))?).is_none() {
                return Err(format!(
                    "the agent in cell {current} ended before it was ready"
                ));
            }
            say(&format!(
                "ready {} after the request; type a message, /help for commands; Ctrl-C leaves \
                 the cell running (`rhizo kill {current}` ends it)",
                duration(t0.elapsed().as_nanos() as u64)
            ));
            chat.talk()
        }
        &args::Chat::Cell(current) => {
            let resumed = session.join(current)?;
            say(&format!(
                "talking to cell {current}{resumed}; /help for commands"
            ));
            Chat::new(session, current).talk()
        }
    }
}

impl<'a> Chat<'a> {
    fn new(session: Session<'a>, current: u32) -> Self {
        let words = Words {
            terminal: screen::stdout(),
            ..Words::default()
        };
        Chat {
            session,
            words,
            current,
            level: Level::default(),
        }
    }

    /// Shows what the branches do until the current one does what `done`
    /// looks for, which is returned; `None` if it ended first. Lines of
    /// other branches are shown with their cell.
    fn show(&mut self, done: impl Fn(&Event) -> bool) -> Result<Option<Event>, String> {
        let mut out = std::io::stdout();
        loop {
            let event = self.session.next()?;
            match &event {
                Event::Said {
                    cell,
                    kind,
                    text,
                    end,
                } => {
                    let own = *cell == self.current;
                    let shown = self.words.of(*cell, own, *kind, text, *end);
                    let _ = write!(out, "{shown}");
                    let _ = out.flush();
                }
                Event::Ended { cell, state } => {
                    print!("{}", self.words.ended(*cell));
                    say(&format!("cell {cell} {}", describe(*state)));
                    if *cell == self.current {
                        return Ok(None);
                    }
                }
                // Only the page has a form for it.
                Event::Proposed { .. } | Event::Explain { .. } | Event::Reply { .. } => {}
                Event::Lost { .. } => {} // the session sees to it
                Event::Ready { cell } | Event::Turn { cell, .. } => {
                    if *cell == self.current && done(&event) {
                        return Ok(Some(event));
                    }
                }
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
                self.session.close(self.current)?;
                self.show(|_| false)?;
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
                Ok(Line::Level(level)) => {
                    self.level = level;
                    Ok(Some(String::new()))
                }
                Ok(Line::Fork(k)) => self.fork(k),
                Ok(Line::Branches) => self.list(),
                Ok(Line::Switch(id)) => self.switch(id),
                Ok(Line::Suspend) => match self.session.suspend(self.current) {
                    Ok((bytes, reply)) => {
                        say(&format!(
                            "suspended cell {} ({} KiB snapshot) in {}; `rhizo chat {}` resumes it",
                            self.current,
                            bytes / 1024,
                            reply.timing(),
                            self.current
                        ));
                        return Ok(());
                    }
                    // The chat goes on.
                    Err(e) => Err(e),
                },
                Ok(Line::Exit) => {
                    let reply = self.session.end(self.current)?;
                    say(&format!(
                        "ended cell {} in {}",
                        self.current,
                        reply.timing()
                    ));
                    let others: Vec<u32> = self
                        .session
                        .branches()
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
        self.session.send(self.current, self.level, text)?;
        let end = self.show(|e| matches!(e, Event::Turn { .. }))?;
        Ok(end.map(|e| match e {
            Event::Turn { total, times, .. } => rhizo(&turn_line(total.as_nanos() as u64, times)),
            _ => String::new(),
        }))
    }

    fn fork(&mut self, k: u32) -> Result<Option<String>, String> {
        let (children, took) = self.session.fork(self.current, k)?;
        Ok(Some(rhizo(&format!(
            "forked cell {} into {children:?} (copy-on-write, the conversation shared) in {took}; \
             still on {}",
            self.current, self.current
        ))))
    }

    fn list(&mut self) -> Result<Option<String>, String> {
        let (states, reply) = self.session.states()?;
        for (&b, state) in self.session.branches().iter().zip(&states) {
            let state = state.map_or("forgotten".to_string(), describe);
            let mark = if b == self.current { '*' } else { ' ' };
            say(&format!("{mark} {b:<6} {state}"));
        }
        Ok(Some(rhizo(&format!(
            "{} branches, listed in {}",
            states.len(),
            reply.timing()
        ))))
    }

    fn switch(&mut self, id: u32) -> Result<Option<String>, String> {
        let resumed = self.session.join(id)?;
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
        let quick = Ok(Line::Level(Level::Quick));
        assert_eq!(parse_line("/level quick"), quick);
        assert!(parse_line("/level").is_err());
        assert!(parse_line("/level loud").is_err());
        assert!(parse_line("/fork 0").is_err());
        assert!(parse_line("/fork 65").is_err());
        assert!(parse_line("/fork many").is_err());
        assert!(parse_line("/switch").is_err());
        assert!(parse_line("/switch x").is_err());
        assert!(parse_line("/teleport").is_err());
        assert!(parse_line(&"a".repeat(MAX_INPUT)).is_err());
        assert!(parse_line(&"a".repeat(MAX_INPUT - 1)).is_ok());
    }

    /// The words of the current branch come as they are, thinking and a
    /// review are only told of, and another branch's line breaks none.
    #[test]
    fn words_are_written_as_they_come() {
        let mut words = Words::default();
        let (said, thought, review) = (Kind::Said, Kind::Thought, Kind::Review);
        for (cell, kind, text, end, shown) in [
            (1, thought, "Let", false, "[thinking]\n"),
            (1, thought, " me", true, ""),
            (1, thought, "see", true, ""),
            (1, said, "Two", false, "Two"),
            (2, said, "fo", false, ""),
            (2, thought, "hm", true, ""),
            (2, said, "ur", true, "\n[cell 2] four\n"),
            (1, said, " words", false, " words"),
            (1, said, "", true, "\n"),
            (1, said, "", true, "\n"),
            (1, thought, "again", true, "[thinking]\n"),
            (1, review, "Is", false, "[reviewing its work]\n"),
            (1, review, " it", true, ""),
            (1, review, "so?", true, ""),
            (2, review, "hm", true, ""),
            (1, thought, "yes", true, "[thinking]\n"),
        ] {
            assert_eq!(words.of(cell, cell == 1, kind, text, end), shown, "{text}");
        }
        assert_eq!(words.fresh_line(), "");
        words.of(2, false, said, "half ", false);
        assert_eq!(words.of(2, true, said, "a line", false), "half a line");
        words.of(3, false, said, "cut", false);
        assert_eq!(words.ended(3), "\n[cell 3] cut\n");
        assert_eq!(words.ended(3), "");
        words.of(2, true, said, "more", false);
        assert_eq!(words.ended(4), "\n");
        let without_end = words.of(3, false, said, &"x".repeat(70_000), false);
        assert!(without_end.len() > 70_000 && words.lines.is_empty());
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
