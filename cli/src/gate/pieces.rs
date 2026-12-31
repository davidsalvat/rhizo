//! An answer in pieces: what a model server sends, read and written anew in
//! one shape for every server (change `stream-answers`, D1).

use super::model::{Call, Failure, MAX_ANSWER, Text, why};
use serde::{Deserialize, Serialize};
use serde_json::json;
use serde_json::value::RawValue;
use std::io::{self, BufRead, Read};

/// Most bytes of an answer with what wraps its pieces, some 200 for a word.
const MAX_WRAPPED: u64 = 64 << 20;
/// Most bytes of the line before a chunk.
const MAX_LINE: u64 = 1 << 10;

/// The name a server has for what its model thinks before it answers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Thinking {
    Reasoning,
    ReasoningContent,
}

/// What a server sends at once: some of an answer, or a whole one.
#[derive(Debug, Deserialize)]
struct Piece {
    #[serde(default)]
    choices: Vec<Choice>,
    /// Only here can a server say that an answer it began failed.
    #[serde(default)]
    error: Option<Box<RawValue>>,
}

#[derive(Debug, Deserialize)]
struct Choice {
    #[serde(default, alias = "message")]
    delta: Option<Came>,
    #[serde(default)]
    finish_reason: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct Came {
    #[serde(default)]
    reasoning: Option<Text>,
    #[serde(default)]
    reasoning_content: Option<Text>,
    #[serde(default)]
    content: Option<Text>,
    #[serde(default)]
    tool_calls: Option<Vec<Part>>,
}

/// Some of a call: its start, with its name, or more of its arguments.
#[derive(Debug, Deserialize)]
struct Part {
    #[serde(default)]
    index: usize,
    #[serde(default)]
    id: Option<Text>,
    #[serde(default)]
    function: Function,
}

#[derive(Debug, Default, Deserialize)]
struct Function {
    #[serde(default)]
    name: Option<Text>,
    #[serde(default)]
    arguments: Option<Box<RawValue>>,
}

/// A call that is coming.
struct Begun {
    /// Its number in the answer.
    index: usize,
    id: Option<Text>,
    name: Text,
    /// JSON, or nothing yet.
    arguments: String,
}

/// What an agent gets at once.
#[derive(Debug, Serialize)]
struct Gives<'a> {
    object: &'a str,
    choices: [Given<'a>; 1],
}

#[derive(Debug, Serialize)]
struct Given<'a> {
    index: usize,
    delta: Delta<'a>,
    finish_reason: Option<&'a str>,
}

#[derive(Debug, Default, Serialize)]
struct Delta<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    reasoning: Option<&'a Text>,
    #[serde(skip_serializing_if = "Option::is_none")]
    content: Option<&'a Text>,
    #[serde(skip_serializing_if = "<[Call]>::is_empty")]
    tool_calls: &'a [Call],
}

fn event(delta: Delta<'_>, finish_reason: Option<&str>) -> Result<String, Failure> {
    let gives = Gives {
        object: "chat.completion.chunk",
        choices: [Given {
            index: 0,
            delta,
            finish_reason,
        }],
    };
    let gives = serde_json::to_string(&gives).map_err(|e| e.to_string())?;
    // Arguments may be of several lines, as they were written: never within a
    // text of theirs.
    Ok(format!("data: {}\n\n", gives.replace(['\n', '\r'], " ")))
}

/// What tells an agent whose answer began that there is no more of it.
pub fn failed(why: &str) -> String {
    format!("data: {}\n\n", json!({ "error": { "message": why } }))
}

/// An answer as it comes.
pub struct Pieces<'a> {
    from: Box<dyn BufRead + 'a>,
    /// One that came whole.
    whole: Option<Vec<u8>>,
    /// What may still come.
    left: u64,
    /// What it took, without what wraps it.
    size: u64,
    calls: Vec<Begun>,
    /// The name its server has for the thinking, if there was any.
    pub thinking: Option<Thinking>,
    /// How it ended, once its server said so.
    end: Option<&'static str>,
    given: bool,
}

impl<'a> Pieces<'a> {
    /// The answer in the events `from`.
    pub fn events(from: impl BufRead + 'a) -> Self {
        Self {
            from: Box::new(from),
            whole: None,
            left: MAX_WRAPPED,
            size: 0,
            calls: Vec::new(),
            thinking: None,
            end: None,
            given: false,
        }
    }

    /// The answer of `body`, from a server that does not send it in pieces:
    /// one of each.
    pub fn whole(body: Vec<u8>) -> Self {
        Self {
            whole: Some(body),
            end: Some("stop"),
            ..Self::events(io::empty())
        }
    }

    /// The next events for the agent, `None` after the last.
    pub fn next(&mut self) -> Result<Option<String>, Failure> {
        while !self.given {
            let Some(data) = self.data()? else {
                // Its calls are whole only if it is.
                let mut end = self.end.ok_or_else(cut)?;
                self.given = true;
                let calls = self.calls.drain(..).map(|call| {
                    let arguments = Some(call.arguments).filter(|a| !a.is_empty());
                    let arguments = arguments.map(RawValue::from_string).transpose()?;
                    Ok(Call::new(call.id, call.name, arguments))
                });
                let calls: Result<Vec<Call>, serde_json::Error> = calls.collect();
                let calls = calls.map_err(|e| e.to_string())?;
                if end == "stop" && !calls.is_empty() {
                    end = "tool_calls";
                }
                let delta = Delta {
                    tool_calls: &calls,
                    ..Delta::default()
                };
                return Ok(Some(event(delta, Some(end))? + "data: [DONE]\n\n"));
            };
            if let Some(event) = self.piece(&data)? {
                return Ok(Some(event));
            }
        }
        Ok(None)
    }

    /// What the next event holds, `None` at the end.
    fn data(&mut self) -> Result<Option<Vec<u8>>, Failure> {
        if self.whole.is_some() {
            return Ok(self.whole.take());
        }
        loop {
            let mut line = Vec::new();
            let most = self.left.min(MAX_ANSWER + 1);
            let read = self.from.by_ref().take(most).read_until(b'\n', &mut line);
            let read = read.map_err(|e| match e.kind() {
                io::ErrorKind::UnexpectedEof | io::ErrorKind::ConnectionReset => cut(),
                _ => e.into(),
            })? as u64;
            self.left -= read;
            if !line.ends_with(b"\n") {
                return match read == most {
                    true => Err(too_long()),
                    false => Ok(None),
                };
            }
            match line.strip_prefix(b"data:").map(<[u8]>::trim_ascii) {
                Some(b"[DONE]") => {
                    self.end.get_or_insert("stop");
                    return Ok(None);
                }
                Some(data) => return Ok(Some(data.to_vec())),
                None => {}
            }
        }
    }

    /// The event for `data`, if it has something for the agent now.
    fn piece(&mut self, data: &[u8]) -> Result<Option<String>, Failure> {
        let bad = |_| "the model server's answer is not one".to_string();
        let piece: Piece = serde_json::from_slice(data).map_err(bad)?;
        if piece.error.is_some() {
            let why = why(data).map_or(String::new(), |why| format!(": {why}"));
            return Err(format!("the model server failed{why}").into());
        }
        let Some(choice) = piece.choices.into_iter().next() else {
            // The last of a stream may only count.
            return Ok(None);
        };
        if let Some(end) = choice.finish_reason {
            self.end = Some(if end == "length" { "length" } else { "stop" });
        }
        let came = choice.delta.unwrap_or_default();
        for part in came.tool_calls.into_iter().flatten() {
            self.call(part)?;
        }
        let some = |text: &Text| !text.inside().is_empty();
        let reasoning = came.reasoning.filter(some);
        let other = came.reasoning_content.filter(some);
        if reasoning.is_some() {
            self.thinking = Some(Thinking::Reasoning);
        } else if other.is_some() {
            self.thinking = Some(Thinking::ReasoningContent);
        }
        let (reasoning, content) = (reasoning.or(other), came.content.filter(some));
        for text in reasoning.iter().chain(&content) {
            self.takes(text.inside())?;
        }
        if reasoning.is_none() && content.is_none() {
            return Ok(None);
        }
        let delta = Delta {
            reasoning: reasoning.as_ref(),
            content: content.as_ref(),
            tool_calls: &[],
        };
        event(delta, None).map(Some)
    }

    /// Takes a call, or what follows of one.
    fn call(&mut self, part: Part) -> Result<(), Failure> {
        let Function { name, arguments } = part.function;
        let id = part.id;
        for text in id.iter().chain(&name) {
            self.takes(text.inside())?;
        }
        self.takes(arguments.as_ref().map_or("", |a| a.get()))?;
        let more = arguments.map_or(String::new(), |a| String::from(Box::<str>::from(a)));
        // By its name, as a server may give all its calls one number.
        if let Some(name) = name.filter(|n| !n.inside().is_empty()) {
            self.calls.push(Begun {
                index: part.index,
                id,
                name,
                arguments: more,
            });
            return Ok(());
        }
        let begun = self.calls.iter_mut().rfind(|c| c.index == part.index);
        // Two texts are joined without being read: each may have half of a
        // surrogate pair.
        match (begun, more.strip_prefix('"')) {
            (_, None) if more.is_empty() => Ok(()),
            (Some(call), _) if call.arguments.is_empty() => {
                call.arguments = more;
                Ok(())
            }
            (Some(call), Some(more)) if call.arguments.ends_with('"') => {
                call.arguments.pop();
                call.arguments += more;
                Ok(())
            }
            _ => Err(
                "the model server sent some of a tool's call without its start"
                    .to_string()
                    .into(),
            ),
        }
    }

    fn takes(&mut self, more: &str) -> Result<(), Failure> {
        self.size += more.len() as u64;
        match self.size > MAX_ANSWER {
            true => Err(too_long()),
            false => Ok(()),
        }
    }
}

fn cut() -> Failure {
    Failure::Server("the answer was cut".into())
}

pub fn too_long() -> Failure {
    Failure::Server(format!(
        "the answer is longer than {} MiB",
        MAX_ANSWER >> 20
    ))
}

/// A body in chunks: some servers send them to a request of HTTP/1.0 too.
pub struct Chunks<F> {
    from: F,
    /// What is left of this one.
    left: u64,
    /// The end of a chunk's line is still to come.
    within: bool,
    ended: bool,
}

impl<F: BufRead> Chunks<F> {
    pub fn of(from: F) -> Self {
        Self {
            from,
            left: 0,
            within: false,
            ended: false,
        }
    }

    fn line(&mut self) -> io::Result<String> {
        let mut line = String::new();
        self.from.by_ref().take(MAX_LINE).read_line(&mut line)?;
        match line.strip_suffix('\n') {
            Some(line) => Ok(line.trim().into()),
            None => Err(io::ErrorKind::UnexpectedEof.into()),
        }
    }
}

impl<F: BufRead> Read for Chunks<F> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.left == 0 && !self.ended {
            if self.within && !self.line()?.is_empty() {
                return Err(io::ErrorKind::InvalidData.into());
            }
            self.within = true;
            let line = self.line()?;
            let size = line.split(';').next().unwrap_or_default().trim();
            self.left = u64::from_str_radix(size, 16).map_err(|_| io::ErrorKind::InvalidData)?;
            // What follows the last one says nothing here.
            self.ended = self.left == 0;
        }
        if self.ended || buf.is_empty() {
            return Ok(0);
        }
        let read = self.from.by_ref().take(self.left).read(buf)?;
        if read == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        self.left -= read as u64;
        Ok(read)
    }
}
