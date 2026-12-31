//! The conversation: what the user types, the model's answers and its
//! tool calls.

use crate::far::Far;
use crate::http::Failure;
use crate::json::{self, Json};
use crate::model::Model;
use crate::skills::{READ_SKILL, Skills};
use crate::tools::{self, Tool, Tools, as_text};
use std::io::{self, BufRead, Write};
use std::time::Instant;

/// Most model requests per message: each round of tools is one.
const STEPS: usize = 8;
/// Most bytes read in search of calls in one text.
const SEARCHED: usize = 16 << 20;
/// Most bytes of a failure that are shown.
const SHOWN: usize = 300;

/// What `\x1eready`, `\x1eturn` and [`LOST`] start with, by which `rhizo` knows them.
const MARK: u8 = 0x1e;

/// The host's fake model (`xtask/src/fake_api.rs`) knows the agent by
/// "inside an isolated Rhizo cell".
const SYSTEM: &[u8] = b"You are a helpful agent running inside an isolated Rhizo cell. Your tools run inside the cell: Python snippets, and files in its own file system. Use them when they help, then answer briefly.";
/// The same with the tools' cell.
const BUN: &[u8] = b"You are a helpful agent running inside an isolated Rhizo cell. Your tools run in a cell of their own beside it: JavaScript snippets, and files in its own file system. Use them when they help, then answer briefly.";
/// The same without any tool.
const BARE: &[u8] = b"You are a helpful agent running inside an isolated Rhizo cell. You have no tools: answer from what you know and what was said, briefly.";

/// With skills and no other tool.
const SKILLED: &[u8] = b"You are a helpful agent running inside an isolated Rhizo cell. Answer from what you know and what was said, briefly.";

/// The tools' cell behind the channel of this number is of no use any more:
/// `rhizo` ends it and gives another.
const LOST: &str = "\x1etools lost ";

/// Answers each line of `input` until its end, the model told of `offered`,
/// which run in `far` if there is one, and of `skills`;
/// an error is one of `out`.
pub fn run(
    model: Model,
    name: &[u8],
    offered: &[Tool],
    far: Option<Far>,
    skills: Skills,
    mut input: impl BufRead,
    mut out: impl Write,
) -> io::Result<()> {
    let mut system = match (offered, skills.is_empty()) {
        ([], true) => BARE,
        ([], false) => SKILLED,
        _ if far.is_some() => BUN,
        _ => SYSTEM,
    }
    .to_vec();
    skills.tell(&mut system);
    let mut offered = offered.to_vec();
    if !skills.is_empty() {
        offered.push(READ_SKILL);
    }
    let mut agent = Agent {
        model,
        offered,
        tools: Tools::with(skills, far),
        talk: Talk::new(name, &system),
    };
    out.write_all(b"\x1eready\n")?;
    let mut line = Vec::new();
    while input.read_until(b'\n', &mut line).is_ok_and(|n| n > 0) {
        let started = Instant::now();
        agent.model.waited = Default::default();
        let text = strip(&line);
        if !text.is_empty()
            && let Err(why) = agent.turn(text, &mut out)?
        {
            let (Failure::Lost(why) | Failure::Bad(why)) = why;
            let words = one_line(&why);
            let words = &words[..words.len().min(SHOWN)];
            show(&mut out, &[b"[agent] the model failed: ", words])?;
            agent.talk.forget_turn();
        }
        writeln!(
            out,
            "\x1eturn model_ns={} agent_ns={}",
            agent.model.waited.as_nanos(),
            started.elapsed().as_nanos()
        )?;
        line.clear();
    }
    Ok(())
}

/// The request with every message so far, written once: what follows the
/// messages is added to send it and taken off again.
#[derive(Debug)]
struct Talk {
    request: Vec<u8>,
    /// Where each message starts, its comma included, and whether it is
    /// the user's.
    starts: Vec<(usize, bool)>,
}

impl Talk {
    fn new(model: &[u8], system: &[u8]) -> Self {
        let mut request = b"{\"model\": ".to_vec();
        json::write_text(&mut request, model);
        request.extend(b", \"messages\": [{\"role\": \"system\", \"content\": ");
        json::write_text(&mut request, system);
        request.push(b'}');
        let starts = Vec::new();
        Self { request, starts }
    }

    /// Adds the message `write` writes.
    fn add(&mut self, user: bool, write: impl FnOnce(&mut Vec<u8>)) -> Result<(), Failure> {
        self.starts.push((self.request.len(), user));
        self.request.extend(b", ");
        write(&mut self.request);
        match json::full(&self.request) {
            false => Ok(()),
            true => Err(Failure::bad(format!(
                "the conversation is longer than {} MiB",
                json::WRITTEN >> 20
            ))),
        }
    }

    /// Drops the last message of the user and all after it.
    fn forget_turn(&mut self) {
        while let Some((start, user)) = self.starts.pop() {
            self.request.truncate(start);
            if user {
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
}

impl Agent {
    /// One message of the user: requests and tool calls until the model
    /// answers in text.
    fn turn(&mut self, text: &[u8], out: &mut impl Write) -> io::Result<Result<(), Failure>> {
        let said = self.talk.add(true, |m| {
            m.extend(b"{\"role\": \"user\", \"content\": ");
            json::write_text(m, text);
            m.push(b'}');
        });
        if let Err(why) = said {
            return Ok(Err(why));
        }
        for _ in 0..STEPS {
            let (content, calls) = match self.ask() {
                Ok(message) => message,
                Err(why) => return Ok(Err(why)),
            };
            let kept = self.talk.add(false, |m| {
                m.extend(b"{\"role\": \"assistant\", \"content\": ");
                content.write(m);
                if let Some(calls) = &calls {
                    m.extend(b", \"tool_calls\": ");
                    calls.write(m);
                }
                m.push(b'}');
            });
            if let Err(why) = kept {
                return Ok(Err(why));
            }
            let Some(Json::List(calls)) = calls else {
                let mut shown = content.text().unwrap_or_default().to_vec();
                shown.retain(|b| *b != MARK);
                let shown = strip(&shown);
                let none = shown.is_empty();
                show(out, &[if none { b"(no answer)" } else { shown }])?;
                return Ok(Ok(()));
            };
            drop(content);
            for call in &calls {
                if let Err(why) = self.call(call, out)? {
                    return Ok(Err(why));
                }
            }
        }
        writeln!(out, "[agent] stopped after {STEPS} model requests")?;
        Ok(Ok(()))
    }

    /// The model's next message: its content, and its tool calls if any.
    /// A call written into the text is made a real one, which its result
    /// answers; the text is then no answer.
    fn ask(&mut self) -> Result<(Json, Option<Json>), Failure> {
        let request = &mut self.talk.request;
        let messages = request.len();
        request.push(b']');
        if !self.offered.is_empty() {
            request.extend(b", \"tools\": ");
            tools::tell(request, &self.offered);
        }
        request.push(b'}');
        let answer = self.model.ask(request);
        request.truncate(messages);
        let answer = answer?;
        if !answer.ok() {
            let body = &answer.body[..answer.body.len().min(SHOWN)];
            return Err(Failure::Bad([&answer.status, &b": "[..], body].concat()));
        }
        let reply = json::parse(&answer.body).map_err(|e| {
            self.model.disconnect();
            Failure::bad(match e {
                json::Error::Syntax => "the answer is not JSON".into(),
                json::Error::TooMany => {
                    format!("the answer has more than {} JSON values", json::VALUES)
                }
            })
        })?;
        drop(answer);
        let message = match member(reply, "choices") {
            Some(Json::List(choices)) => choices.into_iter().next(),
            Some(_) => None,
            None => return Err(Failure::bad("'choices'")),
        };
        let Some(mut message) = message.and_then(|c| member(c, "message")) else {
            return Err(Failure::bad("'message'"));
        };
        let calls = take(&mut message, "tool_calls");
        let content = take(&mut message, "content").unwrap_or(Json::Null);
        if let Some(Json::List(calls)) = calls
            && !calls.is_empty()
        {
            return Ok((content, Some(Json::List(calls))));
        }
        let content = match content {
            Json::Text(t) => t,
            _ => Vec::new(),
        };
        Ok(match text_call(&content, &self.offered) {
            Some(call) => (Json::Null, Some(Json::List(vec![call]))),
            None => (Json::Text(content), None),
        })
    }

    /// Runs one tool call, shows it and adds its result.
    fn call(&mut self, call: &Json, out: &mut impl Write) -> io::Result<Result<(), Failure>> {
        let function = call.get("function").unwrap_or(&Json::Null);
        let name = function.get("name").and_then(Json::text).unwrap_or(b"");
        let args = match function.get("arguments") {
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
        let result = match (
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
            (Some(args), Some(tool)) => self.tools.run(tool, args),
        };
        let args = args.unwrap_or_default();
        show(out, &[b"  [tool] ", name])?;
        for (name, value) in &args {
            if args.len() > 1 {
                show(out, &[b"    ", name, b":"])?;
            }
            indented(out, &as_text(value))?;
        }
        show(out, &[b"  [tool] ->"])?;
        indented(out, &result)?;
        if let Some(channel) = self.tools.take_lost() {
            writeln!(out, "{LOST}{channel}")?;
        }
        Ok(self.talk.add(false, |m| {
            m.extend(b"{\"role\": \"tool\", \"tool_call_id\": ");
            match call.get("id") {
                Some(id) => id.write(m),
                None => m.extend(b"\"call\""),
            }
            m.extend(b", \"content\": ");
            json::write_text(m, &result);
            m.push(b'}');
        }))
    }
}

/// Member `name` of `of`, the rest dropped.
fn member(mut of: Json, name: &str) -> Option<Json> {
    take(&mut of, name)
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

/// `text` without the blanks around it that Python's `str.strip` strips of
/// ASCII.
fn strip(text: &[u8]) -> &[u8] {
    let blank = |b: &u8| matches!(b, 9..=13 | 28..=32);
    let Some(from) = text.iter().position(|b| !blank(b)) else {
        return b"";
    };
    let to = text.iter().rposition(|b| !blank(b)).unwrap_or(from);
    &text[from..=to]
}

/// `text` with every run of blanks as one space, none around it.
fn one_line(text: &[u8]) -> Vec<u8> {
    let words = text.split(|b| matches!(b, b' ' | b'\n' | b'\t' | b'\r'));
    let words: Vec<&[u8]> = words.filter(|w| !w.is_empty()).collect();
    words.join(&b' ')
}
