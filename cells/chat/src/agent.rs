//! The conversation: what the user types, the model's answers and its
//! tool calls.

use crate::far::Far;
use crate::http::{BODY, Failure, too_long};
use crate::json::{self, Json};
use crate::model::Model;
use crate::repeats::{self, Repeats};
use crate::review::{self, Pace};
use crate::skills::{READ_SKILL, Skills};
use crate::tools::{self, Tool, Tools, as_text};
use std::io::{self, BufRead, Write};
use std::ops::Range;
use std::time::Instant;

/// Most model requests per message unless [`run`] is told another number: each
/// round of tools is one, and the last offers none.
pub const STEPS: u32 = 30;
/// Most of them that only ask again, as a call could not be read.
const AGAINS: u32 = 6;
/// Most bytes of thinking and text in one answer, some 30,000 tokens.
const ANSWER: usize = 128 << 10;
/// Most bytes read in search of calls in one text.
const SEARCHED: usize = 16 << 20;
/// Most bytes of a failure that are shown.
const SHOWN: usize = 300;

/// An answer's end is looked at after each so many bytes.
const LOOK: usize = 1 << 10;

/// What `\x1eready`, `\x1eturn`, [`THINK`] and [`LOST`] start with, by which
/// `rhizo` knows them.
const MARK: u8 = 0x1e;
/// What a line of the model's thinking starts with.
const THINK: &[u8] = b"\x1ethink ";

/// The host's fake model (`xtask/src/fake_api.rs`) knows the agent by
/// "inside an isolated Rhizo cell".
const SYSTEM: &[u8] = b"You are a helpful agent running inside an isolated Rhizo cell. Your tools run inside the cell: Python snippets, and files in its own file system. Use them when they help, then answer briefly.";
/// With a tools' cell the model reads one of these first, by its name, as
/// OpenCode chooses: `cargo xtask opencode` makes them of its files.
const GPT: &[u8] = include_bytes!("../words/gpt.txt");
const BASE: &[u8] = include_bytes!("../words/base.txt");
/// Then where its tools are.
const BUN: &[u8] = b"# Tools\nYour tools run in a cell of their own beside it: JavaScript snippets, and files in its own file system. Use them when they help. ";
const PYTHON: &[u8] = b"# Tools\nYour tools run in a cell of their own beside it: Python snippets, and files in its own file system. Use them when they help. ";
/// How to go about it, after either.
const HOW: &[u8] = b"First think what the task needs and which way gets there most directly. Then let the code do the whole of it: with what the language already has, or with a program of your own that finds the result, not with one guess after another. If a way gets you no nearer, look for another one instead of repeating it. Read what each result tells you, and as soon as you have what was asked, answer briefly. Keep your reasoning in your thinking: what you write is the answer, in the user's language. Say in it what you rounded, left out or took for granted.";
/// The same without any tool.
const BARE: &[u8] = b"You are a helpful agent running inside an isolated Rhizo cell. You have no tools: answer from what you know and what was said, briefly.";

/// With skills and no other tool.
const SKILLED: &[u8] = b"You are a helpful agent running inside an isolated Rhizo cell. Answer from what you know and what was said, briefly.";

/// The designer's (design D8 of `add-cell-creator`), before what there is.
const DESIGNER: &[u8] = b"You run inside an isolated Rhizo cell and prepare another one for the user. A cell is a small closed computer that runs one program. When the user says what they need, call propose with it: they see what the cell gets and decide, and you make nothing yourself. Leave out what they did not ask for: it is then closed or low (no network, 128M of memory, 1 CPU, 10m of CPU time, ends after 24h). Propose network only if they ask for it. If it needs a program longer than a line or two, do not write it: give in write the path of its file, such as /main.py, and the same path in args, and others write and test it. You cannot give it their files: say which one they are to add. Ask a question only if you cannot tell what the cell is for. Answer briefly.\n\nWhat there is:\n";

/// The one tool of the designer: a line for `rhizo`, which answers with one.
/// What it proposes grants nothing.
const PROPOSE: Tool = Tool {
    name: "propose",
    params: &[],
    told: r#"{"type": "function", "function": {"name": "propose", "description": "Propose the cell to the user. Give a program or an image, not both, and only from the list you were given.", "parameters": {"type": "object", "properties": {"name": {"type": "string", "description": "One word for it."}, "purpose": {"type": "string", "description": "What it is for, in one sentence."}, "program": {"type": "string", "description": "A program of the list, such as python."}, "image": {"type": "string", "description": "An image of the list."}, "args": {"type": "array", "items": {"type": "string"}, "description": "The arguments of the program, for python such as -c and then the code."}, "memory": {"type": "string", "description": "Such as 256M."}, "cpus": {"type": "string", "description": "Such as 0.5 or 2."}, "cpu-time": {"type": "string", "description": "Such as 10m."}, "network": {"type": "string", "description": "none, full, or an address such as tcp:1.2.3.4:443."}, "write": {"type": "string", "description": "The path in the cell of a program that is still to be written, such as /main.py."}, "ends": {"type": "string", "description": "After how long it is ended, such as 24h."}}, "required": ["name", "purpose"]}}}"#,
};
/// Who writes a program's checks (design D9), before what is known of it.
const CHECKER: &[u8] = b"You run inside an isolated Rhizo cell. Somebody else will write a program from the text below; you write its checks before that. Call checks once, with two to five of them. Each gives the program a short input and says exactly all it must print, which you work out yourself, step by step: so keep them small. Make one of them an unusual input, such as an empty one, if the text says what happens then. For each file that the program reads, make up short data: all the checks use the same. If you are told that something is wrong, correct it and call checks again.\n\n";
/// Who writes the program.
const WRITER: &[u8] = b"You run inside an isolated Rhizo cell and write a program, which is one file. Call write with the whole text of the file. It is run as said below, without network and with nothing installed besides. It reads its input from the standard input until its end, and prints what is asked and nothing else. It is then checked. If you are told what failed, correct the program and call write again with the whole of it.\n\n";

const CHECKS: Tool = Tool {
    name: "checks",
    params: &[],
    told: r#"{"type": "function", "function": {"name": "checks", "description": "Give the checks of the program.", "parameters": {"type": "object", "properties": {"checks": {"type": "array", "items": {"type": "object", "properties": {"input": {"type": "string", "description": "What the program reads from its standard input."}, "prints": {"type": "string", "description": "Exactly all that it must print."}, "exit": {"type": "integer", "description": "Its exit code: 0 unless it is to fail."}}, "required": ["input", "prints"]}}, "data": {"type": "array", "items": {"type": "object", "properties": {"at": {"type": "string", "description": "The path of a file that the program reads."}, "holds": {"type": "string", "description": "Short made-up data in it."}}, "required": ["at", "holds"]}}}, "required": ["checks"]}}}"#,
};
const WRITE: Tool = Tool {
    name: "write",
    params: &[],
    told: r#"{"type": "function", "function": {"name": "write", "description": "Give the whole program.", "parameters": {"type": "object", "properties": {"text": {"type": "string", "description": "The whole text of its file."}}, "required": ["text"]}}}"#,
};

/// What an agent that only gives something to `rhizo` is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    Design,
    Check,
    Write,
}

impl Role {
    /// The role that `rhizo` calls `name`.
    pub fn of(name: &[u8]) -> Option<Self> {
        match name {
            b"design" => Some(Self::Design),
            b"check" => Some(Self::Check),
            b"write" => Some(Self::Write),
            _ => None,
        }
    }

    fn parts(self) -> (&'static [u8], Tool) {
        match self {
            Self::Design => (DESIGNER, PROPOSE),
            Self::Check => (CHECKER, CHECKS),
            Self::Write => (WRITER, WRITE),
        }
    }
}

/// What the model reads after the results of the last round of tools.
const LAST: &[u8] =
    b"\n[no more tool calls for this message: answer now with what you have, and say what you did, what is missing and what to do next]";
/// What it reads if they do not fit.
const NO_ROOM: &[u8] =
    b"[not from the user: there is no room for the results of the last calls, and no more tool calls for this message: answer now with what you have, and say what you did, what is missing and what to do next]";

/// What Ollama says, for a whole request, of a call whose arguments the model
/// wrote as no JSON, and what the model is told of it: asked again it mostly
/// writes them well.
const UNREADABLE: &[u8] = b"error parsing tool call";
const AGAIN: &[u8] = b"[not from the user: your last tool call could not be read, as its arguments were not a JSON object. Nothing ran. Call the tool again with its arguments as JSON, or answer.]";

/// What Ollama says of an answer that it stopped, as one word came again and
/// again.
const REPEATS: &[u8] = b"token repeat limit";
/// What the model is told of an answer that went round, and of an empty one.
const ROUND: &[u8] = b"[not from the user: your last answer was stopped, as it repeated the same text without end. Answer again, briefly, and give what is very long, such as a number of many digits, in a short form.]";
const EMPTY: &[u8] =
    b"[not from the user: your last message was empty. Go on with the task, or write your answer.]";

/// What each line of a review starts with.
const REVIEW: &[u8] = b"\x1ereview ";

/// How an answer is laid out, for who reads it (change
/// `fit-answers-to-the-reader`): after the instructions of every chat.
const LAID_OUT: &[u8] = b"\n\n# Answers\nBegin an answer with its outcome: one or two sentences that can be read alone, without a greeting or an account of what you did. Put the detail after an empty line, and only what the user needs. If something in an earlier answer of yours was wrong, check it, and then begin the answer with one line: [correction] what was wrong -> what is right. Never correct it in passing.\nIf the answer may have changed since you learned it, such as the latest version of something, and you did not look it up, say so and until when you know. Do not make up figures. The words of a book, a law, a song or a person are quoted only if you know each of them or have read them now: give no more than you know, and say that the rest is from memory and may differ. Say nothing twice.\nTake a question in its plainest sense. If it has no answer as you read it, you misread it: read it again. If it can mean two things, answer the likelier and give the other in one line.\nTo explain something, begin with the idea in plain words and an example; leave out history and other parts that they did not ask for.\nGive what they asked for at the step and over the time that they said; if you cannot, begin with that. Name a source only if you read it now. 10^9 is mil millones in Spanish, not billones.\nAnswer in the language of the user's last message, whatever the language of these instructions, of code and of files.";

/// How much a message's answer is to say: what its line starts with, after
/// [`MARK`], and what the model reads after the message. Without one, nothing.
const LEVELS: [(&[u8], &[u8]); 2] = [
    (b"quick ", b"\n\n[not from the user: they are in a hurry. Answer with the outcome alone, in two sentences if they do, and say in them what you rounded, assumed or did not do.]"),
    (b"detailed ", b"\n\n[not from the user: they want the detail. After the outcome explain how you got there, what you checked, and what other ways there are.]"),
];

/// How a model marks a correction, and how it is given to `rhizo`: a line of
/// so many bytes at most.
const CORRECTS: &[u8] = b"[correction] ";
const CORRECTION: &[u8] = b"\x1ecorrection ";
const CORRECTED: usize = 300;

/// What a model may add on the page of `rhizo web` (changes `draw-answers`,
/// `fit-answers-to-the-reader`), which a terminal does not show: drawings, and
/// the lines of [`NEXT`]. The second goes with a quick message.
const PAGE: &[u8] = b"\n\n# Drawings\nThe user reads you on a page that can draw. Most answers need no drawing, title or list: draw only what is sooner seen than read. After the outcome in words, choose the form by what must be clear:\n- what is new or differs between versions: a change figure, or a table with a column for each version\n- what to choose: an options figure\n- loose features or reasons: a short list, never boxes joined by arrows\n- many figures: a chart alone, whose reader can open its table\n- a letter or a translation: the text alone\nOne drawing an answer or slide, not said again in words.\nIf they speak of a drawing of yours, write its whole block again with the same title and what they ask.\n```chart\n{\"type\": \"line\", \"title\": \"People\", \"unit\": \"M\", \"x\": [\"1950\", \"2020\"], \"series\": [{\"name\": \"World\", \"y\": [2500, 7800]}, {\"name\": \"Spain\", \"y\": [28, null], \"right\": true, \"color\": \"red\"}], \"look\": \"2020\"}\n```\nIts type is bar, line, point or heat (a row for each series). x is always the list of places and y of values. In a series, right gives a line of another size its own axis; color is blue, orange, teal, amber, pink, green or red; \"type\": \"line\" goes over bars. \"index\": true begins each line at 100, to compare growth; \"stack\": true is for parts of a whole; look is what matters; \"notes\": {\"B\": \"why\"} says why a place is as it is.\n```figure\n{\"type\": \"steps\", \"title\": \"How it is found\", \"items\": [{\"name\": \"Read the file\", \"text\": \"All its lines\", \"result\": \"1200\"}, {\"name\": \"Leave out the repeated\", \"result\": \"1150\"}]}\n```\nIts type is steps (only what you did, with what each gave), guide (what the user is to do; run is what to type, check how they know that it worked), options (good and bad are lists, best is true for one), change (before, after), time (from, to), parts (items within items) or play (how something moves), whose items are moments:\n{\"text\": \"Ann goes in\", \"rows\": {\"Waiting\": [\"Bob\"], \"Inside\": [\"Ann\"]}, \"on\": [\"Ann\"]}\nHow things connect is a ```mermaid flowchart whose arrows each say what they do; who says what to whom, a sequenceDiagram.\nA name may begin with a picture: icon:user, agent, model, tool, file, folder, database, server, vm, web, network, lock, key, clock, terminal, memory, cpu, disk, message, money or warning.\nA picture that your code wrote shows as ![what is in it](/path.png): do not say where it is.\nWhat is explained in stages may go in 2 to 8 slides, each after a line:\n[slide] It comes in\nthen its drawing, table or list, and a sentence or two.\n\nIf there is one thing that the user is likely to write next, end with a line of it, in their words: [reply] Do it for the other file too";
const EXPLAIN: &[u8] = b"\n\n[not from the user: after the outcome add two or three lines, each with one thing about this very answer that they may want explained, in their language and at most six words: [explain] How you got there]";

/// After every message on a page, whose drawings are asked for with English
/// examples: a small model followed those, and mixed two languages.
const TONGUE: &[u8] = b"\n\n[not from the user: write all of the answer in the language of their message, titles, slides and drawings too, unless they ask for another. If a few sentences answer them, as with a greeting, a joke or a quotation, write those alone, with no title, drawing or slide.";

/// How the lines that end an answer with what may come next start, as a model
/// writes them and as `rhizo` gets them, how many of each there may be, and
/// of how many letters.
const NEXT: [(&[u8], &[u8], usize, usize); 2] = [
    (b"[explain] ", b"\x1eexplain ", 3, 60),
    (b"[reply] ", b"\x1ereply ", 1, 120),
];
/// Most bytes of such lines, which wait for the end.
const NEXTS: usize = 2 << 10;

/// Where the lines of [`NEXT`] at the end of `text` begin, its end without
/// any. The first line is none: they come after an answer. If more `comes`,
/// the last may be the beginning of one.
fn next_from(text: &[u8], comes: bool) -> usize {
    let (mut from, mut end) = (text.len(), text.len());
    while let Some(before) = text[..end].iter().rposition(|b| *b == b'\n') {
        let line = strip_start(&text[before + 1..end]);
        let last = comes && end == text.len();
        let next = |(mark, ..): &(&[u8], &[u8], usize, usize)| {
            line.starts_with(mark) || last && mark.starts_with(line)
        };
        if NEXT.iter().any(next) && !line.is_empty() {
            from = before;
        } else if !strip(line).is_empty() {
            break;
        }
        end = before;
    }
    match text.len() - from > NEXTS {
        true => text.len(),
        false => from,
    }
}

/// Whether what `tool` is called with is for `rhizo`.
fn gives(tool: &Tool) -> bool {
    [PROPOSE.name, CHECKS.name, WRITE.name].contains(&tool.name)
}

/// What the line of a proposal starts with, and the most bytes of one.
const PROPOSED: &[u8] = b"\x1epropose ";
const PROPOSAL: usize = 16 << 10;

/// The tools' cell behind the channel of this number is of no use any more:
/// `rhizo` ends it and gives another.
const LOST: &str = "\x1etools lost ";

/// Answers each line of `input` until its end, the model told of `offered`,
/// which run in `far` if there is one, and of `skills`, and on a `page` of
/// what that shows; an error is one of `out`.
pub fn run(
    model: Model,
    (name, steps, page): (&[u8], u32, bool),
    offered: &[Tool],
    far: Option<Far>,
    skills: Skills,
    input: impl BufRead,
    out: impl Write,
) -> io::Result<()> {
    let mut system = match (offered, skills.is_empty()) {
        ([], true) => BARE.to_vec(),
        ([], false) => SKILLED.to_vec(),
        ([first, ..], _) if far.is_some() => {
            let words = match has(&name.to_ascii_lowercase(), b"gpt") {
                true => GPT,
                false => BASE,
            };
            let tools = match first.name {
                "run_python" => PYTHON,
                _ => BUN,
            };
            [words, b"\n", tools, HOW].concat()
        }
        _ => SYSTEM.to_vec(),
    };
    system.extend(LAID_OUT);
    if page {
        system.extend(PAGE);
    }
    skills.tell(&mut system);
    let mut offered = offered.to_vec();
    if !skills.is_empty() {
        offered.push(READ_SKILL);
    }
    let agent = Agent {
        model,
        offered,
        tools: Tools::with(skills, far),
        talk: Talk::new(name, &system),
        steps,
        page,
    };
    agent.serve(input, out)
}

/// As [`run`], an agent that only gives `rhizo` what its `role` makes, of what
/// `there` is.
pub fn give(
    model: Model,
    name: &[u8],
    role: Role,
    there: &[u8],
    input: impl BufRead,
    out: impl Write,
) -> io::Result<()> {
    let (system, tool) = role.parts();
    let agent = Agent {
        model,
        offered: vec![tool],
        tools: Tools::default(),
        talk: Talk::new(name, &[system, there].concat()),
        steps: STEPS,
        page: false,
    };
    agent.serve(input, out)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Who {
    User,
    /// Its message ends with [`RESULT`].
    Tool,
    /// The model, or the agent in the user's place.
    Other,
}

/// How the message with a tool's result ends.
const RESULT: &[u8] = b"\"}";

/// The request with every message so far, written once: what follows the
/// messages is added to send it and taken off again.
#[derive(Debug)]
struct Talk {
    request: Vec<u8>,
    /// Where each message starts, its comma included, and whose it is.
    starts: Vec<(usize, Who)>,
    /// Where the thinking of this turn is, which goes back to the model with
    /// the calls it led to until the turn ends.
    thoughts: Vec<Range<usize>>,
}

impl Talk {
    fn new(model: &[u8], system: &[u8]) -> Self {
        let mut request = b"{\"model\": ".to_vec();
        json::write_text(&mut request, model);
        request.extend(b", \"messages\": [{\"role\": \"system\", \"content\": ");
        json::write_text(&mut request, system);
        request.push(b'}');
        Self {
            request,
            starts: Vec::new(),
            thoughts: Vec::new(),
        }
    }

    /// Adds the message `write` writes.
    fn add(&mut self, who: Who, write: impl FnOnce(&mut Vec<u8>)) -> Result<(), Failure> {
        self.starts.push((self.request.len(), who));
        self.request.extend(b", ");
        write(&mut self.request);
        self.fits()
    }

    fn fits(&self) -> Result<(), Failure> {
        match json::full(&self.request) {
            false => Ok(()),
            true => Err(Failure::bad(format!(
                "the conversation is longer than {} MiB",
                json::WRITTEN >> 20
            ))),
        }
    }

    /// Adds `text` in the user's place.
    fn add_said(&mut self, who: Who, text: &[u8]) -> Result<(), Failure> {
        self.add(who, |m| {
            m.extend(b"{\"role\": \"user\", \"content\": ");
            json::write_text(m, text);
            m.push(b'}');
        })
    }

    /// Tells the model something of the agent's. After a tool's result it goes
    /// at the end of that: a message in the user's place would begin another
    /// turn, for which some models are given none of their thinking in this
    /// one (design D8 of `guide-chat-agents`).
    fn add_note(&mut self, text: &[u8]) -> Result<(), Failure> {
        if !matches!(self.starts.last(), Some((_, Who::Tool))) {
            return self.add_said(Who::Other, text);
        }
        self.request.truncate(self.request.len() - RESULT.len());
        let mut more = Vec::new();
        json::write_text(&mut more, &[b"\n\n", text].concat());
        self.request.extend(&more[1..]);
        self.request.push(b'}');
        self.fits()
    }

    /// Adds what the model answered, with its thinking if calls follow.
    fn add_answer(&mut self, message: &Message) -> Result<(), Failure> {
        let mut thought = 0..0;
        let added = self.add(Who::Other, |m| {
            m.extend(b"{\"role\": \"assistant\", \"content\": ");
            match message.text.is_empty() && !message.calls.is_empty() {
                true => m.extend(b"null"),
                false => json::write_text(m, &message.text),
            }
            for (i, call) in message.calls.iter().enumerate() {
                m.extend(if i == 0 {
                    &b", \"tool_calls\": ["[..]
                } else {
                    b", "
                });
                call.write(m);
            }
            if !message.calls.is_empty() {
                m.push(b']');
                if !message.thought.is_empty() {
                    thought.start = m.len();
                    m.extend(b", \"reasoning\": ");
                    json::write_text(m, &message.thought);
                    thought.end = m.len();
                }
            }
            m.push(b'}');
        });
        self.thoughts.push(thought);
        added
    }

    /// Where it ends now, for [`Talk::go_back`].
    fn end(&self) -> [usize; 3] {
        [self.request.len(), self.starts.len(), self.thoughts.len()]
    }

    /// Drops all that was added after `end`.
    fn go_back(&mut self, end: [usize; 3]) {
        self.request.truncate(end[0]);
        self.starts.truncate(end[1]);
        self.thoughts.truncate(end[2]);
        // A note may have been written over its end.
        if let Some((_, Who::Tool)) = self.starts.last() {
            self.request.truncate(end[0] - RESULT.len());
            self.request.extend(RESULT);
        }
    }

    /// Takes the thinking of the turn out of the request.
    fn forget_thoughts(&mut self) {
        for Range { start, end } in self.thoughts.drain(..).rev() {
            self.request.drain(start..end);
            for (at, _) in self
                .starts
                .iter_mut()
                .rev()
                .take_while(|(at, _)| *at > start)
            {
                *at -= end - start;
            }
        }
    }

    /// Drops the last message of the user and all after it.
    fn forget_turn(&mut self) {
        while let Some((start, who)) = self.starts.pop() {
            self.request.truncate(start);
            if who == Who::User {
                return;
            }
        }
    }
}

#[derive(Debug)]
struct Agent {
    model: Model,
    /// The tools the model is told of, if any.
    offered: Vec<Tool>,
    tools: Tools,
    talk: Talk,
    /// Most model requests for a message.
    steps: u32,
    /// It is read on the page of `rhizo web`.
    page: bool,
}

impl Agent {
    /// Answers each line of `input` until its end.
    fn serve(mut self, mut input: impl BufRead, mut out: impl Write) -> io::Result<()> {
        out.write_all(b"\x1eready\n")?;
        let mut line = Vec::new();
        while input.read_until(b'\n', &mut line).is_ok_and(|n| n > 0) {
            let started = Instant::now();
            self.model.waited = Default::default();
            let Some(text) = at_level(&line, self.page) else {
                show(&mut out, &[b"[agent] there is no such level of detail"])?;
                out.write_all(b"\x1eturn model_ns=0 agent_ns=0\n")?;
                line.clear();
                continue;
            };
            if !text.is_empty()
                && let Err(why) = self.turn(&text, &mut input, &mut out)?
            {
                let (Failure::Lost(why) | Failure::Bad(why)) = why;
                let words = one_line(&why);
                let words = &words[..words.len().min(SHOWN)];
                show(&mut out, &[b"[agent] the model failed: ", words])?;
                self.talk.forget_turn();
            }
            writeln!(
                out,
                "\x1eturn model_ns={} agent_ns={}",
                self.model.waited.as_nanos(),
                started.elapsed().as_nanos()
            )?;
            line.clear();
        }
        Ok(())
    }

    /// One message of the user: requests and tool calls until the model
    /// answers in text.
    fn turn(
        &mut self,
        text: &[u8],
        input: &mut impl BufRead,
        out: &mut impl Write,
    ) -> io::Result<Result<(), Failure>> {
        let done = self.steps(text, input, out);
        // Thinking goes back to the model only until it has answered.
        self.talk.forget_thoughts();
        done
    }

    fn steps(
        &mut self,
        text: &[u8],
        input: &mut impl BufRead,
        out: &mut impl Write,
    ) -> io::Result<Result<(), Failure>> {
        if let Err(why) = self.talk.add_said(Who::User, text) {
            return Ok(Err(why));
        }
        let (mut repeats, mut pace) = (Repeats::default(), Pace::new(self.steps));
        let (mut left, mut agains) = (self.steps, AGAINS);
        // One more try for an answer that was none.
        let mut tries = 1;
        while left > 0 {
            left -= 1;
            let again = left > 0 && tries > 0;
            let message = match self.ask(left > 0, again, out)? {
                Ok(message) => message,
                Err(Failure::Bad(why)) if left > 0 && has(&why, UNREADABLE) => {
                    // It is not the user who says it: a turn starts before.
                    match self.talk.add_note(AGAIN) {
                        Ok(()) if agains > 0 => agains -= 1,
                        Ok(()) => left = 1,
                        Err(why) => return Ok(Err(why)),
                    }
                    continue;
                }
                Err(why) => return Ok(Err(why)),
            };
            if again && (message.round || message.is_empty()) {
                tries -= 1;
                let why = if message.round { ROUND } else { EMPTY };
                if let Err(why) = self.talk.add_note(why) {
                    return Ok(Err(why));
                }
                continue;
            }
            let before = self.talk.end();
            let mut added = self.talk.add_answer(&message);
            if message.calls.is_empty() {
                return Ok(added);
            }
            for call in &message.calls {
                if added.is_ok() {
                    let way = (&mut repeats, &mut pace);
                    added = self.call(call, left == 1, way, input, out)?;
                }
            }
            if added.is_err() && left > 0 {
                // There is no room for this round: an answer comes of what
                // was there before.
                self.talk.go_back(before);
                if let Err(why) = self.talk.add_note(NO_ROOM) {
                    return Ok(Err(why));
                }
                left = 1;
                continue;
            }
            if let Err(why) = added {
                return Ok(Err(why));
            }
            let (stuck, now) = repeats.stuck();
            // One that no call could follow is of no use.
            if pace.spend(stuck, now) && left > 2 && self.is_paced() {
                left -= 1;
                pace.reviewed();
                if let Err(why) = self.review(out)? {
                    return Ok(Err(why));
                }
            }
        }
        writeln!(out, "[agent] stopped after {} model requests", self.steps)?;
        Ok(Ok(()))
    }

    /// Whether its calls are its own way to an answer: those of an agent that
    /// only gives `rhizo` something are not.
    fn is_paced(&self) -> bool {
        self.offered.iter().any(|t| !gives(t))
    }

    /// Asks the model to challenge its way, apart from the conversation, and
    /// adds what it says. The request begins as the next one does, tools
    /// included: its server has read all of that. One that fails, says
    /// nothing or calls a tool is left out.
    fn review(&mut self, out: &mut impl Write) -> io::Result<Result<(), Failure>> {
        let before = self.talk.end();
        let message = match self.talk.add_note(review::QUESTION) {
            Ok(()) => self.hear(true, &mut Shown::new(&mut io::sink(), false))?,
            Err(why) => Err(why),
        };
        self.talk.go_back(before);
        let Some(message) = message.ok().filter(|m| !m.round) else {
            return Ok(Ok(()));
        };
        let text = strip(&message.text);
        let calls = !message.calls.is_empty() || text_call(text, &self.offered).is_some();
        if text.is_empty() || calls {
            return Ok(Ok(()));
        }
        let text = review::cut(text);
        for line in text.split(|b| *b == b'\n') {
            out.write_all(REVIEW)?;
            show(out, &[line])?;
        }
        Ok(self.talk.add_note(&review::said(text)))
    }

    /// The model's next message, shown as it comes. A call written into its
    /// text is made a real one, which its result answers; the text is then no
    /// answer. It is told of the tools if it `may_call` them. One that is none
    /// is not an answer yet if it is asked for `again`.
    fn ask(
        &mut self,
        may_call: bool,
        again: bool,
        out: &mut impl Write,
    ) -> io::Result<Result<Message, Failure>> {
        let mut shown = Shown::new(out, !self.offered.is_empty());
        let mut message = match self.hear(may_call, &mut shown)? {
            Ok(message) => message,
            Err(Failure::Bad(why)) if again && has(&why, REPEATS) => Message {
                round: true,
                ..Message::default()
            },
            Err(why) => {
                shown.end()?;
                return Ok(Err(why));
            }
        };
        if message.calls.is_empty() && !message.round {
            match text_call(&message.text, &self.offered) {
                Some(call) => {
                    message.calls.push(call);
                    message.text.clear();
                    // It was the call, and is shown as one.
                    shown.held.clear();
                }
                None if message.is_empty() && again => {}
                None if strip(&message.text).is_empty() => shown.text(b"(no answer)")?,
                None => {}
            }
        }
        shown.end()?;
        // Kept, they would be read at each turn, and written always.
        let next = next_from(&message.text, false);
        let answer = strip_end(&message.text[..next]).len();
        if next < message.text.len() && answer > 0 {
            message.text.truncate(answer);
        }
        if message.short {
            show(out, &[b"[agent] the answer reached the model's limit"])?;
        }
        if message.long {
            show(out, &[b"[agent] the answer was too long and was stopped"])?;
        }
        if message.round {
            show(
                out,
                &[b"[agent] the answer repeated itself and was stopped"],
            )?;
        }
        Ok(Ok(message))
    }

    /// Sends what was said, and gives `shown` what comes.
    fn hear(
        &mut self,
        may_call: bool,
        shown: &mut Shown<impl Write>,
    ) -> io::Result<Result<Message, Failure>> {
        let request = &mut self.talk.request;
        let messages = request.len();
        request.push(b']');
        if may_call && !self.offered.is_empty() {
            request.extend(b", \"tools\": ");
            let paced = self.offered.iter().any(|t| !gives(t));
            tools::tell(request, &self.offered, paced);
        }
        request.extend(b", \"stream\": true}");
        let head = self.model.ask(request);
        request.truncate(messages);
        let head = match head {
            Ok(head) => head,
            Err(why) => return Ok(Err(why)),
        };
        let mut message = Message::default();
        if head.ok() && head.events {
            let (mut came, mut read) = (Vec::new(), 0);
            loop {
                match self.model.more(&mut came) {
                    Ok(true) => {}
                    // Its server says when it is done.
                    Ok(false) if message.done => return Ok(Ok(message)),
                    Ok(false) => return Ok(Err(Failure::bad("the answer was cut"))),
                    Err(why) => return Ok(Err(why)),
                }
                while let Some(end) = came[read..].iter().position(|b| *b == b'\n') {
                    let line = came[..read + end].trim_ascii();
                    let took = match line.strip_prefix(b"data:").map(<[u8]>::trim_ascii) {
                        None => Ok(Ok(())),
                        Some(b"[DONE]") => {
                            message.done = true;
                            Ok(Ok(()))
                        }
                        Some(data) => message.take(data, "delta", shown),
                    }?;
                    if let Err(why) = took {
                        self.model.disconnect();
                        return Ok(Err(why));
                    }
                    if message.round || message.long {
                        // Its server stops too.
                        self.model.disconnect();
                        return Ok(Ok(message));
                    }
                    came.drain(..=read + end);
                    read = 0;
                }
                read = came.len();
                if read > BODY {
                    self.model.disconnect();
                    return Ok(Err(too_long()));
                }
            }
        }
        let body = match self.model.whole() {
            Ok(body) => body,
            Err(why) => return Ok(Err(why)),
        };
        if !head.ok() {
            // The words of its server, if it is JSON as OpenAI's errors are.
            if let Ok(mut error) = json::parse(&body)
                && let Some(mut error) = take(&mut error, "error")
                && let Some(Json::Text(words)) = take(&mut error, "message")
            {
                return Ok(Err(Failure::Bad(words)));
            }
            let body = &body[..body.len().min(SHOWN)];
            let why = [&head.status, &b": "[..], body].concat();
            return Ok(Err(Failure::Bad(why)));
        }
        Ok(match message.take(&body, "message", shown)? {
            Ok(()) => Ok(message),
            Err(why) => {
                self.model.disconnect();
                Err(why)
            }
        })
    }

    /// Runs one tool call, shows it and adds its result, with [`LAST`] if it
    /// is of the `last` round.
    fn call(
        &mut self,
        call: &Json,
        last: bool,
        (repeats, pace): (&mut Repeats, &mut Pace),
        input: &mut impl BufRead,
        out: &mut impl Write,
    ) -> io::Result<Result<(), Failure>> {
        let function = call.get("function").unwrap_or(&Json::Null);
        let name = function.get("name").and_then(Json::text).unwrap_or(b"");
        let mut args = match function.get("arguments") {
            None | Some(Json::Null | Json::Bool(false)) => Some(Vec::new()),
            Some(Json::Text(raw)) if raw.is_empty() => Some(Vec::new()),
            Some(Json::Text(raw)) => match json::parse(raw) {
                Ok(Json::Object(args)) => Some(args),
                _ => None,
            },
            Some(Json::Object(args)) => Some(args.clone()),
            Some(_) => None,
        };
        // What was written of the call holds its arguments, so they are
        // within the writer's bound.
        let offered = |t: &Tool| gives(t) && t.name.as_bytes() == name;
        let proposal = self.offered.iter().any(offered);
        // This one is for the agent alone.
        if let (false, Some(args)) = (proposal, &mut args)
            && let Some(at) = args.iter().position(|(name, _)| name == review::NAME)
        {
            pace.expects(&args.remove(at).1);
        }
        // `rhizo` shows what it read in a proposal.
        if !proposal {
            show(out, &[b"  [tool] ", name])?;
            for (name, value) in args.iter().flatten() {
                if args.as_ref().is_some_and(|a| a.len() > 1) {
                    show(out, &[b"    ", name, b":"])?;
                }
                indented(out, &as_text(value))?;
            }
            // It may take a while: what runs is seen meanwhile.
            out.flush()?;
        }
        let digest = match &args {
            Some(args) => repeats::digest(name, args),
            None => {
                let raw = function.get("arguments").cloned();
                repeats::digest(name, &[(Vec::new(), raw.unwrap_or(Json::Null))])
            }
        };
        let refused = repeats.refuses(digest);
        let mut result = match (
            &args,
            self.offered.iter().find(|t| t.name.as_bytes() == name),
        ) {
            (None, _) => b"error: the arguments are not a JSON object".into(),
            (_, None) => {
                let mut quoted = Vec::new();
                json::write_text(&mut quoted, name);
                let inside = &quoted[1..quoted.len() - 1];
                [b"error: no tool named '", inside, b"'"].concat()
            }
            (Some(args), Some(_)) if proposal => propose(args, input, out)?,
            _ if refused => repeats::REFUSED.into(),
            (Some(args), Some(tool)) => self.tools.run(tool, args),
        };
        if proposal {
            return Ok(self.answer_call(call, &result));
        }
        if !refused {
            repeats.note(digest, &mut result);
        }
        show(out, &[b"  [tool] ->"])?;
        indented(out, &result)?;
        if let Some(channel) = self.tools.take_lost() {
            writeln!(out, "{LOST}{channel}")?;
        }
        if last {
            result.extend(LAST);
        }
        Ok(self.answer_call(call, &result))
    }

    /// Adds the `result` of `call` to the conversation.
    fn answer_call(&mut self, call: &Json, result: &[u8]) -> Result<(), Failure> {
        self.talk.add(Who::Tool, |m| {
            m.extend(b"{\"role\": \"tool\", \"tool_call_id\": ");
            match call.get("id") {
                Some(id) => id.write(m),
                None => m.extend(b"\"call\""),
            }
            m.extend(b", \"content\": ");
            json::write_text(m, result);
            m.push(b'}');
            debug_assert!(m.ends_with(RESULT));
        })
    }
}

/// What the model answered, as far as it came.
#[derive(Debug, Default)]
struct Message {
    thought: Vec<u8>,
    text: Vec<u8>,
    calls: Vec<Json>,
    /// What all of it takes.
    size: usize,
    /// It stopped at a limit of its server.
    short: bool,
    /// It was stopped at [`ANSWER`].
    long: bool,
    /// It was stopped as its end repeats, which its text is without.
    round: bool,
    /// The server said that it was all.
    done: bool,
}

impl Message {
    /// Neither text nor a call, and no limit is why.
    fn is_empty(&self) -> bool {
        let none = self.calls.is_empty() && strip(&self.text).is_empty();
        none && !self.short && !self.long && !self.round
    }

    /// Takes `data` of an answer, in whose choice `name` has the message or
    /// what comes of it, and gives it to `shown`.
    fn take(
        &mut self,
        data: &[u8],
        name: &str,
        shown: &mut Shown<impl Write>,
    ) -> io::Result<Result<(), Failure>> {
        let (thought, text) = match self.read(data, name) {
            Ok(parts) => parts,
            Err(why) => return Ok(Err(why)),
        };
        shown.thought(&thought)?;
        shown.text(&text)?;
        for (all, piece) in [(&mut self.thought, thought), (&mut self.text, text)] {
            let before = all.len() / LOOK;
            all.extend(piece);
            if all.len() / LOOK != before && self.calls.is_empty() && repeats::goes_round(all) {
                self.round = true;
                let whole = |b: &u8| b & 0xc0 != 0x80;
                let to = all[..=all.len() - repeats::ROUND].iter().rposition(whole);
                all.truncate(to.unwrap_or(0));
            }
        }
        // One that came whole has no rest to stop.
        self.long = name == "delta" && !self.round && self.thought.len() + self.text.len() > ANSWER;
        Ok(Ok(()))
    }

    /// Reads `data`: the thinking and the text in it.
    fn read(&mut self, data: &[u8], name: &str) -> Result<(Vec<u8>, Vec<u8>), Failure> {
        let mut reply = json::parse(data).map_err(|e| {
            Failure::bad(match e {
                json::Error::Syntax => "the answer is not JSON".into(),
                json::Error::TooMany => {
                    format!("the answer has more than {} JSON values", json::VALUES)
                }
            })
        })?;
        let whole = name == "message";
        // Only here can a server say that an answer it began failed.
        if let (false, Some(error)) = (whole, take(&mut reply, "error")) {
            let words = error.get("message").unwrap_or(&error);
            return Err(Failure::Bad(as_text(words)));
        }
        let mut choice = match take(&mut reply, "choices") {
            Some(Json::List(choices)) => choices.into_iter().next(),
            Some(_) => None,
            None => return Err(Failure::bad("'choices'")),
        };
        // A stream may end with one that only counts.
        if !whole && choice.is_none() {
            return Ok(Default::default());
        }
        let Some(mut message) = choice.as_mut().and_then(|c| take(c, name)) else {
            return Err(Failure::bad(format!("'{name}'")));
        };
        let end = choice.as_ref().and_then(|c| c.get("finish_reason"));
        let end = end.and_then(Json::text);
        self.short |= end == Some(b"length");
        self.done |= end.is_some();
        if let Some(Json::List(calls)) = take(&mut message, "tool_calls") {
            for call in calls {
                let function = call.get("function");
                // The rest of a call that began: putting them together is the
                // gate's (`stream-answers`, 1.1).
                if !whole && function.and_then(|f| f.get("name")).is_none() {
                    return Err(Failure::bad("its server sends tool calls in parts"));
                }
                let mut written = Vec::new();
                call.write(&mut written);
                self.size += written.len();
                self.calls.push(call);
            }
        }
        let mut text = |name| match take(&mut message, name) {
            Some(Json::Text(text)) => text,
            _ => Vec::new(),
        };
        let (thought, text) = (text("reasoning"), text("content"));
        self.size += thought.len() + text.len();
        match self.size > BODY {
            true => Err(too_long()),
            false => Ok((thought, text)),
        }
    }
}

/// What shows an answer as it comes: its thinking as lines with [`THINK`],
/// then its text, both without the blanks around them.
struct Shown<'a, W: Write> {
    out: &'a mut W,
    /// There are tools: a text may be a call.
    tools: bool,
    /// What came last.
    part: Part,
    /// Some of it was written.
    within: bool,
    /// Blanks of it that wait for another word, or a text that may be a call.
    held: Vec<u8>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Part {
    Thought,
    Text,
}

impl<'a, W: Write> Shown<'a, W> {
    fn new(out: &'a mut W, tools: bool) -> Self {
        Self {
            out,
            tools,
            part: Part::Thought,
            within: false,
            held: Vec::new(),
        }
    }

    fn thought(&mut self, piece: &[u8]) -> io::Result<()> {
        self.piece(Part::Thought, piece)
    }

    fn text(&mut self, piece: &[u8]) -> io::Result<()> {
        self.piece(Part::Text, piece)
    }

    fn piece(&mut self, part: Part, piece: &[u8]) -> io::Result<()> {
        if piece.is_empty() {
            return Ok(());
        }
        if part != self.part {
            self.end()?;
            self.part = part;
        }
        self.held.extend(piece.iter().filter(|b| **b != MARK));
        if !self.within {
            let blanks = self.held.len() - strip_start(&self.held).len();
            self.held.drain(..blanks);
            if part == Part::Text && self.tools && may_be_call(&self.held) {
                return Ok(());
            }
            if part == Part::Text && self.may_correct() {
                return Ok(());
            }
        }
        self.write(true)
    }

    /// Whether what is held may still become the line of a correction.
    fn may_correct(&self) -> bool {
        let held = &self.held[..];
        let starts = held.starts_with(CORRECTS) || CORRECTS.starts_with(held);
        starts && held.len() <= CORRECTS.len() + CORRECTED && !held.contains(&b'\n')
    }

    /// Gives the first line of a text apart if it is a correction. One too
    /// long is text.
    fn correction(&mut self) -> io::Result<()> {
        if self.within || self.part != Part::Text || !self.held.starts_with(CORRECTS) {
            return Ok(());
        }
        let end = self.held.iter().position(|b| *b == b'\n');
        let end = end.unwrap_or(self.held.len());
        let line = strip(&self.held[CORRECTS.len()..end]);
        if line.is_empty() || line.len() > CORRECTED {
            return Ok(());
        }
        self.out.write_all(&[CORRECTION, line, b"\n"].concat())?;
        self.held.drain(..end);
        let blanks = self.held.len() - strip_start(&self.held).len();
        self.held.drain(..blanks);
        Ok(())
    }

    /// Writes what is held, but the blanks at its end and before them the
    /// lines of what may come next, if more `comes` also what may be one.
    fn write(&mut self, comes: bool) -> io::Result<()> {
        self.correction()?;
        let to = match self.part {
            Part::Thought => self.held.len(),
            Part::Text => next_from(&self.held, comes),
        };
        let to = strip_end(&self.held[..to]).len();
        if to == 0 {
            return Ok(());
        }
        let mut text: Vec<u8> = self.held.drain(..to).collect();
        let first = !std::mem::replace(&mut self.within, true);
        if self.part == Part::Thought {
            let lines: Vec<&[u8]> = text.split(|b| *b == b'\n').collect();
            let start = if first { THINK } else { b"" };
            text = [start, &lines.join(&[b"\n", THINK].concat()[..])].concat();
        }
        self.out.write_all(&text)?;
        // Not at the end of the line.
        self.out.flush()
    }

    /// Shows what is held but blanks, and ends the line.
    fn end(&mut self) -> io::Result<()> {
        self.write(false)?;
        let next = std::mem::take(&mut self.held);
        if std::mem::take(&mut self.within) {
            self.out.write_all(b"\n")?;
        }
        if self.part == Part::Thought {
            return Ok(());
        }
        for (mark, line, many, letters) in NEXT {
            let lines = next.split(|b| *b == b'\n').map(strip);
            let lines = lines.filter_map(|l| Some(strip(l.strip_prefix(mark)?)));
            let fits = |l: &&[u8]| {
                let l = String::from_utf8_lossy(l);
                (1..=letters).contains(&l.chars().count()) && !l.contains(char::is_control)
            };
            for of in lines.filter(fits).take(many) {
                self.out.write_all(&[line, of, b"\n"].concat())?;
            }
        }
        Ok(())
    }
}

/// The message of `line` as the model reads it, with what its level asks for
/// unless it is empty; none if there is no such level.
fn at_level(line: &[u8], page: bool) -> Option<Vec<u8>> {
    let of = |(name, asks)| Some((line.strip_prefix(&[MARK])?.strip_prefix(name)?, asks));
    let (text, asks) = match line.starts_with(&[MARK]) {
        true => LEVELS.into_iter().find_map(of)?,
        false => (line, &b""[..]),
    };
    let explain = match page && asks == LEVELS[0].1 {
        true => EXPLAIN,
        false => b"",
    };
    match strip(text) {
        b"" => Some(Vec::new()),
        text if page => Some([text, asks, explain, TONGUE, &today(), b"]"].concat()),
        text => Some([text, asks].concat()),
    }
}

/// What day it is, which a model cannot know; nothing if the clock does not.
fn today() -> Vec<u8> {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
    day(now.map_or(0, |t| t.as_secs() / 86_400))
}

/// Day `n` since 1970.
fn day(mut n: u64) -> Vec<u8> {
    let leap = |y: u64| y.is_multiple_of(4) && (!y.is_multiple_of(100) || y.is_multiple_of(400));
    let mut year = 1970;
    while n >= 365 + u64::from(leap(year)) {
        n -= 365 + u64::from(leap(year));
        year += 1;
    }
    if year < 2026 {
        return Vec::new();
    }
    let days = [
        31,
        28 + u64::from(leap(year)),
        31,
        30,
        31,
        30,
        31,
        31,
        30,
        31,
        30,
        31,
    ];
    let mut month = 0;
    while n >= days[month] {
        n -= days[month];
        month += 1;
    }
    format!(" Today is {year}-{:02}-{:02}.", month + 1, n + 1).into_bytes()
}

/// Whether a text that starts so may be a tool's call, as some models write
/// them.
fn may_be_call(text: &[u8]) -> bool {
    let fence = b"```";
    text.starts_with(b"{")
        || text.starts_with(b"<")
        || text.starts_with(fence)
        || fence.starts_with(text)
}

fn has(text: &[u8], words: &[u8]) -> bool {
    text.windows(words.len()).any(|w| w == words)
}

/// Takes member `name` out of `of`.
fn take(of: &mut Json, name: &str) -> Option<Json> {
    let Json::Object(members) = of else {
        return None;
    };
    let at = members.iter().position(|(n, _)| n == name.as_bytes())?;
    Some(members.remove(at).1)
}

/// The call a model wrote into its text instead of `tool_calls`: the first
/// JSON object that names one of `offered` and has an object for arguments.
/// Each `{` may start one, so what the search reads in all is bounded.
fn text_call(text: &[u8], offered: &[Tool]) -> Option<Json> {
    if offered.is_empty() {
        return None;
    }
    let (mut at, mut searched) = (0, 0);
    while searched < SEARCHED {
        at += text[at..].iter().position(|b| *b == b'{')?;
        let (found, read) = json::parse_start(&text[at..]);
        searched += read;
        at += 1;
        let Some(found) = found else { continue };
        let name = found.get("name").and_then(Json::text).unwrap_or(b"");
        let tool = offered.iter().any(|t| t.name.as_bytes() == name);
        if let (true, Some(args @ Json::Object(_))) = (tool, found.get("arguments")) {
            let mut written = Vec::new();
            args.write(&mut written);
            let text = |t: &[u8]| Json::Text(t.into());
            let function = vec![
                (b"name".into(), text(name)),
                (b"arguments".into(), Json::Text(written)),
            ];
            return Some(Json::Object(vec![
                (b"id".into(), text(b"call_text")),
                (b"type".into(), text(b"function")),
                (b"function".into(), Json::Object(function)),
            ]));
        }
    }
    None
}

/// Writes the proposal with the members `args`, and reads what `rhizo` says of it.
fn propose(
    args: &[(Vec<u8>, Json)],
    input: &mut impl BufRead,
    out: &mut impl Write,
) -> io::Result<Vec<u8>> {
    let mut line = PROPOSED.to_vec();
    Json::Object(args.to_vec()).write(&mut line);
    if line.len() > PROPOSAL {
        return Ok(b"error: it is too long: propose less".into());
    }
    line.push(b'\n');
    out.write_all(&line)?;
    let mut said = Vec::new();
    // At the end of the input nobody is there to answer.
    input.read_until(b'\n', &mut said)?;
    Ok(strip(&said).to_vec())
}

/// Writes `parts` as one line, without any [`MARK`]. All but the agent's
/// own marks is written here, so no word of the model, its server or a
/// tool passes for one.
fn show(out: &mut impl Write, parts: &[&[u8]]) -> io::Result<()> {
    let mut line = parts.concat();
    line.retain(|b| *b != MARK);
    line.push(b'\n');
    out.write_all(&line)
}

/// Writes every line of `text` indented; none is one empty line.
fn indented(out: &mut impl Write, text: &[u8]) -> io::Result<()> {
    let mut rest = text;
    loop {
        let end = rest.iter().position(|b| matches!(b, b'\n' | b'\r'));
        show(out, &[b"      ", &rest[..end.unwrap_or(rest.len())]])?;
        let Some(end) = end else { return Ok(()) };
        let crlf = rest[end..].starts_with(b"\r\n");
        rest = &rest[end + 1 + usize::from(crlf)..];
        if rest.is_empty() {
            return Ok(());
        }
    }
}

/// The blanks that Python's `str.strip` strips of ASCII.
fn blank(b: &u8) -> bool {
    matches!(b, 9..=13 | 28..=32)
}

/// `text` without the blanks around it.
fn strip(text: &[u8]) -> &[u8] {
    strip_start(strip_end(text))
}

fn strip_start(text: &[u8]) -> &[u8] {
    let from = text.iter().position(|b| !blank(b));
    &text[from.unwrap_or(text.len())..]
}

fn strip_end(text: &[u8]) -> &[u8] {
    let to = text.iter().rposition(|b| !blank(b));
    &text[..to.map_or(0, |to| to + 1)]
}

/// `text` with every run of blanks as one space, none around it.
fn one_line(text: &[u8]) -> Vec<u8> {
    let words = text.split(|b| matches!(b, b' ' | b'\n' | b'\t' | b'\r'));
    let words: Vec<&[u8]> = words.filter(|w| !w.is_empty()).collect();
    words.join(&b' ')
}
