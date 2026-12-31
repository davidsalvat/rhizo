//! The paths the gate gave, each with its model: in `gate.json`, so that an
//! agent finds its model after the gate, or the VM, ended.

use super::model::Server;
use super::pieces::Thinking;
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use std::fs;
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

/// Most paths: one more takes the place of the one unused for longest.
pub const MAX_PATHS: usize = 1024;
/// Most requests of a path at once.
pub const MAX_OPEN: usize = 8;

/// The model of a path.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Model {
    pub server: Server,
    pub model: String,
}

#[derive(Debug, Serialize, Deserialize)]
struct Entry {
    /// The digest of the path: the file opens no model.
    path: String,
    #[serde(flatten)]
    model: Model,
    #[serde(skip)]
    open: usize,
    /// The name its server last had for what its model thinks. Not kept: it
    /// goes back to it within a turn only.
    #[serde(skip)]
    thinking: Option<Thinking>,
}

#[derive(Debug)]
pub struct Book {
    dir: PathBuf,
    /// The one used last is last. The file has the order of its last writing.
    entries: Vec<Entry>,
}

fn digest(path: &str) -> String {
    let digest = Sha256::digest(path.as_bytes());
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

impl Book {
    /// What `dir` keeps; nothing, and why, if it cannot be read.
    pub fn read(dir: &Path) -> (Book, Option<String>) {
        let file = dir.join("gate.json");
        let read = match fs::read(&file) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
            Err(e) => Err(e.to_string()),
            Ok(bytes) => serde_json::from_slice(&bytes).map_err(|e| e.to_string()),
        };
        let why = read.as_ref().err();
        let why = why.map(|e| format!("{}: {e}: agents from before have no model", file.display()));
        let book = Book {
            dir: dir.into(),
            entries: read.unwrap_or_default(),
        };
        (book, why)
    }

    /// A new path to `model`.
    pub fn open(&mut self, model: Model) -> Result<String, String> {
        let path = format!("{:032x}", u128::from_ne_bytes(crate::keys::random()?));
        let mut dropped = None;
        if self.entries.len() >= MAX_PATHS {
            let unused = self.entries.iter().position(|e| e.open == 0);
            let unused = unused.ok_or("every path is in use")?;
            dropped = Some((unused, self.entries.remove(unused)));
        }
        self.entries.push(Entry {
            path: digest(&path),
            model,
            open: 0,
            thinking: None,
        });
        self.write().inspect_err(|_| {
            self.entries.pop();
            if let Some((at, entry)) = dropped {
                self.entries.insert(at, entry);
            }
        })?;
        Ok(path)
    }

    /// Gives `path` another model, from its next request on: `path`.
    pub fn change(&mut self, path: String, model: Model) -> Result<String, String> {
        let digest = digest(&path);
        let at = self.entries.iter().position(|e| e.path == digest);
        let at = at.ok_or("the model gate does not know that agent any more")?;
        if self.entries[at].open > 0 {
            return Err("its model is answering: wait until it ends".into());
        }
        let before = std::mem::replace(&mut self.entries[at].model, model);
        self.write()
            .inspect_err(|_| self.entries[at].model = before)?;
        // Another server may have another name for it.
        self.entries[at].thinking = None;
        Ok(path)
    }

    /// Replaces the file whole: a stop in between leaves one or the other.
    fn write(&self) -> Result<(), String> {
        let (file, new) = (self.dir.join("gate.json"), self.dir.join("gate.json.new"));
        let bytes = serde_json::to_vec(&self.entries).map_err(|e| e.to_string())?;
        let mut options = fs::OpenOptions::new();
        let options = options.write(true).create(true).truncate(true).mode(0o600);
        let written = options.open(&new).and_then(|mut f| {
            f.write_all(&bytes)?;
            f.sync_all()?;
            fs::rename(&new, &file)
        });
        written.map_err(|e| format!("cannot write {}: {e}", file.display()))
    }

    /// The place in the book of `path`, which is used now.
    pub fn find(&mut self, path: &str) -> Option<String> {
        let path = digest(path);
        let at = self.entries.iter().position(|e| e.path == path)?;
        self.entries[at..].rotate_left(1);
        Some(path)
    }

    /// Begins a request of what [`find`](Self::find) found: its model
    /// and the name its server has for the thinking, or `None` if there are
    /// as many as there may be.
    pub fn begin(&mut self, found: &str) -> Option<(Model, Option<Thinking>)> {
        let entry = self.entries.iter_mut().find(|e| e.path == found)?;
        if entry.open == MAX_OPEN {
            return None;
        }
        entry.open += 1;
        Some((entry.model.clone(), entry.thinking))
    }

    /// The server of `found` has the name `thinking` for the thinking.
    pub fn thinks(&mut self, found: &str, thinking: Thinking) {
        if let Some(entry) = self.entries.iter_mut().find(|e| e.path == found) {
            entry.thinking = Some(thinking);
        }
    }

    /// A request that [`begin`](Self::begin) let begin ended.
    pub fn end(&mut self, found: &str) {
        if let Some(entry) = self.entries.iter_mut().find(|e| e.path == found) {
            entry.open -= 1;
        }
    }
}
