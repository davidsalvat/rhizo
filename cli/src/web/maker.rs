//! Cells made on the page (design D7 of `add-cell-creator`): the form is a
//! sheet, written here and read as any other, and its card is of what was
//! read. The page sends the card's code back with the sheet, so what is made
//! is what its owner saw.

use super::{Work, tasks};
use crate::client::Client;
use crate::sheet::{Proposal, group, quoted, skill::Skill};
use crate::state::Dir;
use crate::{image, shown_lines};
use rhizo_control::{Error, Request, Run};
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
pub fn there(dir: &Dir, python: bool) -> String {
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
    /// A task for what `text` says: its agent asks and proposes, and makes
    /// nothing.
    pub(super) fn design(self: &Arc<Self>, text: &str) -> Result<Value, String> {
        self.has_model()?;
        let id = self.board.with(|t| t.design(text, Instant::now()))?;
        self.start(id);
        Ok(json!({ "task": id }))
    }

    /// Looks at what the agent of task `id` proposed, if it did, and tells it.
    pub(super) fn look(&self, id: u32) {
        let Some((cell, written)) = self.board.with(|t| t.proposed(id)) else {
            return;
        };
        let told = match &written[..] {
            "" => Some(tasks::NO_MORE.to_string()),
            written => {
                let python = self.python.get().copied().unwrap_or_default();
                let (sheet, why) = proposal(&self.dir, python, written);
                (self.board).with(|t| t.looked_at(id, &sheet, why, Instant::now()))
            }
        };
        if let Some(told) = told {
            let data = format!("{told}\n").into_bytes();
            // A cell that ended meanwhile needs no answer.
            let _ =
                Client::connect(&self.dir).and_then(|mut c| c.call(&Request::Input { cell, data }));
        }
    }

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
