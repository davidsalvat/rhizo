//! The tools the model may call: files of the cell here, and Python in
//! module `python`, added at the first snippet.

use crate::errors;
use crate::json::{self, Json};
use crate::skills::Skills;
use rhizo_control::Limits;
use rhizo_control::cell::{Add, CellReply, CellRequest};
use std::ffi::OsStr;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

/// Most bytes of a file `read_file` returns.
const READ: usize = 16_000;
/// Most bytes of a message on a channel.
const MESSAGE: usize = 64 << 10;

/// A tool: its name, its parameters in order and what the model is told.
#[derive(Debug, Clone, Copy)]
pub struct Tool {
    pub name: &'static str,
    pub(crate) params: &'static [&'static str],
    pub(crate) told: &'static str,
}

/// All of them, as `agent_chat.py` tells the model of them.
pub const TOOLS: &[Tool] = &[
    Tool {
        name: "run_python",
        params: &["code"],
        told: r#"{"type": "function", "function": {"name": "run_python", "description": "Run a short Python 3 snippet in the cell and return what it prints (4000 characters at most, 10 seconds at most).", "parameters": {"type": "object", "properties": {"code": {"type": "string", "description": "The Python code; print() what you need back (as in the REPL, a last expression's value is shown)."}}, "required": ["code"]}}}"#,
    },
    Tool {
        name: "read_file",
        params: &["path"],
        told: r#"{"type": "function", "function": {"name": "read_file", "description": "Read a text file of the cell.", "parameters": {"type": "object", "properties": {"path": {"type": "string", "description": "Its path."}}, "required": ["path"]}}}"#,
    },
    Tool {
        name: "write_file",
        params: &["path", "content"],
        told: r#"{"type": "function", "function": {"name": "write_file", "description": "Create or replace a text file of the cell.", "parameters": {"type": "object", "properties": {"path": {"type": "string", "description": "Its path."}, "content": {"type": "string", "description": "Its text."}}, "required": ["path", "content"]}}}"#,
    },
    Tool {
        name: "list_dir",
        params: &["path"],
        told: r#"{"type": "function", "function": {"name": "list_dir", "description": "List a directory of the cell (`/` for the root).", "parameters": {"type": "object", "properties": {"path": {"type": "string", "description": "Its path."}}, "required": ["path"]}}}"#,
    },
];

/// Writes the list of `tools` a request carries.
pub fn tell(out: &mut Vec<u8>, tools: &[Tool]) {
    out.push(b'[');
    for (i, tool) in tools.iter().enumerate() {
        out.extend(if i > 0 { &b", "[..] } else { b"" });
        out.extend(tool.told.as_bytes());
    }
    out.push(b']');
}

/// What Python's `str` gives for an argument: a text itself, `True`,
/// `False` and `None`, anything else as JSON.
pub fn as_text(value: &Json) -> Vec<u8> {
    match value {
        Json::Text(t) => t.clone(),
        Json::Null => b"None".into(),
        Json::Bool(true) => b"True".into(),
        Json::Bool(false) => b"False".into(),
        other => {
            let mut out = Vec::new();
            other.write(&mut out);
            out
        }
    }
}

/// A result, or the error the model reads after `error: `.
type Outcome = Result<Vec<u8>, Vec<u8>>;

/// What the tools keep between calls.
#[derive(Debug, Default)]
pub struct Tools {
    skills: Skills,
    python: Option<File>,
    /// Requests sent to modules `python`, and modules added: each takes a
    /// label of its own, so that a copy of this cell adds one beside its
    /// reset channel.
    requests: u64,
    added: u64,
}

impl Tools {
    pub fn with(skills: Skills) -> Self {
        Self {
            skills,
            ..Self::default()
        }
    }

    /// Runs `tool` with the members `args`, as Python calls a function
    /// with keyword arguments.
    pub fn run(&mut self, tool: &Tool, args: &[(Vec<u8>, Json)]) -> Vec<u8> {
        let outcome = arguments(tool, args).and_then(|a| match tool.name {
            "run_python" => self.run_python(&a[0]),
            "read_file" => read_file(&a[0]),
            "write_file" => write_file(&a[0], &a[1]),
            "read_skill" => self.skills.read(&a[0]),
            _ => list_dir(&a[0]),
        });
        outcome.unwrap_or_else(|why| [b"error: ", &why[..]].concat())
    }

    /// The result of `code` from the module's `repl:python` session.
    fn run_python(&mut self, code: &[u8]) -> Outcome {
        for _ in 0..2 {
            let mut channel = match self.python.take() {
                Some(c) => c,
                None => self.add_python()?,
            };
            self.requests += 1;
            let id = self.requests;
            let mut request = b"{\"code\": ".to_vec();
            json::write_text(&mut request, code);
            request.extend(format!(", \"id\": {id}}}").bytes());
            if request.len() > MESSAGE {
                self.python = Some(channel);
                return Err(b"the snippet is too long".into());
            }
            let mut reply = vec![0; MESSAGE];
            let n = match channel.write(&request) {
                Ok(1..) => channel.read(&mut reply).unwrap_or(0),
                _ => 0,
            };
            if n == 0 {
                // The module ended, or this is a copy and its channel reads
                // as reset: add it again, once.
                continue;
            }
            self.python = Some(channel);
            let reply = json::parse(&reply[..n]).unwrap_or(Json::Null);
            let text = |name| reply.get(name).and_then(Json::text);
            return match (text("output"), text("error")) {
                (Some(output), _) => Ok(output.into()),
                (_, Some(error)) => Err(error.into()),
                _ => {
                    let of = match reply.get("id") {
                        Some(Json::Number(n) | Json::Text(n)) => n,
                        _ => &b"None"[..],
                    };
                    let to = format!(" to request {id}");
                    Err([b"reply ", of, to.as_bytes()].concat())
                }
            };
        }
        Err(b"module python ended".into())
    }

    /// Adds module `python` as a child and opens the channel to it.
    fn add_python(&mut self) -> Result<File, Vec<u8>> {
        self.added += 1;
        let label = format!("python-{}", self.added);
        add("python", &label).map_err(|errno| {
            let why = errors::words(errno);
            format!("cannot add module python: {why}").into_bytes()
        })?;
        let path = format!("/run/rhizo/chan/{label}");
        open_both(&path).map_err(|e| {
            let why = errors::words(e.raw_os_error().unwrap_or(0));
            format!("{path}: {why}").into_bytes()
        })
    }
}

fn open_both(path: &str) -> io::Result<File> {
    File::options().read(true).write(true).open(path)
}

/// The request for module `module`, any version, as the child `label`.
fn add_request(module: &str, label: &str) -> Vec<u8> {
    let request = CellRequest::Add(Add {
        module: module.into(),
        version: Vec::new(),
        label: label.into(),
        // Less than the module's least limits: it gets those. None at all
        // (the default) would be past what this cell has to give.
        limits: Limits {
            memory: 0,
            cpu_ns: 0,
            sockets: 0,
            cells: 0,
        },
        delegate: None,
    });
    request.encode(1)
}

/// Asks the kernel for a module ([`add_request`]); else the error number.
fn add(module: &str, label: &str) -> Result<(), i32> {
    const EPROTO: i32 = 71;
    let errno = |e: io::Error| e.raw_os_error().unwrap_or(EPROTO);
    let mut kernel = open_both("/run/rhizo/kernel").map_err(errno)?;
    let mut reply = [0; 64];
    kernel
        .write_all(&add_request(module, label))
        .map_err(errno)?;
    let n = kernel.read(&mut reply).map_err(errno)?;
    match CellReply::decode(&reply[..n]) {
        Ok((_, CellReply::Done(_))) => Ok(()),
        Ok((_, CellReply::Failed(errno))) => Err(errno.into()),
        Err(_) => Err(EPROTO),
    }
}

/// The texts for the parameters of `tool`, in order; an argument it has
/// not, or else one missing, is an error.
fn arguments(tool: &Tool, args: &[(Vec<u8>, Json)]) -> Result<Vec<Vec<u8>>, Vec<u8>> {
    let mut given = vec![None; tool.params.len()];
    for (name, value) in args {
        let Some(p) = tool.params.iter().position(|p| p.as_bytes() == name) else {
            let why = format!("{}() got an unexpected keyword argument '", tool.name);
            return Err([why.as_bytes(), name, b"'"].concat());
        };
        given[p] = Some(as_text(value));
    }
    let missing: Vec<String> = (tool.params.iter().zip(&given))
        .filter(|(_, g)| g.is_none())
        .map(|(p, _)| format!("'{p}'"))
        .collect();
    if missing.is_empty() {
        return Ok(given.into_iter().flatten().collect());
    }
    let why = format!(
        "{}() missing {} required positional argument{}: {}",
        tool.name,
        missing.len(),
        if missing.len() > 1 { "s" } else { "" },
        missing.join(" and ")
    );
    Err(why.into())
}

/// `e` on `path` as Python writes it.
fn os_error(e: &io::Error, path: &[u8]) -> Vec<u8> {
    match e.raw_os_error() {
        Some(_) => [errors::text(e).as_bytes(), b": '", path, b"'"].concat(),
        // The one other error: a name with a zero byte.
        None => b"embedded null byte".into(),
    }
}

fn path(name: &[u8]) -> &Path {
    Path::new(OsStr::from_bytes(name))
}

fn read_file(name: &[u8]) -> Outcome {
    let mut data = Vec::new();
    File::open(path(name))
        .and_then(|f| f.take(READ as u64 + 1).read_to_end(&mut data))
        .map_err(|e| os_error(&e, name))?;
    let mut out = Vec::new();
    let mut at = 0;
    while at < data.len().min(READ) {
        let from = at;
        match json::next_char(&data, &mut at) {
            json::INVALID if at == from + 1 => out.extend("\u{fffd}".bytes()),
            _ => out.extend(&data[from..at]),
        }
    }
    if data.len() > READ {
        out.extend(b"\n[truncated]");
    }
    Ok(out)
}

fn write_file(name: &[u8], content: &[u8]) -> Outcome {
    if let Some(slash @ 1..) = name.iter().rposition(|b| *b == b'/') {
        let dir = &name[..slash];
        let ends = (1..slash).filter(|i| name[*i] == b'/').chain([slash]);
        for end in ends {
            match fs::create_dir(path(&name[..end])) {
                Err(e) if e.kind() != io::ErrorKind::AlreadyExists => {
                    return Err(os_error(&e, dir));
                }
                _ => {}
            }
        }
    }
    fs::write(path(name), content).map_err(|e| os_error(&e, name))?;
    let (mut at, mut chars) = (0, 0);
    while at < content.len() {
        json::next_char(content, &mut at);
        chars += 1;
    }
    let wrote = format!("wrote {chars} characters to ");
    Ok([wrote.as_bytes(), name].concat())
}

fn list_dir(name: &[u8]) -> Outcome {
    let dir = if name.is_empty() { b"/" } else { name };
    let mut names = fs::read_dir(path(dir))
        .and_then(|entries| {
            entries
                .map(|e| e.map(|e| e.file_name().as_bytes().to_vec()))
                .collect::<io::Result<Vec<_>>>()
        })
        .map_err(|e| os_error(&e, dir))?;
    names.sort();
    for name in &mut names {
        if path(dir).join(path(name)).is_dir() {
            name.push(b'/');
        }
    }
    match names.is_empty() {
        true => Ok(b"(empty)".into()),
        false => Ok(names.join(&b'\n')),
    }
}

#[cfg(test)]
mod tests {
    /// The bytes `rz_add` of `cells/c/rhizo_mod.h` sends.
    #[test]
    fn a_module_is_asked_for_with_its_least_limits() {
        let frame = [
            &[1, b'Z', rhizo_control::VERSION, 0x27][..],
            &[1, 0, 0, 0, 50, 0, 0, 0],
            b"\x06\0\0\0python\0\0\0\0\x08\0\0\0python-1",
            &[0; 24],
        ];
        assert_eq!(super::add_request("python", "python-1"), frame.concat());
    }
}
