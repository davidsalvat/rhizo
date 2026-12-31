//! The skills in the cell's `/skills` (change `add-cell-creator`, D6):
//! instructions the model reads when it needs them. It is told their names
//! and what they are for; `read_skill` gives the rest.

use crate::tools::Tool;
use std::ffi::OsStr;
use std::fs::{self, File};
use std::io::{self, Read};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

/// Skills a cell may have, and the most read of each: more than `rhizo`
/// puts in one, but the cell may change its copy.
const MAX: usize = 4;
const READ: u64 = 8 << 10;
/// Most bytes of a description: 200 characters.
const DESCRIPTION: usize = 800;

/// Said to the model before the names.
const TOLD: &[u8] = b"\n\nYou have skills: written instructions for some kinds of task. When one fits what the user asks, first call read_skill with its name, and then do what it says. Skills:";

pub(crate) const READ_SKILL: Tool = Tool {
    name: "read_skill",
    params: &["name"],
    told: r#"{"type": "function", "function": {"name": "read_skill", "description": "Read the instructions of one of your skills.", "parameters": {"type": "object", "properties": {"name": {"type": "string", "description": "The skill's name."}}, "required": ["name"]}}}"#,
};

/// The skills found, by name: what each is for.
#[derive(Debug, Default)]
pub struct Skills {
    dir: PathBuf,
    found: Vec<(Vec<u8>, Vec<u8>)>,
}

impl Skills {
    /// Those in `dir`, in the order of their names; what is none is left out.
    pub fn of(dir: &Path) -> Self {
        let entries = fs::read_dir(dir).into_iter().flatten().flatten();
        let mut names: Vec<_> = entries
            .map(|e| e.file_name().as_bytes().to_vec())
            .filter(|n| is_name(n))
            .collect();
        names.sort();
        let about = |name: Vec<u8>| {
            let text = text(dir, &name).ok()?;
            let (head, _) = parts(&text)?;
            let about = (head.split(|b| *b == b'\n'))
                .find_map(|l| l.strip_prefix(b"description:"))?
                .trim_ascii();
            let known = !about.is_empty() && about.len() <= DESCRIPTION;
            known.then(|| (name, about.to_vec()))
        };
        Self {
            dir: dir.into(),
            found: names.into_iter().filter_map(about).take(MAX).collect(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.found.is_empty()
    }

    /// Tells the model of them, at the end of `system`.
    pub(crate) fn tell(&self, system: &mut Vec<u8>) {
        if self.is_empty() {
            return;
        }
        system.extend(TOLD);
        for (name, about) in &self.found {
            system.extend([b"\n- ", &name[..], b": ", about].concat());
        }
    }

    /// The instructions of skill `name`, as its file has them now.
    pub(crate) fn read(&self, name: &[u8]) -> Result<Vec<u8>, Vec<u8>> {
        if !self.found.iter().any(|(n, _)| n == name) {
            let names: Vec<&[u8]> = self.found.iter().map(|(n, _)| &n[..]).collect();
            let there = names.join(&b", "[..]);
            return Err([b"no such skill; there are: ", &there[..]].concat());
        }
        let text = text(&self.dir, name).map_err(|_| b"its file cannot be read".to_vec())?;
        let rest = parts(&text).map_or(&text[..], |(_, rest)| rest);
        // It may have been cut inside a character.
        Ok(String::from_utf8_lossy(rest.trim_ascii())
            .into_owned()
            .into())
    }
}

/// 1 to 64 letters, digits, `.`, `_` or `-`, as `rhizo` names a skill.
fn is_name(name: &[u8]) -> bool {
    let label = |b: &u8| b.is_ascii_alphanumeric() || b"._-".contains(b);
    matches!(name.len(), 1..=64) && name[0] != b'.' && name.iter().all(label)
}

fn text(dir: &Path, name: &[u8]) -> io::Result<Vec<u8>> {
    let mut text = Vec::new();
    File::open(dir.join(OsStr::from_bytes(name)).join("SKILL.md"))?
        .take(READ)
        .read_to_end(&mut text)?;
    Ok(text)
}

/// What is between the two lines `---` of a `SKILL.md`, and what is after.
fn parts(text: &[u8]) -> Option<(&[u8], &[u8])> {
    let text = text.strip_prefix(b"---\n")?;
    let end = text.windows(5).position(|w| w == b"\n---\n")?;
    Some((&text[..end], &text[end + 5..]))
}
