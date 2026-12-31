//! Cells made on the page (design D7 of `add-cell-creator`): the form is a
//! sheet, written here and read as any other, and its card is of what was
//! read. The page sends the card's code back with the sheet, so what is made
//! is what its owner saw.

use super::{Work, tasks};
use crate::client::Client;
use crate::sheet::{Proposal, group, group::Rules, quoted, skill::Skill, summary};
use crate::state::Dir;
use crate::{audit, image, shown_lines};
use rhizo_control::{Error, Request, Run};
use serde_json::{Value, json};
use std::path::Path;
use std::sync::Arc;
use std::time::Instant;

const CHANGED: &str = "something in it changed since this card: look at it again";

/// The keys of a sheet that the form has, each with one text.
const FIELDS: &[&str] = &[
    "name", "purpose", "program", "image", "memory", "cpus", "cpu-time", "network", "ends",
    "unused",
];

/// The sheet that the form's `fields` say, in the sheet's own form.
fn written(fields: &Value) -> String {
    let mut out = String::from("rhizo-cell = 1\n");
    let text = |v: &Value| v.as_str().unwrap_or_default().trim().to_string();
    let list = |v: &Value| v.as_array().cloned().unwrap_or_default();
    for key in FIELDS {
        let value = text(&fields[key]);
        if !value.is_empty() {
            out += &format!("{key} = {}\n", quoted(&value));
        }
    }
    // An argument may begin or end with a space.
    let args = list(&fields["args"]);
    let args: Vec<_> = (args.iter())
        .map(|a| quoted(a.as_str().unwrap_or_default()))
        .collect();
    out += &format!("args = [{}]\n", args.join(", "));
    if fields["model"].is_object() {
        let (name, server) = (
            text(&fields["model"]["name"]),
            text(&fields["model"]["server"]),
        );
        let (name, server) = (quoted(&name), quoted(&server));
        out += &format!("[model]\nname = {name}\nserver = {server}\n");
    }
    for file in list(&fields["files"]) {
        let (from, at) = (quoted(&text(&file["from"])), quoted(&text(&file["at"])));
        out += &format!("[[file]]\nfrom = {from}\nat = {at}\n");
    }
    for name in list(&fields["skills"]) {
        out += &format!("[[skill]]\nname = {}\n", quoted(&text(&name)));
    }
    out
}

/// The proposal in `asked`.
fn read(dir: &Dir, asked: &Value) -> Result<Proposal, String> {
    let group = asked["group"].as_str().filter(|g| !g.is_empty());
    let read = Proposal::read(dir, &written(&asked["sheet"]), Path::new("/"), group);
    read.map_err(unlined)
}

/// `why` without the line of a text that nobody sees.
fn unlined(why: String) -> String {
    match why.split_once(": ") {
        Some((line, why)) if line.starts_with("line ") => why.into(),
        _ => why,
    }
}

/// The keys of a group's rules that the form has: with one text, and with
/// several.
const RULES: &[&str] = &[
    "name",
    "memory",
    "cpus",
    "cpu-time",
    "cells",
    "network",
    "each-memory",
    "each-cpus",
];
const LISTS: &[&str] = &["programs", "images", "skills", "models"];

/// The rules in `asked`: those kept of a group it names, or those of the form.
fn rules(dir: &Dir, asked: &Value) -> Result<Rules, String> {
    if let Some(name) = asked["group"].as_str() {
        return group::kept(dir, name);
    }
    let fields = &asked["rules"];
    let mut out = String::from("rhizo-rules = 1\n");
    for key in RULES {
        let value = fields[key].as_str().unwrap_or_default().trim();
        if !value.is_empty() {
            out += &format!("{key} = {}\n", quoted(value));
        }
    }
    for key in LISTS {
        let list = fields[key].as_array().into_iter().flatten();
        let list = list.map(|v| v.as_str().unwrap_or_default().trim());
        let list: Vec<_> = list.filter(|v| !v.is_empty()).map(quoted).collect();
        out += &format!("{key} = [{}]\n", list.join(", "));
    }
    Rules::parse(&out)
        .and_then(|rules| rules.resolve(dir))
        .map_err(unlined)
}

/// The card of the rules in `asked`: nothing is started.
pub fn rules_card(dir: &Dir, asked: &Value) -> Result<Value, String> {
    let rules = rules(dir, asked)?;
    Ok(json!({ "name": rules.name, "code": rules.code(), "rows": rules.rows() }))
}

/// Starts the group of the rules in `asked`, if they still have the code that
/// their owner saw.
pub fn start_group(dir: &Dir, asked: &Value) -> Result<Value, String> {
    let rules = rules(dir, asked)?;
    if asked["code"].as_str() != Some(&rules.code()) {
        return Err(CHANGED.into());
    }
    group::begin(&mut Client::connect(dir)?, &rules)?;
    Ok(json!({}))
}

/// Every group, and the cells of each that runs.
pub fn groups(dir: &Dir) -> Result<Value, String> {
    let groups = group::all(&mut Client::connect(dir)?)?.into_iter();
    let groups = groups.map(|(rules, cells)| {
        json!({
            "name": rules.name, "code": rules.code(), "rows": rules.rows(),
            "cells": cells, "most": rules.cells,
        })
    });
    Ok(json!({ "groups": groups.collect::<Vec<_>>() }))
}

/// What the group that `asked` names did since it started.
pub fn summary(dir: &Dir, asked: &Value) -> Result<Value, String> {
    let name = asked["group"].as_str().unwrap_or_default();
    Ok(json!({ "rows": summary::rows(&mut Client::connect(dir)?, name)? }))
}

/// Ends the group that `asked` names, with all its cells.
pub fn stop_group(dir: &Dir, asked: &Value) -> Result<Value, String> {
    let name = asked["group"].as_str().unwrap_or_default();
    group::end(&mut Client::connect(dir)?, name)?;
    Ok(json!({}))
}

/// The programs a designer may propose. `hello` is no use, but every kernel
/// has it.
const PYTHON: &str = "python";
const HELLO: &str = "hello";

/// Whether the VM has Python: the kernel refuses a program it does not hold.
pub fn has_python(client: &mut Client) -> bool {
    let run = Request::Run(Run {
        image: b"cpython".to_vec(),
        files_from: b"cpython-files".to_vec(),
        argv: ["/usr/bin/python3", "--version"]
            .map(|a| a.as_bytes().to_vec())
            .into(),
        ..Run::default()
    });
    !client
        .call(&run)
        .is_err_and(|why| why.starts_with(Error::NoImage.as_str()))
}

/// What a designer is told that there is. No skills: they are for a cell with
/// a model, which a sheet cannot give yet.
pub fn there(dir: &Dir, python: bool, group: Option<&str>) -> String {
    let programs = if python { PYTHON } else { "none" };
    let images = image::pulled(dir);
    let mut told = format!("Programs: {programs}\nImages: ");
    told += &match &images[..] {
        [] => "none".into(),
        images => images.join(", "),
    };
    if !python && images.is_empty() {
        told += "\nSo nothing can be proposed yet. Say that the user first gets a program, for \
                 JavaScript with: rhizo image pull oven/bun:1.5.0-distroless";
    }
    let rules = group.and_then(|name| group::kept(dir, name).ok());
    if let Some(rules) = rules {
        told += "\nThe cell is for a group of the user's. One within these rules is made at once; \
                 for anything else the user is asked, so stay within them if you can:";
        for (name, text) in rules.rows() {
            if matches!(name, "each" | "network" | "programs" | "images") {
                told += &format!("\n{name}: {text}");
            }
        }
    }
    told
}

/// What the form has of the sheet that an agent wrote, and what of it is
/// wrong. Nothing on this computer is looked at by a name it gives: it could
/// ask so what there is.
pub fn proposal(dir: &Dir, python: bool, written: &str) -> (Value, Option<String>) {
    let asked: Value = serde_json::from_str(written).unwrap_or_default();
    let text = |v: &Value| match v {
        Value::String(text) => text.trim().to_string(),
        Value::Number(n) => n.to_string(),
        _ => String::new(),
    };
    let mut sheet: Value = (FIELDS.iter())
        .map(|&key| (key.to_string(), json!(text(&asked[key]))))
        .collect();
    sheet["args"] = match &asked["args"] {
        // An argument may begin or end with a space.
        Value::Array(args) => (args.iter())
            .map(|a| json!(a.as_str().map_or_else(|| text(a), String::from)))
            .collect(),
        _ => json!([]),
    };
    (sheet["files"], sheet["skills"]) = (json!([]), json!([]));
    let named = |key: &str| sheet[key].as_str().unwrap_or_default();
    let why = match (named("program"), named("image")) {
        (PYTHON, "") if !python => Some("this VM has no python".into()),
        ("", "") => Some("it needs a program or an image of the list".into()),
        (PYTHON | HELLO, "") => None,
        ("", image) if image::pulled(dir).iter().any(|i| i == image) => None,
        ("", image) => Some(format!("no image {image} was pulled")),
        (program, "") => Some(format!("there is no program {program}")),
        _ => Some("`program` or `image`, not both".into()),
    };
    let why = why.or_else(|| read(dir, &json!({ "sheet": sheet })).err());
    // It goes to the agent in one line.
    let why = why.map(|w| crate::shown(w.as_bytes()));
    (sheet, why)
}

/// What the form offers, `models` among it.
fn choices(dir: &Dir, models: &[Value]) -> Value {
    let skills = Skill::all()
        .map(|s| json!({ "name": s.name, "description": s.description, "asks": s.asks() }));
    json!({
        "images": image::pulled(dir),
        "skills": skills.collect::<Vec<_>>(),
        "groups": group::names(dir),
        "models": models,
    })
}

/// What of `it` its group does not allow, for the page.
fn outside(it: &Proposal) -> Value {
    let seen = |text: &str| shown_lines(text.as_bytes());
    (it.outside.iter())
        .map(|o| json!({ "what": o.what, "asks": seen(&o.asks), "allowed": seen(&o.allowed) }))
        .collect()
}

/// The rules of the group of `card`, and what they would be if its sheet were
/// always allowed.
fn widened(dir: &Dir, card: &tasks::Card) -> Result<(Rules, Rules), String> {
    let it = read(dir, &json!({ "sheet": card.sheet, "group": card.group }))?;
    let (rules, _) = it.group.as_ref().ok_or("it is for no group")?;
    let to = rules.widened(&it.sheet)?;
    Ok((rules.clone(), to))
}

/// The card of the sheet in `asked`: nothing is made.
pub fn card(dir: &Dir, asked: &Value) -> Result<Value, String> {
    let it = read(dir, asked)?;
    Ok(json!({
        "name": it.sheet.sheet.name,
        "code": it.sheet.code(),
        "rows": it.sheet.rows(),
        "outside": outside(&it),
        "asked": it.is_asked(),
    }))
}

impl Work {
    pub(super) fn choices(&self) -> Value {
        let agent = self.agent.as_ref();
        // A sheet has no way to say a path of its server's.
        let agent = agent.filter(|(models, _)| models.server.path("").is_empty());
        let models = agent.map(|(models, _)| {
            // One way to write a server, which rules compare.
            let server = format!("http://{}", models.server.address());
            let one = |name| json!({ "name": name, "server": server });
            models.names().into_iter().map(one).collect::<Vec<_>>()
        });
        choices(&self.dir, &models.unwrap_or_default())
    }

    /// A task for what `text` says: its agent asks and proposes, and makes
    /// nothing.
    pub(super) fn design(self: &Arc<Self>, asked: &Value) -> Result<Value, String> {
        self.has_model()?;
        let text = asked["text"].as_str().unwrap_or_default();
        let group = asked["group"].as_str().filter(|g| !g.is_empty());
        if let Some(group) = group {
            group::running(&self.dir, group)?;
        }
        let id = (self.board).with(|t| t.design(text, group, Instant::now()))?;
        self.start(id);
        Ok(json!({ "task": id }))
    }

    /// Looks at what the agent of task `id` proposed, if it did, and tells it.
    pub(super) fn look(self: &Arc<Self>, id: u32) {
        let Some((cell, written)) = self.board.with(|t| t.proposed(id)) else {
            return;
        };
        let told = match &written[..] {
            "" => Some(tasks::NO_MORE.to_string()),
            written => {
                let python = self.python.get().copied().unwrap_or_default();
                self.place(id, proposal(&self.dir, python, written))
            }
        };
        if let Some(told) = told {
            let data = format!("{told}\n").into_bytes();
            // A cell that ended meanwhile needs no answer.
            let _ =
                Client::connect(&self.dir).and_then(|mut c| c.call(&Request::Input { cell, data }));
        }
    }

    /// What becomes of a sheet that the agent of task `id` proposed, and of
    /// which `why` is wrong: what the agent is told. One for a group is made
    /// at once if it is within its rules.
    fn place(self: &Arc<Self>, id: u32, (sheet, why): (Value, Option<String>)) -> Option<String> {
        let now = Instant::now();
        let group = self.board.with(|t| t.group(id));
        let (Some(group), None) = (group, &why) else {
            return self.board.with(|t| t.looked_at(id, &sheet, why, now));
        };
        let wrong = |why: String| {
            let why = Some(crate::shown(why.as_bytes()));
            self.board.with(|t| t.looked_at(id, &sheet, why, now))
        };
        let it = match read(&self.dir, &json!({ "sheet": sheet, "group": group })) {
            Ok(it) => it,
            Err(why) => return wrong(why),
        };
        if it.is_asked() {
            let asks = (it.sheet.code(), outside(&it));
            return self.board.with(|t| t.ask(id, sheet, asks, now));
        }
        match self.made(it) {
            Ok(made) => self.board.with(|t| t.made(id, &sheet, made, now)),
            Err(why) => wrong(why),
        }
    }

    /// The owner's answer to the card in line `asked["n"]` of task `id`. With
    /// "always" and no code, what would change of the rules.
    pub(super) fn answer_card(self: &Arc<Self>, id: u32, asked: &Value) -> Result<Value, String> {
        let n = asked["n"].as_u64().unwrap_or_default();
        let card = self.board.with(|t| t.take_card(id, n));
        let card = card.ok_or("it does not wait for an answer any more")?;
        let done = match asked["answer"].as_str() {
            Some("no") => Ok(Some(tasks::Said::No)),
            Some(yes @ ("once" | "always")) => self.yes(&card, yes, asked["code"].as_str()),
            _ => Err("not an answer".into()),
        };
        match done {
            Ok(Some(said)) => {
                let record = json!({
                    "kind": "card-answered", "group": card.group, "code": card.code,
                    "answer": asked["answer"],
                });
                let _ = audit::append_host(&audit::dir(&self.dir.0), &record);
                (self.board).with(|t| t.answered(&card, said, Instant::now()));
                Ok(match said {
                    tasks::Said::Yes(task) => json!({ "task": task }),
                    tasks::Said::No => json!({}),
                })
            }
            Ok(None) => {
                let changes = widened(&self.dir, &card).map(|(from, to)| {
                    let rows = from.rows().into_iter().zip(to.rows());
                    let rows = rows.filter(|((name, a), (_, b))| *name != "code" && a != b);
                    let rows = rows.map(|((name, a), (_, b))| json!([name, a, b]));
                    json!({ "code": to.code(), "rows": rows.collect::<Vec<_>>() })
                });
                self.board.with(|t| t.give_back(card));
                changes
            }
            Err(why) => {
                self.board.with(|t| t.give_back(card));
                Err(why)
            }
        }
    }

    /// Makes the cell of `card`, once its rule is changed if "always"; `None`
    /// if who asks has not seen that change yet.
    fn yes(
        self: &Arc<Self>,
        card: &tasks::Card,
        yes: &str,
        code: Option<&str>,
    ) -> Result<Option<tasks::Said>, String> {
        if yes == "always" {
            let Some(code) = code else {
                return Ok(None);
            };
            let (_, to) = widened(&self.dir, card)?;
            if code != to.code() {
                return Err(CHANGED.into());
            }
            group::change(&self.dir, &to)?;
        }
        let it = read(
            &self.dir,
            &json!({ "sheet": card.sheet, "group": card.group }),
        )?;
        if it.sheet.code() != card.code {
            return Err(CHANGED.into());
        }
        Ok(Some(tasks::Said::Yes(self.made(it)?)))
    }

    /// Makes the cell of the sheet in `asked`, if it still has the code that
    /// its owner saw: a task of its own shows what it prints.
    pub(super) fn make(self: &Arc<Self>, asked: &Value) -> Result<Value, String> {
        let it = read(&self.dir, asked)?;
        if asked["code"].as_str() != Some(&it.sheet.code()) {
            return Err(CHANGED.into());
        }
        Ok(json!({ "task": self.made(it)? }))
    }

    /// Makes the cell of `it`, which was approved: its task.
    fn made(self: &Arc<Self>, it: Proposal) -> Result<u32, String> {
        let name = it.sheet.sheet.name.clone();
        let approved = it.approve(&self.dir)?;
        let id = self
            .board
            .with(|t| t.make(&name, approved.talks(), Instant::now()))?;
        self.listen(id, move |work, client| {
            let (cell, way) = approved.make(&work.dir)?;
            let there = (work.board).with(|t| match way {
                Some((path, model)) => {
                    t.model(id, &model, Instant::now());
                    t.started(id, cell, &path, true, Instant::now())
                }
                None => t.is_made(id, cell, Instant::now()),
            });
            match there {
                true => client.send(&Request::Output(cell)).map(drop),
                // Its task was deleted meanwhile.
                false => client.call(&Request::Kill(cell)).map(drop),
            }
        });
        Ok(id)
    }
}

#[cfg(test)]
#[path = "maker_tests.rs"]
mod tests;
