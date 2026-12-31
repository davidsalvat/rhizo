//! Groups (designs D4 and D5 of `add-cell-creator`): a cell of the kernel's
//! that does nothing holds the totals, every cell of the group is a child of
//! it, and a sheet within the group's rules is made without asking. The rules
//! only say what is not asked; the totals hold whatever is checked here.

use super::{
    Model, Resolved, SHEET_MAX, Sheet, Skill, Value, decide, is_label, quoted, reaches, value,
};
use crate::approvals::{bytes, count, foreign, row, time};
use crate::args::Run;
use crate::client::Client;
use crate::state::Dir;
use crate::{audit, gate, image, module, private, tree};
use rhizo_control::{Body, Egress, Request, State};
use serde_json::json;
use std::io::Read;
use std::path::{Path, PathBuf};

/// Most cells of a group, and names in a list of its rules.
const CELLS_MAX: u32 = 64;
const LIST_MAX: usize = 64;
/// What the cell that holds the totals needs for itself, on top of them:
/// memory and CPU time.
const OWN: (u64, u64) = (1 << 20, 1_000_000_000);

/// What a group's cells may have, together and each.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rules {
    pub name: String,
    pub cells: u32,
    /// The totals and what each may have, of a sheet's lines those of limits.
    all: Sheet,
    each: Sheet,
    programs: Vec<String>,
    /// Each a digest and, for people, the name it was found by.
    images: Vec<String>,
    /// `NAME@DIGEST`, as [`Resolved::skill_names`] gives them.
    skills: Vec<String>,
    /// Each a name and its server, as [`Model::listed`] gives them.
    models: Vec<String>,
}

/// What a sheet asks for that its group's rules do not give.
#[derive(Debug, PartialEq, Eq)]
pub struct Outside {
    pub what: &'static str,
    pub asks: String,
    /// What the rules allow, or why it is always asked.
    pub allowed: String,
}

impl Rules {
    pub fn parse(source: &str) -> Result<Self, String> {
        let (mut all, each) = (Sheet::closed(), Sheet::closed());
        (all.memory, all.sockets) = (512 << 20, 64);
        all.cpu_ns = 24 * 3_600_000_000_000;
        let mut rules = Self {
            name: String::new(),
            cells: 4,
            all,
            each,
            programs: Vec::new(),
            images: Vec::new(),
            skills: Vec::new(),
            models: Vec::new(),
        };
        let mut seen: Vec<&str> = Vec::new();
        for (n, line) in source.lines().enumerate() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let at = |why: String| format!("line {}: {why}", n + 1);
            let bad = || at(format!("`{}` is not known", crate::shown(line.as_bytes())));
            let (key, rest) = line.split_once('=').ok_or_else(bad)?;
            let (key, value) = (key.trim(), value(rest).ok_or_else(bad)?);
            if seen.contains(&key) {
                return Err(at(format!("`{key}` twice")));
            }
            seen.push(key);
            match (key, value) {
                ("rhizo-rules", Value::Bare(v)) if v == "1" => {}
                ("name", Value::Text(name)) if is_label(&name) => rules.name = name,
                ("cells", Value::Bare(n) | Value::Text(n)) => {
                    rules.cells = (n.parse().ok())
                        .filter(|n| (1..=CELLS_MAX).contains(n))
                        .ok_or_else(|| at(format!("`cells` is 1 to {CELLS_MAX}")))?;
                }
                ("programs", Value::List(of)) if of.len() <= LIST_MAX => rules.programs = of,
                ("images", Value::List(of)) if of.len() <= LIST_MAX => rules.images = of,
                ("skills", Value::List(of)) if of.len() <= LIST_MAX => rules.skills = of,
                ("models", Value::List(of)) if of.len() <= LIST_MAX => {
                    if of.iter().any(|m| Model::of(m).is_none()) {
                        return Err(at("each of `models` is a name and its server, such as \
                                       \"qwen2.5:7b http://127.0.0.1:11434\""
                            .into()));
                    }
                    rules.models = of;
                }
                ("memory" | "cpus" | "cpu-time" | "sockets" | "network", value) => {
                    rules.all.set(key, value).map_err(at)?;
                }
                (
                    "each-memory" | "each-cpus" | "each-cpu-time" | "each-sockets" | "each-ends",
                    value,
                ) => {
                    let of = &key["each-".len()..];
                    rules.each.set(of, value).map_err(at)?;
                }
                _ => return Err(bad()),
            }
        }
        if !seen.contains(&"rhizo-rules") {
            return Err("`rhizo-rules = 1` is missing: are they rules?".into());
        }
        if rules.name.is_empty() {
            return Err("`name` is missing: the group's".into());
        }
        Ok(rules)
    }

    /// Puts digests where the owner wrote names: what the rules allow is what
    /// was there when they were approved. Images are those of `dir`.
    pub fn resolve(mut self, dir: &Dir) -> Result<Self, String> {
        for skill in self.skills.iter_mut().filter(|s| !s.contains('@')) {
            *skill = format!("{skill}@{}", Skill::ours(skill)?.digest());
        }
        for name in (self.images.iter_mut()).filter(|i| !i.starts_with("sha256:")) {
            let digest = image::digest(dir, Path::new(&*name))
                .map_err(|e| format!("the image {}: {e}", crate::shown(name.as_bytes())))?;
            *name = format!("{digest} {name}");
        }
        Ok(self)
    }

    /// The fixed form, as a sheet's: every line, in one order.
    fn text(&self) -> String {
        let list = |of: &[String]| of.iter().map(|s| quoted(s)).collect::<Vec<_>>().join(", ");
        let limits = |of: &Sheet, each: &str| {
            format!(
                "{each}memory = {}\n{each}cpus = {}.{:03}\n{each}cpu-time = \"{}ms\"\n\
                 {each}sockets = {}\n",
                of.memory,
                of.cpus / 1000,
                of.cpus % 1000,
                of.cpu_ns / 1_000_000,
                of.sockets,
            )
        };
        format!(
            "rhizo-rules = 1\nname = {}\ncells = {}\nnetwork = {}\n{}{}each-ends = \"{}ms\"\n\
             programs = [{}]\nimages = [{}]\nskills = [{}]\nmodels = [{}]\n",
            quoted(&self.name),
            self.cells,
            quoted(&tree::show_egress(&self.all.network)),
            limits(&self.all, ""),
            limits(&self.each, "each-"),
            self.each.ends / 1_000_000,
            list(&self.programs),
            list(&self.images),
            list(&self.skills),
            list(&self.models),
        )
    }

    pub fn code(&self) -> String {
        module::sha256(self.text().as_bytes())[..32].into()
    }

    fn card(&self) -> String {
        let mut out = format!("group {}\n", self.name);
        for (name, text) in self.rows() {
            out += &row(name, &text);
        }
        out += "cells within this are made without asking; your files are always asked\n";
        out
    }

    /// The lines of its card: a name, and what the rules have.
    pub fn rows(&self) -> Vec<(&'static str, String)> {
        let mut rows = Vec::new();
        let mut field = |name, text: &str| rows.push((name, text.to_string()));
        let or_none = |of: &[String]| match of.is_empty() {
            true => "none".into(),
            false => foreign(of.join("\n").as_bytes()),
        };
        field("code", &self.code());
        for (whose, of) in [("all", &self.all), ("each", &self.each)] {
            let cpus = f64::from(of.cpus) / 1000.0;
            field(
                whose,
                &format!(
                    "{}, {cpus} CPUs, {} of CPU, {} sockets",
                    bytes(of.memory),
                    time(of.cpu_ns),
                    count(of.sockets)
                ),
            );
        }
        field("cells", &format!("{} at once", self.cells));
        field("each ends", &format!("after {}", time(self.each.ends)));
        field("network", &tree::show_egress(&self.all.network));
        field("programs", &or_none(&self.programs));
        field("images", &or_none(&self.images));
        field("skills", &or_none(&self.skills));
        field("models", &or_none(&self.models));
        rows
    }

    /// Each line of `of` that these rules do not allow: none, and it is made
    /// without asking.
    pub fn outside(&self, of: &Resolved) -> Vec<Outside> {
        let (s, each) = (&of.sheet, &self.each);
        let cpus = |c: u32| (f64::from(c) / 1000.0).to_string();
        let listed = |of: &[String]| match of.is_empty() {
            true => "none".into(),
            false => of.join(", "),
        };
        let mut out = Vec::new();
        let mut add = |within: bool, what, asks: String, allowed: String| {
            if !within {
                out.push(Outside {
                    what,
                    asks,
                    allowed,
                });
            }
        };
        let limit = each.memory.min(self.all.memory);
        add(s.memory <= limit, "memory", bytes(s.memory), bytes(limit));
        let limit = each.cpus.min(self.all.cpus);
        add(s.cpus <= limit, "CPUs", cpus(s.cpus), cpus(limit));
        let limit = each.cpu_ns.min(self.all.cpu_ns);
        add(s.cpu_ns <= limit, "CPU time", time(s.cpu_ns), time(limit));
        let limit = each.sockets.min(self.all.sockets);
        add(
            s.sockets <= limit,
            "sockets",
            count(s.sockets),
            count(limit),
        );
        add(
            s.ends <= each.ends,
            "ends after",
            time(s.ends),
            time(each.ends),
        );
        let network = &self.all.network;
        add(
            reaches(network, &s.network),
            "network",
            tree::show_egress(&s.network),
            tree::show_egress(network),
        );
        if let Some(model) = &s.model {
            let asks = model.listed();
            match model.is_here() {
                true => {
                    let within = self.models.contains(&asks);
                    add(within, "model", asks, listed(&self.models));
                }
                false => {
                    let why = "always asked: what is said to it leaves this computer";
                    add(false, "model", asks, why.into());
                }
            }
        }
        match &s.image {
            None if s.model.is_some() => {}
            None => add(
                self.programs.contains(&s.program),
                "program",
                s.program.clone(),
                listed(&self.programs),
            ),
            Some(image) => {
                let digest = image.pinned.as_deref().unwrap_or_default();
                add(
                    (self.images.iter()).any(|i| i.split(' ').next() == Some(digest)),
                    "image",
                    format!("{} {digest}", image.name),
                    listed(&self.images),
                );
            }
        }
        for skill in of.skill_names() {
            let within = self.skills.contains(&skill);
            add(within, "skill", skill, listed(&self.skills));
        }
        for file in s.files.iter().filter(|f| !f.ours) {
            let asks = format!("a copy of {}", file.from);
            let why = match s.network {
                Egress::None => "always asked: it is yours",
                _ => "always asked: with network, it can leave this computer",
            };
            add(false, "file", asks, why.into());
        }
        out
    }

    /// These rules with what `of` asks for, which is outside them, allowed to
    /// every cell of the group from now on.
    pub fn widened(&self, of: &Resolved) -> Result<Self, String> {
        let (mut to, s) = (self.clone(), &of.sheet);
        to.each.memory = to.each.memory.max(s.memory);
        to.each.cpus = to.each.cpus.max(s.cpus);
        to.each.cpu_ns = to.each.cpu_ns.max(s.cpu_ns);
        to.each.sockets = to.each.sockets.max(s.sockets);
        to.each.ends = to.each.ends.max(s.ends);
        let add = |list: &mut Vec<String>, one: String| match list.len() {
            LIST_MAX => Err(format!("a rule has at most {LIST_MAX} names")),
            _ if list.contains(&one) => Ok(()),
            _ => {
                list.push(one);
                Ok(())
            }
        };
        match &s.image {
            // With none at first, the group's cell does not reach the gate.
            None if s.model.is_some() => {
                let model = s
                    .model
                    .iter()
                    .filter(|m| m.is_here() && !self.models.is_empty());
                for model in model {
                    add(&mut to.models, model.listed())?;
                }
            }
            None => add(&mut to.programs, s.program.clone())?,
            Some(image) => {
                let digest = image.pinned.as_deref().unwrap_or_default();
                if self.outside(of).iter().any(|o| o.what == "image") {
                    add(&mut to.images, format!("{digest} {}", image.name))?;
                }
            }
        }
        for skill in of.skill_names() {
            add(&mut to.skills, skill)?;
        }
        match to.outside(of).first() {
            None => Ok(to),
            Some(o) if o.allowed.starts_with("always asked") => {
                Err(format!("{}: {}", o.what, o.allowed))
            }
            Some(o) => Err(format!(
                "{}: that is a total of the group, which it has from its start: stop it, and \
                 start one with more",
                o.what
            )),
        }
    }

    /// The `run` of the cell that holds the totals.
    fn run(&self) -> Run {
        let mut all = self.all.clone();
        all.name = self.name.clone();
        all.program = "idle".into();
        all.memory = all.memory.saturating_add(OWN.0);
        all.cpu_ns = all.cpu_ns.saturating_add(OWN.1);
        let of_limits = Resolved {
            sheet: all,
            contents: Vec::new(),
            skills: Vec::new(),
        };
        let mut run = of_limits.run();
        if !self.models.is_empty()
            && let Some(egress) = &mut run.place.egress
        {
            // What its cells may reach, it has to.
            egress.model = true;
            run.llm = Some("gate".into());
        }
        run.place.cells = Some(self.cells);
        // It ends when it is stopped; each of its cells has its own end.
        run.place.deadline = None;
        run.place.on_deadline = None;
        run
    }
}

/// The lines of `outside`, for people.
pub(super) fn said(outside: &[Outside]) -> String {
    if outside.is_empty() {
        return String::new();
    }
    let mut out = String::from("outside the group's rules\n");
    for o in outside {
        out += &row(o.what, &foreign(o.asks.as_bytes()));
        out += &row("  allowed", &foreign(o.allowed.as_bytes()));
    }
    out
}

/// The files of group `name`: its rules, and its cell in the VM that runs.
fn files(dir: &Dir, name: &str) -> Result<(PathBuf, PathBuf), String> {
    if !is_label(name) || name.starts_with('.') {
        return Err("a group's name is 1 to 64 letters, digits, `.`, `_` or `-`".into());
    }
    let groups = dir.0.join("groups");
    Ok((
        groups.join(format!("{name}.toml")),
        groups.join(format!("{name}.cell")),
    ))
}

/// Which VM the cells of `client` are of.
pub(super) fn vm(client: &Client) -> String {
    format!("{} {}", client.info.vmm_pid, client.info.boot_ms)
}

/// The rules kept of group `name`.
pub fn kept(dir: &Dir, name: &str) -> Result<Rules, String> {
    let (rules, _) = files(dir, name)?;
    let source = std::fs::read_to_string(&rules)
        .map_err(|_| format!("no group `{name}`: `rhizo group start RULES` makes one"))?;
    Rules::parse(&source).map_err(|e| format!("{}: {e}", rules.display()))
}

/// The rules of group `name`, and its cell if it runs in this VM.
pub(super) fn read(client: &mut Client, name: &str) -> Result<(Rules, Option<u32>), String> {
    let rules = self::kept(&client.dir, name)?;
    let (_, cell) = files(&client.dir, name)?;
    let kept = std::fs::read_to_string(&cell).unwrap_or_default();
    let cell = (kept.strip_prefix(&vm(client))).and_then(|c| c.trim().parse().ok());
    let Some(cell) = cell else {
        return Ok((rules, None));
    };
    let Body::List(there) = client.call(&Request::List)?.body else {
        return Err("unexpected reply to `list`".into());
    };
    let runs = |c: &rhizo_control::CellInfo| {
        c.id == cell && matches!(c.state, State::Running | State::Suspended { .. })
    };
    Ok((rules, there.iter().any(runs).then_some(cell)))
}

/// `rhizo group start FILE [CODE | --check]`.
pub fn start(dir: &Dir, file: &Path, code: Option<&str>, check: bool) -> Result<(), String> {
    let at = |e: String| format!("{}: {e}", file.display());
    let mut source = String::new();
    (std::fs::File::open(file))
        .and_then(|f| f.take(SHEET_MAX as u64 + 1).read_to_string(&mut source))
        .map_err(|e| at(e.to_string()))?;
    if source.len() > SHEET_MAX {
        return Err(at("rules have at most 16 KiB".into()));
    }
    let rules = Rules::parse(&source).and_then(|r| r.resolve(dir));
    let rules = rules.map_err(at)?;
    files(dir, &rules.name)?;
    if check {
        print!("{}", rules.card());
        return Ok(());
    }
    let mut client = Client::connect(dir)?;
    stands(&mut client, &rules)?;
    let given = (code, &*rules.code());
    decide(&rules.card(), "Start it?", given, "group start").map_err(at)?;
    begin(&mut client, &rules)
}

/// Refuses the start of a group that runs.
fn stands(client: &mut Client, rules: &Rules) -> Result<(), String> {
    match read(client, &rules.name) {
        Ok((_, Some(cell))) => Err(format!(
            "the group {} runs already, as cell {cell}: `rhizo group stop {}` ends it and all \
             its cells",
            rules.name, rules.name
        )),
        _ => Ok(()),
    }
}

/// Starts the group of `rules`, which its owner approved.
pub fn begin(client: &mut Client, rules: &Rules) -> Result<(), String> {
    stands(client, rules)?;
    // The gate has its port once somebody asked it for a model.
    if let Some(model) = rules.models.first().and_then(|m| Model::of(m)) {
        gate::open(client, &model.server, &model.name)?;
    }
    let dir = &client.dir;
    let (to, cell) = files(dir, &rules.name)?;
    audit::append_host(
        &audit::dir(&dir.0),
        &json!({ "kind": "group-started", "code": rules.code(), "rules": rules.text() }),
    )?;
    Dir(dir.0.join("groups")).create()?;
    private::write(&to, rules.text().as_bytes())?;
    let id = crate::cmd_run(dir, &rules.run())?;
    private::write(&cell, format!("{} {id}\n", vm(client)).as_bytes())
}

/// Puts `rules` in the place of those of their group, which goes on: they
/// have its totals. The owner approved them.
pub fn change(dir: &Dir, rules: &Rules) -> Result<(), String> {
    let (to, _) = files(dir, &rules.name)?;
    audit::append_host(
        &audit::dir(&dir.0),
        &json!({ "kind": "group-changed", "code": rules.code(), "rules": rules.text() }),
    )?;
    private::write(&to, rules.text().as_bytes())
}

/// `rhizo group stop NAME`: its cell ends, and with it all of the group.
pub fn stop(dir: &Dir, name: &str) -> Result<(), String> {
    end(&mut Client::connect(dir)?, name)?;
    println!("the group {name} ended, and all its cells");
    Ok(())
}

/// Ends the cell of group `name`, and with it all of the group.
pub fn end(client: &mut Client, name: &str) -> Result<(), String> {
    let (_, Some(cell)) = read(client, name)? else {
        return Err(format!("the group {name} does not run"));
    };
    client.call(&Request::KillTree(cell)).map(drop)
}

/// The groups whose rules are kept, and the cells of each that runs.
pub fn all(client: &mut Client) -> Result<Vec<(Rules, Option<usize>)>, String> {
    let names = names(&client.dir);
    let mut groups = Vec::with_capacity(names.len());
    for name in names {
        // One whose rules a hand broke says so where it is used.
        let Ok((rules, cell)) = read(client, &name) else {
            continue;
        };
        let cells = match cell {
            None => None,
            Some(cell) => {
                let Body::List(there) = client.call(&Request::List)?.body else {
                    return Err("unexpected reply to `list`".into());
                };
                let of = |t: &rhizo_control::TreeInfo| t.root == cell && t.parent != 0;
                let there = there.iter().filter_map(|c| c.tree.as_ref());
                Some(there.filter(|t| of(t)).count())
            }
        };
        groups.push((rules, cells));
    }
    Ok(groups)
}

/// The names of the groups whose rules are kept.
pub fn names(dir: &Dir) -> Vec<String> {
    let kept = std::fs::read_dir(dir.0.join("groups"));
    let files = kept.into_iter().flatten().flatten();
    let names = files.filter_map(|f| Some(f.file_name().to_str()?.strip_suffix(".toml")?.into()));
    let mut names: Vec<_> = names.collect();
    names.sort_unstable();
    names
}

/// The group `name` and its cell, for a sheet to be made in.
pub fn running(dir: &Dir, name: &str) -> Result<(Rules, u32), String> {
    let mut client = Client::connect(dir)?;
    match read(&mut client, name)? {
        (rules, Some(cell)) => Ok((rules, cell)),
        (_, None) => Err(format!(
            "the group {name} does not run: `rhizo group start {}` starts it",
            files(dir, name)?.0.display()
        )),
    }
}

#[cfg(test)]
#[path = "group_tests.rs"]
mod tests;
