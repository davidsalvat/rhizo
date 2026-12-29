//! What a command of an image starts (design D7 of `add-images`): the file
//! its first word names, found as a shell in the working directory would, and
//! a script's interpreter. The image is hostile input: each step looks up one
//! name.

use crate::{ExecError, first_line};
use alloc::string::String;
use alloc::vec::Vec;
use core::fmt;
use rhizo_cell::elf::ElfError;
use rhizo_fs::{Fs, Kind, PATH_MAX};

/// Programs whose scripts start others: not until a cell can (design D8).
const SHELLS: [&[u8]; 6] = [b"sh", b"ash", b"bash", b"dash", b"ksh", b"zsh"];

/// The program a command starts.
#[derive(Debug, PartialEq, Eq)]
pub struct Program {
    pub file: Vec<u8>,
    pub argv: Vec<Vec<u8>>,
}

/// Why a command starts nothing: of the file named.
#[derive(Debug, PartialEq, Eq)]
pub enum NoStart {
    /// No regular file has this name.
    NotThere(Vec<u8>),
    /// A script without the name of an interpreter.
    NoInterpreter(Vec<u8>),
    /// A script of a shell.
    OfShell(Vec<u8>),
    Refused(Vec<u8>, ExecError),
}

impl fmt::Display for NoStart {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let text = String::from_utf8_lossy;
        let (file, why) = match self {
            Self::NotThere(name) => return write!(f, "the image has no program {}", text(name)),
            Self::NoInterpreter(file) => (file, "names no interpreter after `#!`"),
            Self::OfShell(file) => (
                file,
                "is a script of a shell, which starts other programs, and a cell runs one: name \
                 the program with `--entrypoint`",
            ),
            Self::Refused(file, e) => {
                write!(f, "{} ", text(file))?;
                return match e {
                    ExecError::Elf(ElfError::NotElf) => f.write_str("is no program"),
                    ExecError::Elf(ElfError::BadInterpreter) => {
                        f.write_str("needs a dynamic linker that is not there, or no good one")
                    }
                    ExecError::Elf(ElfError::OutOfMemory) => f.write_str("is too large to start"),
                    ExecError::Elf(e) => write!(f, "cannot start: {e:?}"),
                    ExecError::File(e) => write!(f, "cannot be read: {e:?}"),
                };
            }
        };
        write!(f, "{} {why}", text(file))
    }
}

/// Whether a word of `text` names a shell: `/bin/sh`, `/usr/bin/env sh`.
pub fn is_shell(text: &[u8]) -> bool {
    let mut words = text.split(|b| matches!(b, b' ' | b'\t'));
    words.any(|w| SHELLS.contains(&w.rsplit(|&b| b == b'/').next().unwrap_or_default()))
}

/// The program of a command being looked for.
#[derive(Debug)]
pub struct Lookup {
    argv: Vec<Vec<u8>>,
    path: Vec<u8>,
    /// Where the next directory of `path` starts: past its end if none does.
    at: usize,
}

impl Lookup {
    /// For `argv`, which has a first word, with `path` the value of `PATH`.
    pub fn new(argv: Vec<Vec<u8>>, path: &[u8]) -> Self {
        let path = path.to_vec();
        Self { argv, path, at: 0 }
    }

    /// Looks up the next name in `fs`; `None` if there are more. Once it
    /// gave something it is over.
    pub fn step(&mut self, fs: &Fs) -> Option<Result<Program, NoStart>> {
        let name = &self.argv[0];
        let file = if name.contains(&b'/') {
            self.at = self.path.len() + 1;
            name.clone()
        } else {
            let mut dirs = self.path[self.at..].split(|&b| b == b':');
            let dir = dirs.next().unwrap_or_default();
            self.at += dir.len() + 1;
            match dir {
                b"" => name.clone(),
                dir => [dir, b"/", name].concat(),
            }
        };
        let is_file = |s: rhizo_fs::Stat| s.kind == Kind::File;
        // As Linux, which passes over a name too long.
        if file.len() < PATH_MAX && fs.stat(None, &file).is_ok_and(is_file) {
            return Some(self.program(fs, file));
        }
        (self.at > self.path.len()).then(|| Err(NoStart::NotThere(self.argv[0].clone())))
    }

    /// `file`, or the interpreter it names if it is a script.
    fn program(&mut self, fs: &Fs, file: Vec<u8>) -> Result<Program, NoStart> {
        let mut argv = core::mem::take(&mut self.argv);
        let head = match fs.held_file(None, &file) {
            Ok(held) => held.page(0),
            Err(e) => return Err(NoStart::Refused(file, ExecError::File(e))),
        };
        let Some(line) = head.bytes().strip_prefix(b"#!") else {
            return Ok(Program { file, argv });
        };
        let Some((interpreter, arg)) = first_line(line) else {
            return Err(NoStart::NoInterpreter(file));
        };
        if is_shell(&interpreter) || arg.as_ref().is_some_and(|a| is_shell(a)) {
            return Err(NoStart::OfShell(file));
        }
        let script = [Some(interpreter.clone()), arg, Some(file)];
        argv.splice(..1, script.into_iter().flatten());
        let file = interpreter;
        Ok(Program { file, argv })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What `name` starts with `path`, and in how many steps.
    fn starts(fs: &Fs, name: &str, path: &str) -> (Result<String, String>, usize) {
        let mut lookup = Lookup::new(alloc::vec![name.into(), b"x".to_vec()], path.as_bytes());
        let mut steps = 1;
        let found = loop {
            match lookup.step(fs) {
                Some(found) => break found,
                None => steps += 1,
            }
        };
        let argv = |p: Program| {
            let argv = p.argv.join(&b' ');
            [p.file, argv]
                .map(|w| String::from_utf8(w).unwrap())
                .join(": ")
        };
        (found.map(argv).map_err(|e| alloc::format!("{e}")), steps)
    }

    /// One name a step, whatever `PATH` holds; one too long is passed over,
    /// links that go round end, and a script starts its interpreter only once.
    #[test]
    fn each_step_looks_up_one_name() {
        let mut fs = Fs::new();
        fs.mkdir(None, b"/bin").unwrap();
        fs.mkdir(None, b"/bin/dir").unwrap();
        fs.put_file(b"/bin/app", b"x").unwrap();
        fs.put_file(b"/bin/one", b"#!/bin/two -a b\n").unwrap();
        fs.put_file(b"/bin/two", b"#!/bin/app\n").unwrap();
        fs.symlink(b"/round", None, b"/round").unwrap();
        let app = || Ok("/bin/app: app x".into());
        assert_eq!(starts(&fs, "app", "/bin"), (app(), 1));
        assert_eq!(starts(&fs, "app", "/no:/round::/bin:/no"), (app(), 4));
        let long = "/bin/dir/..".repeat(400) + ":/bin";
        assert_eq!(starts(&fs, "app", &long), (app(), 2));
        let two = "/bin/two: /bin/two -a b /bin/one x";
        assert_eq!(starts(&fs, "one", "/bin"), (Ok(two.into()), 1));

        let none = |name| Err(alloc::format!("the image has no program {name}"));
        assert_eq!(starts(&fs, "dir", "/bin"), (none("dir"), 1));
        assert_eq!(starts(&fs, "/round", "/bin:/no"), (none("/round"), 1));
        assert_eq!(starts(&fs, "gone", &":".repeat(999)), (none("gone"), 1000));
    }
}
