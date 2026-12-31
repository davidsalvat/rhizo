//! `rhizo create FILE` (change `add-cell-creator`): a cell from its sheet, a
//! TOML file that says all the cell gets. What it does not say is closed or
//! low, and a line that `rhizo` does not know is refused.
//!
//! [`Sheet::resolve`] reads the files it names, and [`Resolved::text`] writes
//! all of it in one fixed form: itself a sheet, with each file's size and hash.
//! Its digest is what is approved, and the cell is made from what was read
//! (design D2). It is a program, an image, or with a model an agent to talk to.

use crate::approvals::{bytes, count, row, seen, time, wrapped};
use crate::args::{FileValue, Run};
use crate::client::Client;
use crate::state::Dir;
use crate::{audit, gate, image, module, tree};
use rhizo_control::{Egress, OnDeadline, Proto, Rule};
use serde_json::json;
use std::io::{IsTerminal, Read, Write};
use std::net::SocketAddrV4;
use std::path::Path;
use std::time::Duration;

pub mod check;
pub mod group;
pub mod skill;
pub mod summary;
pub mod unused;
pub mod write;

use skill::Skill;

/// Most bytes of a sheet.
const SHEET_MAX: usize = 16 << 10;
/// Most files it names.
const FILES_MAX: usize = 32;
/// Most bytes of its files together: they go to the kernel in the request
/// that makes the cell, of 1 MiB, with room for the rest of it.
const CONTENTS_MAX: usize = 960 << 10;
/// Most arguments, and most bytes of a text.
const ARGS_MAX: usize = 64;
const TEXT_MAX: usize = 1024;
/// The program of a cell with a model.
const AGENT: &str = "chat";

/// A sheet as written, what it left out filled in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sheet {
    pub name: String,
    /// Words, shown as words: they decide nothing.
    pub purpose: String,
    /// Empty with an image.
    pub program: String,
    pub image: Option<Image>,
    pub model: Option<Model>,
    pub args: Vec<String>,
    pub memory: u64,
    /// In thousandths of a CPU.
    pub cpus: u32,
    pub cpu_ns: u64,
    pub sockets: u32,
    pub network: Egress,
    /// Time it may be live before it is ended.
    pub ends: u64,
    /// Time without work before it is suspended, 0 for never.
    pub unused: u64,
    pub files: Vec<File>,
    pub skills: Vec<Asked>,
}

/// A saved image, by its file or the name it was pulled by.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Image {
    pub name: String,
    /// The digest a sheet in the fixed form gives, or the one found.
    pub pinned: Option<String>,
}

/// The model of an agent, which it reaches through the gate and no other way.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Model {
    pub name: String,
    /// `http://IP:PORT`, as this computer has it.
    pub server: String,
}

impl Model {
    /// As rules have it: `NAME SERVER`.
    fn listed(&self) -> String {
        format!("{} {}", self.name, self.server)
    }

    /// One of a list of rules.
    fn of(listed: &str) -> Option<Self> {
        let (name, server) = listed.split_once(' ')?;
        let (name, server) = (name.into(), server.into());
        Some(Self { name, server }).filter(|m| m.at().is_some())
    }

    /// Where its server is; `None` if it is not all there, or not written
    /// the one way.
    fn at(&self) -> Option<SocketAddrV4> {
        let word = |c: char| c.is_ascii_graphic();
        let named = !self.name.is_empty() && self.name.chars().all(word);
        let at: SocketAddrV4 = self.server.strip_prefix("http://")?.parse().ok()?;
        (named && self.server == format!("http://{at}")).then_some(at)
    }

    /// Whether what is said to it stays on this computer.
    fn is_here(&self) -> bool {
        self.at().is_some_and(|at| at.ip().is_loopback())
    }
}

/// A skill a sheet names: one that `rhizo` brings, or one in a folder.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Asked {
    pub name: String,
    pub from: Option<String>,
    /// The digest a sheet in the fixed form gives.
    pub pinned: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct File {
    /// On the host, as the sheet's folder sees it.
    pub from: String,
    pub at: String,
    /// What a sheet in the fixed form says it holds.
    pub pinned: Option<String>,
    /// It is a program that agents wrote for this cell and whose checks
    /// passed: nothing of the owner's. Known once it is read.
    pub ours: bool,
}

/// A sheet with its files read.
#[derive(Debug, Clone)]
pub struct Resolved {
    pub sheet: Sheet,
    /// Of each of its files, in order.
    pub contents: Vec<Vec<u8>>,
    /// Its skills, in order.
    skills: Vec<Skill>,
}

/// A value of the few TOML forms a sheet has.
#[derive(Debug, PartialEq, Eq)]
enum Value {
    Text(String),
    List(Vec<String>),
    /// Unquoted: a number.
    Bare(String),
}

/// Takes a string off the front of `s`, past its first quote.
fn text(s: &str) -> Option<(String, &str)> {
    let mut out = String::new();
    let mut chars = s.char_indices();
    while let Some((i, c)) = chars.next() {
        match c {
            '"' => return Some((out, &s[i + 1..])),
            '\\' => out.push(match chars.next()?.1 {
                'n' => '\n',
                't' => '\t',
                c @ ('"' | '\\') => c,
                _ => return None,
            }),
            // As TOML has it: the others are written as escapes, not taken here.
            c if c.is_control() && c != '\t' => return None,
            c => out.push(c),
        }
    }
    None
}

/// The value on the rest of a line, which may end in a comment.
fn value(s: &str) -> Option<Value> {
    let s = s.trim();
    let (value, rest) = if let Some(s) = s.strip_prefix('"') {
        let (t, rest) = text(s)?;
        (Value::Text(t), rest)
    } else if let Some(mut s) = s.strip_prefix('[') {
        let mut list = Vec::new();
        loop {
            s = s.trim_start();
            if let Some(rest) = s.strip_prefix(']') {
                break (Value::List(list), rest);
            }
            let (t, rest) = text(s.strip_prefix('"')?)?;
            list.push(t);
            s = rest.trim_start();
            match s.strip_prefix(',') {
                Some(rest) => s = rest,
                None if s.starts_with(']') => {}
                None => return None,
            }
        }
    } else {
        let end = s.find(|c: char| c == '#' || c.is_whitespace());
        let (n, rest) = s.split_at(end.unwrap_or(s.len()));
        let number = n.starts_with(|c: char| c.is_ascii_digit())
            && n.bytes().all(|b| b.is_ascii_digit() || b == b'.');
        number.then(|| (Value::Bare(n.into()), rest))?
    };
    let rest = rest.trim();
    (rest.is_empty() || rest.starts_with('#')).then_some(value)
}

/// `s` as [`text`] reads it.
pub fn quoted(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '\n' => out += "\\n",
            '\t' => out += "\\t",
            '"' | '\\' => out.extend(['\\', c]),
            c => out.push(c),
        }
    }
    out + "\""
}

/// `path` from `folder`, whole, as a sheet holds it.
fn whole(folder: &Path, path: &str) -> Result<String, String> {
    let whole = std::path::absolute(folder.join(path)).ok();
    (whole.as_deref().and_then(Path::to_str))
        .filter(|p| !p.chars().any(|c| c.is_control() && !"\n\t".contains(c)))
        .map(String::from)
        .ok_or_else(|| {
            let path = crate::shown(path.as_bytes());
            format!("{path}: its path has characters that a sheet does not hold")
        })
}

/// 1 to 64 letters, digits, `.`, `_` or `-`.
fn is_label(s: &str) -> bool {
    let label = |b: u8| b.is_ascii_alphanumeric() || b"._-".contains(&b);
    !s.is_empty() && s.len() <= 64 && s.bytes().all(label)
}

/// Whether the network `wide` has all of `asked`. In doubt, no: a rule that
/// only several of `wide` cover together is not within it.
fn reaches(wide: &Egress, asked: &Egress) -> bool {
    let within = |wide: &Rule, r: &Rule| {
        let mask = u32::MAX.checked_shl(32 - u32::from(wide.prefix.min(32)));
        let net = |addr| u32::from_be_bytes(addr) & mask.unwrap_or(0);
        (wide.proto == Proto::Any || wide.proto == r.proto)
            && wide.prefix <= r.prefix
            && net(wide.addr) == net(r.addr)
            && wide.lo <= r.lo
            && r.hi <= wide.hi
            && (wide.opens || !r.opens)
    };
    match (wide, asked) {
        (_, Egress::None) => true,
        (Egress::Full, Egress::Rules(asked)) => asked.iter().all(|r| !r.opens),
        (Egress::Rules(wide), Egress::Rules(asked)) => {
            asked.iter().all(|r| wide.iter().any(|w| within(w, r)))
        }
        (wide, Egress::Full) => *wide == Egress::Full,
        (Egress::None, _) => false,
    }
}

/// A place in a cell's files that a sheet may put one at.
fn is_place(at: &str) -> bool {
    let Some(path) = at.strip_prefix('/') else {
        return false;
    };
    path.split('/')
        .all(|p| !matches!(p, "" | "." | "..") && p.len() < 256)
        && !["run/rhizo", "proc", "dev"]
            .iter()
            .any(|kept| path == *kept || path.starts_with(&format!("{kept}/")))
}

impl Sheet {
    /// What a sheet that names only its program gives.
    fn closed() -> Self {
        Self {
            name: String::new(),
            purpose: String::new(),
            program: String::new(),
            image: None,
            model: None,
            args: Vec::new(),
            memory: 128 << 20,
            cpus: 1000,
            cpu_ns: 600_000_000_000,
            sockets: 16,
            network: Egress::None,
            ends: 24 * 3_600_000_000_000,
            unused: 3_600_000_000_000,
            files: Vec::new(),
            skills: Vec::new(),
        }
    }

    pub fn parse(source: &str) -> Result<Self, String> {
        if source.len() > SHEET_MAX {
            return Err("a sheet has at most 16 KiB".into());
        }
        let mut sheet = Self::closed();
        let mut seen: Vec<String> = Vec::new();
        // `file.`, `skill.` or `model.` in one of those, empty before any.
        let mut table = "";
        for (n, line) in source.lines().enumerate() {
            let at = |why: String| format!("line {}: {why}", n + 1);
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let header = |name: &str| {
                let rest = line.strip_prefix(name).map(str::trim_start);
                rest.is_some_and(|r| r.is_empty() || r.starts_with('#'))
            };
            let of = if header("[[file]]") {
                if sheet.files.len() == FILES_MAX {
                    return Err(at(format!("more than {FILES_MAX} files")));
                }
                sheet.files.push(File::default());
                "file."
            } else if header("[[skill]]") {
                if sheet.skills.len() == skill::MAX {
                    return Err(at(format!("more than {} skills", skill::MAX)));
                }
                sheet.skills.push(Asked::default());
                "skill."
            } else if header("[model]") {
                if sheet.model.is_some() {
                    return Err(at("`[model]` twice".into()));
                }
                sheet.model = Some(Model::default());
                "model."
            } else {
                ""
            };
            if !of.is_empty() {
                table = of;
                seen.retain(|k| !k.starts_with(table));
                continue;
            }
            let shown = crate::shown(line.as_bytes());
            let (key, rest) = line
                .split_once('=')
                .ok_or_else(|| at(format!("`{shown}` is not known")))?;
            let key = format!("{table}{}", key.trim());
            if seen.contains(&key) {
                return Err(at(format!("`{}` twice", crate::shown(key.as_bytes()))));
            }
            let value = value(rest).ok_or_else(|| {
                at(format!(
                    "`{shown}`: a \"text\", a number or a list of texts"
                ))
            })?;
            sheet.set(&key, value).map_err(at)?;
            seen.push(key);
        }
        if !seen.iter().any(|k| k == "rhizo-cell") {
            return Err("`rhizo-cell = 1` is missing: is it a sheet?".into());
        }
        if sheet.model.is_some() {
            if sheet.program.is_empty() && sheet.image.is_none() {
                sheet.program = AGENT.into();
            }
            // An agent needs less than a program that nobody knows.
            if !seen.iter().any(|k| k == "memory") {
                sheet.memory = 32 << 20;
            }
        }
        if sheet.name.is_empty() {
            sheet.name = match &sheet.image {
                // `oven/bun:1.5.0` is `bun`.
                Some(image) => {
                    let last = image.name.rsplit('/').next().unwrap_or_default();
                    last.split([':', '@']).next().unwrap_or_default().into()
                }
                None => sheet.program.clone(),
            };
        }
        sheet.check()?;
        Ok(sheet)
    }

    fn set(&mut self, key: &str, value: Value) -> Result<(), String> {
        let name = key.split_once('.').map_or(key, |(_, name)| name);
        let wants = |what: &str| format!("`{}` is {what}", crate::shown(name.as_bytes()));
        let text = |value: Value| match value {
            Value::Text(t) if t.len() <= TEXT_MAX => Ok(t),
            _ => Err(wants("a \"text\" of at most 1024 bytes")),
        };
        // `256M` is a text, a number of bytes or CPUs is not.
        let either = |value: Value| match value {
            Value::Text(t) | Value::Bare(t) => Ok(t),
            Value::List(_) => Err(wants("one value")),
        };
        let long = |value: Value| {
            tree::time(&either(value)?)
                .ok()
                .filter(|&ns| ns > 0)
                .ok_or_else(|| wants("a time above 0, such as \"90s\" or \"24h\""))
        };
        match key {
            "rhizo-cell" if value == Value::Bare("1".into()) => {}
            "rhizo-cell" => return Err("this `rhizo` reads sheets of version 1".into()),
            "name" => self.name = text(value)?,
            "purpose" => self.purpose = text(value)?,
            "image" | "image-digest" => {
                let value = text(value)?;
                let image = self.image.get_or_insert_default();
                match key {
                    "image" => image.name = value,
                    _ => image.pinned = Some(value),
                }
            }
            "program" => self.program = text(value)?,
            "args" => match value {
                Value::List(l) if l.len() <= ARGS_MAX && l.iter().all(|a| a.len() <= TEXT_MAX) => {
                    self.args = l;
                }
                _ => return Err(wants("a list of at most 64 texts")),
            },
            "memory" => {
                self.memory = tree::size(&either(value)?)
                    .ok()
                    .filter(|&m| m > 0 && m != u64::MAX)
                    .ok_or_else(|| wants("a size such as \"256M\""))?;
            }
            "cpus" => {
                self.cpus = tree::cpu_max(&either(value)?)
                    .map_err(|_| wants("a number of CPUs, such as 1.5"))?;
            }
            "cpu-time" => self.cpu_ns = long(value)?,
            "ends" => self.ends = long(value)?,
            "unused" if value == Value::Text("never".into()) => self.unused = 0,
            "unused" => self.unused = long(value)?,
            // The host cannot give a cell the right to make others yet.
            "children" if value == Value::Bare("0".into()) => {}
            "children" => return Err("a cell made from a sheet cannot have children yet".into()),
            "sockets" => {
                self.sockets = (either(value)?.parse().ok())
                    .filter(|&n| n != u32::MAX)
                    .ok_or_else(|| wants("a number"))?;
            }
            "network" => {
                self.network = match text(value)?.as_str() {
                    "none" => Egress::None,
                    "full" => Egress::Full,
                    rules => Egress::Rules(
                        (rules.split(',').map(tree::parse_rule)).collect::<Result<_, _>>()?,
                    ),
                }
            }
            "file.from" | "file.at" | "file.sha256" => {
                let value = text(value)?;
                let file = self.files.last_mut().expect("in a file");
                match name {
                    "from" => file.from = value,
                    "at" => file.at = value,
                    _ => file.pinned = Some(value),
                }
            }
            "model.name" | "model.server" => {
                let value = text(value)?;
                let model = self.model.as_mut().expect("in a model");
                match name {
                    "name" => model.name = value,
                    _ => model.server = value,
                }
            }
            "skill.name" | "skill.from" | "skill.sha256" => {
                let value = text(value)?;
                let skill = self.skills.last_mut().expect("in a skill");
                match name {
                    "name" => skill.name = value,
                    "from" => skill.from = Some(value),
                    _ => skill.pinned = Some(value),
                }
            }
            _ => return Err(format!("`{}` is not known", crate::shown(name.as_bytes()))),
        }
        Ok(())
    }

    /// What no single line shows.
    fn check(&self) -> Result<(), String> {
        match &self.image {
            None if !is_label(&self.program) => {
                return Err("`program` names one, such as \"python\", or `image` an image".into());
            }
            Some(_) if !self.program.is_empty() => {
                return Err("`program` or `image`, not both".into());
            }
            Some(image) if image.name.is_empty() => {
                return Err("`image` is a file, or the name it was pulled by".into());
            }
            _ => {}
        }
        if let Some(model) = &self.model {
            if self.program != AGENT || self.image.is_some() || !self.args.is_empty() {
                return Err(
                    "a cell with a model is an agent to talk to: leave out `program`, \
                            `image` and `args`"
                        .into(),
                );
            }
            if self.network != Egress::None || !self.files.is_empty() {
                return Err(
                    "an agent has no tools yet, so network and files are of no use to it: \
                            leave them out"
                        .into(),
                );
            }
            if model.at().is_none() {
                return Err(
                    "`[model]` needs `name`, without spaces, and `server`, such as \
                            \"http://127.0.0.1:11434\""
                        .into(),
                );
            }
        }
        if !is_label(&self.name) {
            return Err("`name` is 1 to 64 letters, digits, `.`, `_` or `-`".into());
        }
        if self.args.iter().any(|a| a.contains('\0')) {
            return Err("`args` holds a zero byte".into());
        }
        if matches!(&self.network, Egress::Rules(r) if r.len() > 64) {
            return Err("`network` has at most 64 rules".into());
        }
        for (i, f) in self.files.iter().enumerate() {
            if f.from.is_empty() || !is_place(&f.at) {
                return Err(format!(
                    "file {}: it needs `from`, on this computer, and `at`, its whole path in the \
                     cell, outside /run/rhizo, /proc and /dev",
                    i + 1
                ));
            }
            if self.files[..i].iter().any(|other| other.at == f.at) {
                return Err(format!("two files at {}", crate::shown(f.at.as_bytes())));
            }
        }
        Ok(())
    }

    /// Reads its files, those of a relative path from `folder`.
    ///
    /// Images pulled are those of the state directory `dir`.
    pub fn resolve(mut self, folder: &Path, dir: &Dir) -> Result<Resolved, String> {
        if let Some(image) = &mut self.image {
            if folder.join(&image.name).is_file() {
                image.name = whole(folder, &image.name)?;
            }
            let digest = image::digest(dir, Path::new(&image.name))
                .map_err(|e| format!("the image {}: {e}", crate::shown(image.name.as_bytes())))?;
            if image.pinned.as_ref().is_some_and(|p| *p != digest) {
                return Err(format!(
                    "the image {}: it is not the one the sheet says",
                    crate::shown(image.name.as_bytes())
                ));
            }
            image.pinned = Some(digest);
        }
        let mut contents = Vec::new();
        let mut left = CONTENTS_MAX;
        for f in &mut self.files {
            let path = std::path::absolute(folder.join(&f.from))
                .map_err(|e| format!("{}: {e}", crate::shown(f.from.as_bytes())))?;
            let at = |why: &str| {
                format!(
                    "{}: {why}",
                    crate::shown(path.as_os_str().as_encoded_bytes())
                )
            };
            // Asked first, as opening a pipe would wait for its other end.
            if !std::fs::metadata(&path)
                .map_err(|e| at(&e.to_string()))?
                .is_file()
            {
                return Err(at("not a file"));
            }
            let mut held = Vec::new();
            (std::fs::File::open(&path))
                .and_then(|file| file.take(left as u64 + 1).read_to_end(&mut held))
                .map_err(|e| at(&e.to_string()))?;
            left = (left.checked_sub(held.len()))
                .ok_or_else(|| at("the files of a sheet hold at most 960 KiB together"))?;
            let hash = module::sha256(&held);
            if f.pinned.as_ref().is_some_and(|p| *p != hash) {
                return Err(at("it is not what the sheet says it holds"));
            }
            f.from = whole(folder, &f.from)?;
            f.ours = write::is_kept(dir, &f.from, &hash);
            f.pinned = Some(hash);
            contents.push(held);
        }
        let mut skills: Vec<Skill> = Vec::new();
        for asked in &self.skills {
            let skill = asked.read(folder)?;
            let at = |why: &str| format!("the skill `{}`: {why}", skill.name);
            if skills.iter().any(|s| s.name == skill.name) {
                return Err(at("it is there twice"));
            }
            for (name, held) in &skill.files {
                let place = skill.place(name);
                if self.files.iter().any(|f| f.at == place) {
                    return Err(at("a file of the sheet is in its place"));
                }
                left = (left.checked_sub(held.len()))
                    .ok_or_else(|| at("skills and files hold at most 960 KiB together"))?;
            }
            skill.fits(&self)?;
            skills.push(skill);
        }
        for (asked, skill) in self.skills.iter_mut().zip(&skills) {
            asked.name.clone_from(&skill.name);
            asked.pinned = Some(skill.digest());
            if let Some(from) = &mut asked.from {
                *from = whole(folder, from)?;
            }
        }
        Ok(Resolved {
            sheet: self,
            contents,
            skills,
        })
    }
}

impl Asked {
    fn read(&self, folder: &Path) -> Result<Skill, String> {
        let named = || crate::shown(self.from.as_ref().unwrap_or(&self.name).as_bytes());
        let skill = match &self.from {
            None => Skill::ours(&self.name)?,
            Some(from) => Skill::read(&folder.join(from))
                .map_err(|e| format!("the skill {}: {e}", named()))?,
        };
        if !self.name.is_empty() && self.name != skill.name {
            return Err(format!("the skill {} is named `{}`", named(), skill.name));
        }
        if self.pinned.as_ref().is_some_and(|p| *p != skill.digest()) {
            return Err(format!(
                "the skill {}: it is not what the sheet says",
                named()
            ));
        }
        Ok(skill)
    }
}

impl Resolved {
    /// The fixed form: every line there is, in one order, written one way.
    pub fn text(&self) -> String {
        let s = &self.sheet;
        let ms = |ns: u64| format!("\"{}ms\"", ns / 1_000_000);
        let args: Vec<_> = s.args.iter().map(|a| quoted(a)).collect();
        let of = match &s.image {
            None => format!("program = {}\n", quoted(&s.program)),
            Some(image) => format!(
                "image = {}\nimage-digest = {}\n",
                quoted(&image.name),
                quoted(image.pinned.as_deref().unwrap_or_default())
            ),
        };
        let mut out = format!(
            "rhizo-cell = 1\nname = {}\npurpose = {}\n{of}args = [{}]\nmemory = {}\n\
             cpus = {}.{:03}\ncpu-time = {}\nsockets = {}\nnetwork = {}\nends = {}\n\
             unused = {}\n",
            quoted(&s.name),
            quoted(&s.purpose),
            args.join(", "),
            s.memory,
            s.cpus / 1000,
            s.cpus % 1000,
            ms(s.cpu_ns),
            s.sockets,
            quoted(&tree::show_egress(&s.network)),
            ms(s.ends),
            match s.unused {
                0 => "\"never\"".into(),
                ns => ms(ns),
            },
        );
        if let Some(model) = &s.model {
            let (name, server) = (quoted(&model.name), quoted(&model.server));
            out += &format!("\n[model]\nname = {name}\nserver = {server}\n");
        }
        for f in &s.files {
            out += &format!(
                "\n[[file]]\nfrom = {}\nat = {}\nsha256 = {}\n",
                quoted(&f.from),
                quoted(&f.at),
                quoted(f.pinned.as_deref().unwrap_or_default()),
            );
        }
        for s in &s.skills {
            out += &format!("\n[[skill]]\nname = {}\n", quoted(&s.name));
            if let Some(from) = &s.from {
                out += &format!("from = {}\n", quoted(from));
            }
            out += &format!(
                "sha256 = {}\n",
                quoted(s.pinned.as_deref().unwrap_or_default())
            );
        }
        out
    }

    /// Its skills, each as `NAME@DIGEST`.
    pub fn skill_names(&self) -> Vec<String> {
        (self.skills.iter())
            .map(|s| format!("{}@{}", s.name, s.digest()))
            .collect()
    }

    /// What an approval names: half of the digest of [`text`](Self::text).
    pub fn code(&self) -> String {
        module::sha256(self.text().as_bytes())[..32].into()
    }

    /// For people, a line to each thing the cell gets. Never the writer's
    /// words in the place of a figure.
    pub fn card(&self) -> String {
        let rows = self.rows().into_iter();
        let rows = rows.map(|(name, text)| match name {
            // Its characters are known, and it is copied whole.
            "  digest" => row(name, &text),
            _ => row(name, &wrapped(&text)),
        });
        format!("cell {}\n{}", self.sheet.name, rows.collect::<String>())
    }

    /// The card's rows, each a name and lines safe to show.
    pub fn rows(&self) -> Vec<(&'static str, String)> {
        let s = &self.sheet;
        let mut rows = vec![("code", self.code())];
        let mut field = |name, text: String| rows.push((name, text));
        if let Some(model) = &s.model {
            field("model", seen(model.name.as_bytes()));
            let at = match model.is_here() {
                true => "on this computer",
                false => "on ANOTHER: what is said to it leaves this computer",
            };
            field("  its server", format!("{}\n{at}", model.server));
        }
        match &s.image {
            None if s.model.is_some() => field("program", "an agent to talk to".into()),
            None => field("program", s.program.clone()),
            Some(image) => {
                field("image", seen(image.name.as_bytes()));
                field("  digest", image.pinned.clone().unwrap_or_default());
            }
        }
        for (i, a) in s.args.iter().enumerate() {
            let name = if i == 0 { "arguments" } else { "" };
            field(name, seen(a.as_bytes()));
        }
        field("memory", bytes(s.memory));
        field("CPUs", format!("{}", f64::from(s.cpus) / 1000.0));
        field("CPU time", time(s.cpu_ns));
        field("sockets", count(s.sockets));
        let network = match &s.model {
            Some(_) => "its model, and nothing else".into(),
            None => tree::show_egress(&s.network).replace(',', "\n"),
        };
        field("network", network);
        field("ends after", time(s.ends));
        field(
            "suspended",
            match s.unused {
                0 => "never".into(),
                ns => format!("after {} without work", time(ns)),
            },
        );
        if s.files.iter().all(|f| f.ours) {
            field("files", "none of yours".into());
        }
        for (f, held) in s.files.iter().zip(&self.contents) {
            field("file", seen(f.at.as_bytes()));
            match f.ours {
                true => field("  it is", "written by agents, and its checks passed".into()),
                false => field("  a copy of", seen(f.from.as_bytes())),
            }
            field("  size", format!("{} bytes", held.len()));
        }
        for (asked, skill) in s.skills.iter().zip(&self.skills) {
            field("skill", skill.name.clone());
            let from = asked.from.as_deref().unwrap_or("rhizo");
            field("  from", seen(from.as_bytes()));
            field("  asks for", skill.asks());
            field("  it says", seen(skill.description.as_bytes()));
        }
        if s.network != Egress::None && s.files.iter().any(|f| !f.ours) {
            let why = "it has files of yours and network: they can leave this computer";
            field("CAREFUL", why.into());
        }
        if !s.purpose.is_empty() {
            field("it says", seen(s.purpose.as_bytes()));
        }
        rows
    }

    /// The `run` that makes the cell, of what was read.
    pub fn run(self) -> Run {
        let s = self.sheet;
        let (full, rules) = match s.network {
            Egress::None => (false, Vec::new()),
            Egress::Full => (true, Vec::new()),
            Egress::Rules(rules) => (false, rules),
        };
        let files = s.files.into_iter().map(|f| f.at).zip(self.contents);
        let skills = self.skills.into_iter().flat_map(|s| {
            let at: Vec<_> = s.files.iter().map(|(name, _)| s.place(name)).collect();
            at.into_iter()
                .zip(s.files.into_iter().map(|(_, held)| held))
        });
        Run {
            template: s.program,
            // Who approves the sheet approves its image, by the digest.
            image: s.image.map(|image| image::run::Image {
                file: image.name.into(),
                digest: image.pinned,
                yes: true,
                ..image::run::Image::default()
            }),
            args: s.args,
            files: (files.chain(skills))
                .map(|(at, held)| (at, FileValue::Read(held)))
                .collect(),
            detach: true,
            input: s.model.is_some(),
            // Its model is behind the gate.
            llm: s.model.as_ref().map(|_| "gate".into()),
            place: tree::Place {
                label: Some(s.name),
                egress: Some(tree::EgressArg {
                    full,
                    model: s.model.is_some(),
                    rules,
                }),
                memory: Some(s.memory),
                cpu_ns: Some(s.cpu_ns),
                cpu_max: Some(s.cpus),
                sockets: Some(s.sockets),
                cells: Some(0),
                deadline: Some(Some(s.ends)),
                on_deadline: Some(OnDeadline::Kill),
                ..tree::Place::default()
            },
            ..Run::default()
        }
    }
}

/// A sheet somebody proposes, and what its group does not allow of it.
pub struct Proposal {
    pub sheet: Resolved,
    pub group: Option<(group::Rules, u32)>,
    /// Of a sheet for a group, what is asked: none, and it is made at once.
    pub outside: Vec<group::Outside>,
}

impl Proposal {
    /// Reads `source`, whose files are named from `folder`, for the group.
    pub fn read(
        dir: &Dir,
        source: &str,
        folder: &Path,
        group: Option<&str>,
    ) -> Result<Self, String> {
        let sheet = Sheet::parse(source)?.resolve(folder, dir)?;
        let group = group.map(|name| group::running(dir, name)).transpose()?;
        let outside = (group.as_ref()).map_or(Vec::new(), |(rules, _)| rules.outside(&sheet));
        Ok(Self {
            sheet,
            group,
            outside,
        })
    }

    /// Whether the owner is asked.
    pub fn is_asked(&self) -> bool {
        self.group.is_none() || !self.outside.is_empty()
    }

    /// Its cell, approved: that is in the audit log first.
    pub fn approve(self, dir: &Dir) -> Result<Approved, String> {
        let by = match self.is_asked() {
            true => "the owner",
            false => "the group's rules",
        };
        let sheet = self.sheet;
        let mut record = json!({
            "kind": "sheet-approved", "code": sheet.code(), "by": by, "sheet": sheet.text(),
        });
        let of = Duration::from_nanos;
        let times = unused::Times {
            unused: Some(sheet.sheet.unused).filter(|&ns| ns > 0).map(of),
            ends: of(sheet.sheet.ends),
        };
        let model = sheet.sheet.model.clone();
        let mut run = sheet.run();
        if let Some((rules, cell)) = self.group {
            record["group"] = json!(rules.name);
            run.place.parent = Some(cell);
        }
        audit::append_host(&audit::dir(&dir.0), &record)?;
        Ok(Approved { run, times, model })
    }
}

/// A cell that may be made.
#[derive(Debug)]
pub struct Approved {
    run: Run,
    times: unused::Times,
    model: Option<Model>,
}

impl Approved {
    /// Whether it is an agent to talk to.
    pub fn talks(&self) -> bool {
        self.model.is_some()
    }

    /// Makes it, once: its number, and an agent's path at the model gate with
    /// the name of its model.
    pub fn make(&self, dir: &Dir) -> Result<(u32, Option<(String, String)>), String> {
        let mut run = self.run.clone();
        let mut way = None;
        if let Some(model) = &self.model {
            let client = Client::connect(dir)?;
            let gate = gate::open(&client, &model.server, &model.name)?;
            run.args = vec![gate.url, model.name.clone(), "no-tools".into()];
            way = Some((gate.path, model.name.clone()));
        }
        let cell = crate::cmd_run(dir, &run)?;
        unused::note(dir, cell, self.times)?;
        Ok((cell, way))
    }
}

/// The text of `file`, or enough of it to see that it is too long.
fn source(file: &Path) -> Result<String, String> {
    let mut source = String::new();
    (std::fs::File::open(file))
        .and_then(|f| f.take(SHEET_MAX as u64 + 1).read_to_string(&mut source))
        .map_err(|e| format!("{}: {e}", file.display()))?;
    Ok(source)
}

/// `rhizo create FILE [CODE]`: its cell, once the owner has seen
/// the sheet and said yes, or given the code of what they saw; `None` with
/// `check`, which only shows it. Of a sheet for a `group`, only what is
/// outside its rules is asked.
pub fn approved(
    dir: &Dir,
    file: &Path,
    group: Option<&str>,
    given: Option<&str>,
    check: bool,
) -> Result<Option<Approved>, String> {
    let at = |e: String| format!("{}: {e}", file.display());
    let source = source(file)?;
    let folder = file.parent().unwrap_or(Path::new(""));
    let it = Proposal::read(dir, &source, folder, group).map_err(at)?;
    let outside = group::said(&it.outside);
    if check {
        print!("{}{outside}", it.sheet.card());
        return Ok(None);
    }
    if it.is_asked() {
        let code = it.sheet.code();
        let (card, command) = match &it.group {
            None => (it.sheet.card(), "create".into()),
            Some((rules, _)) => {
                let code = row("code", &code);
                let card = format!("cell {}\n{code}{outside}", it.sheet.sheet.name);
                (card, format!("create --group {}", rules.name))
            }
        };
        decide(&card, "Make it?", (given, &code), &command).map_err(at)?;
    }
    it.approve(dir).map(Some)
}

/// The owner's yes to `card`: the `code` it shows, `given` with the command,
/// or an answer at the terminal.
fn decide(
    card: &str,
    question: &str,
    (given, code): (Option<&str>, &str),
    command: &str,
) -> Result<(), String> {
    match given {
        Some(given) if given == code => Ok(()),
        Some(_) => Err(format!(
            "that is not the code of what it says now: `rhizo {command} FILE --check` shows it"
        )),
        None if std::io::stdin().is_terminal() && std::io::stdout().is_terminal() => {
            print!("{card}{question} [y/N] ");
            let _ = std::io::stdout().flush();
            let mut line = String::new();
            (std::io::stdin().read_line(&mut line)).map_err(|e| format!("cannot read: {e}"))?;
            match line.trim() {
                "y" | "Y" | "yes" => Ok(()),
                _ => Err("not approved: nothing was made".into()),
            }
        }
        None => Err(format!(
            "it needs the code that `rhizo {command} FILE --check` prints with what it gets: \
             `rhizo {command} FILE CODE`"
        )),
    }
}

#[cfg(test)]
mod tests;
