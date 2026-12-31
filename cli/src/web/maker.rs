//! Cells made on the page (design D7 of `add-cell-creator`): the form is a
//! sheet, written here and read as any other, and its card is of what was
//! read. The page sends the card's code back with the sheet, so what is made
//! is what its owner saw.

use super::Work;
use crate::sheet::{Proposal, group, quoted, skill::Skill};
use crate::state::Dir;
use crate::{image, shown_lines};
use rhizo_control::Request;
use serde_json::{Value, json};
use std::path::Path;
use std::sync::Arc;
use std::time::Instant;

/// The keys of a sheet that the form has, each with one text.
const FIELDS: &[&str] = &[
    "name", "purpose", "program", "image", "memory", "cpus", "cpu-time", "network", "ends",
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
    for file in list(&fields["files"]) {
        let (from, at) = (quoted(&text(&file["from"])), quoted(&text(&file["at"])));
        out += &format!("[[file]]\nfrom = {from}\nat = {at}\n");
    }
    for name in list(&fields["skills"]) {
        out += &format!("[[skill]]\nname = {}\n", quoted(&text(&name)));
    }
    out
}

/// The proposal in `asked`. What is wrong is said without the line of a sheet
/// that nobody sees.
fn read(dir: &Dir, asked: &Value) -> Result<Proposal, String> {
    let group = asked["group"].as_str().filter(|g| !g.is_empty());
    let read = Proposal::read(dir, &written(&asked["sheet"]), Path::new("/"), group);
    read.map_err(|why| match why.split_once(": ") {
        Some((line, why)) if line.starts_with("line ") => why.into(),
        _ => why,
    })
}

/// What the form offers.
pub fn choices(dir: &Dir) -> Value {
    let skills = Skill::all()
        .map(|s| json!({ "name": s.name, "description": s.description, "asks": s.asks() }));
    json!({
        "images": image::pulled(dir),
        "skills": skills.collect::<Vec<_>>(),
        "groups": group::names(dir),
    })
}

/// The card of the sheet in `asked`: nothing is made.
pub fn card(dir: &Dir, asked: &Value) -> Result<Value, String> {
    let it = read(dir, asked)?;
    let seen = |text: &str| shown_lines(text.as_bytes());
    let outside = it
        .outside
        .iter()
        .map(|o| json!({ "what": o.what, "asks": seen(&o.asks), "allowed": seen(&o.allowed) }));
    Ok(json!({
        "name": it.sheet.sheet.name,
        "code": it.sheet.code(),
        "rows": it.sheet.rows(),
        "outside": outside.collect::<Vec<_>>(),
        "asked": it.is_asked(),
    }))
}

impl Work {
    /// Makes the cell of the sheet in `asked`, if it still has the code that
    /// its owner saw: a task of its own shows what it prints.
    pub(super) fn make(self: &Arc<Self>, asked: &Value) -> Result<Value, String> {
        let it = read(&self.dir, asked)?;
        if asked["code"].as_str() != Some(&it.sheet.code()) {
            return Err("something in it changed since this card: look at it again".into());
        }
        let name = it.sheet.sheet.name.clone();
        let run = it.approve(&self.dir)?;
        let id = self.board.with(|t| t.make(&name, Instant::now()))?;
        self.listen(id, move |work, client| {
            let cell = crate::cmd_run(&work.dir, &run)?;
            match (work.board).with(|t| t.is_made(id, cell, Instant::now())) {
                true => client.send(&Request::Output(cell)).map(drop),
                // Its task was deleted meanwhile.
                false => client.call(&Request::Kill(cell)).map(drop),
            }
        });
        Ok(json!({ "task": id }))
    }
}

#[cfg(test)]
#[path = "maker_tests.rs"]
mod tests;
