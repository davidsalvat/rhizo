//! Cells that work, kept to be made again (design D11 of `add-cell-creator`):
//! what the form had, and the programs that agents wrote for them. Never what
//! a cell did, was told or holds, nor what is in its owner's files.

use super::maker;
use crate::sheet::write;
use crate::state::Dir;
use serde_json::{Value, json};
use std::fs;
use std::io::Write;
use std::path::PathBuf;

/// Most cells kept: the form lists them all.
const MOST: usize = 64;

fn file(dir: &Dir, name: &str) -> PathBuf {
    dir.kept().join(format!("{name}.json"))
}

/// Keeps the sheet in `asked`, which its owner saw with its code.
pub fn keep(dir: &Dir, asked: &Value) -> Result<Value, String> {
    let it = maker::seen(dir, asked)?;
    let sheet = &it.sheet.sheet;
    let (name, all) = (&sheet.name, names(dir));
    if all.len() >= MOST {
        return Err(format!("{MOST} cells are kept: forget one first"));
    }
    if all.contains(name) {
        return Err(format!(
            "there is one kept as {name}: give this another name, or forget that one"
        ));
    }
    let mut form = maker::form(&asked["sheet"]);
    form["name"] = json!(name);
    for (i, f) in sheet.files.iter().enumerate().filter(|(_, f)| f.ours) {
        let program = &it.sheet.contents[i];
        let from = write::keep_in(&dir.kept_programs(), program)?;
        form["files"][i] = json!({ "from": from, "at": f.at });
    }
    let wrong = |e: std::io::Error| format!("{name} is not kept: {e}");
    fs::create_dir_all(dir.kept()).map_err(wrong)?;
    // Whole, or not there.
    let new = dir.kept().join("new");
    let mut to = fs::File::create(&new).map_err(wrong)?;
    to.write_all(form.to_string().as_bytes()).map_err(wrong)?;
    to.sync_all().map_err(wrong)?;
    fs::rename(&new, file(dir, name)).map_err(wrong)?;
    Ok(json!({}))
}

/// Forgets the one that `asked` names, and the programs that no other has.
pub fn forget(dir: &Dir, asked: &Value) -> Result<Value, String> {
    let name = asked["name"].as_str().unwrap_or_default();
    // Its name is one of those there, so it leads nowhere else.
    if !names(dir).iter().any(|n| n == name) {
        return Err("it is not kept any more".into());
    }
    fs::remove_file(file(dir, name)).map_err(|e| format!("{name} is still kept: {e}"))?;
    let left = Value::from(all(dir)).to_string();
    for program in fs::read_dir(dir.kept_programs()).into_iter().flatten() {
        let Ok(program) = program else { continue };
        if !left.contains(&*program.file_name().to_string_lossy()) {
            let _ = fs::remove_file(program.path());
        }
    }
    Ok(json!({}))
}

fn names(dir: &Dir) -> Vec<String> {
    let files = fs::read_dir(dir.kept()).into_iter().flatten().flatten();
    let names = files.filter_map(|f| Some(f.file_name().to_str()?.strip_suffix(".json")?.into()));
    let mut names: Vec<_> = names.collect();
    names.sort_unstable();
    names
}

/// What the form had of each.
pub fn all(dir: &Dir) -> Vec<Value> {
    let read = |name: &String| {
        let text = fs::read_to_string(file(dir, name)).ok()?;
        Some(maker::form(&serde_json::from_str(&text).ok()?))
    };
    names(dir).iter().filter_map(read).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Spec `cell-creator`, "Keeping a cell that works".
    #[test]
    fn what_is_kept_has_the_sheet_and_no_data() {
        let dir = Dir(std::env::temp_dir().join(format!("rhizo-kept-{}", std::process::id())));
        let _ = fs::remove_dir_all(&dir.0);
        let program = write::keep_ours(&dir, "print(1)\n").unwrap();
        let data = dir.0.join("data.csv");
        fs::write(&data, "a secret word").unwrap();
        let asked = |name: &str| {
            let sheet = json!({
                "name": name, "program": "python", "args": ["/main.py"], "memory": "64M",
                "files": [{"from": program, "at": "/main.py"}, {"from": data, "at": "/data.csv"}],
                "skills": [], "said": "another secret word",
            });
            let mut asked = json!({ "sheet": sheet });
            asked["code"] = maker::card(&dir, &asked).unwrap()["code"].clone();
            asked
        };
        // Only what its owner saw.
        let mut other = asked("sums");
        other["code"] = json!("0");
        assert!(keep(&dir, &other).is_err() && all(&dir).is_empty());

        let (sums, more) = (asked("sums"), asked("more"));
        keep(&dir, &sums).unwrap();
        assert!(keep(&dir, &sums).unwrap_err().contains("another name"));
        keep(&dir, &more).unwrap();
        // It outlives the VM, and its program is still none of the owner's.
        dir.clean();
        let [_, kept] = &all(&dir)[..] else {
            panic!("{:?}", all(&dir));
        };
        assert_eq!(kept["name"], "sums");
        let card = maker::card(&dir, &json!({ "sheet": kept })).unwrap();
        let rows = card["rows"].to_string();
        assert!(rows.contains("written by agents") && rows.contains("data.csv"));

        // Neither what a file of the owner's holds nor what was said.
        let mut folders = vec![dir.kept()];
        let mut seen = 0;
        while let Some(folder) = folders.pop() {
            for entry in fs::read_dir(folder).unwrap().map(|e| e.unwrap().path()) {
                if entry.is_dir() {
                    folders.push(entry);
                } else {
                    let held = fs::read_to_string(&entry).unwrap();
                    assert!(!held.contains("secret"), "{}: {held}", entry.display());
                    seen += 1;
                }
            }
        }
        assert_eq!(seen, 3);

        // The program goes with the last that has it.
        let programs = || fs::read_dir(dir.kept_programs()).unwrap().count();
        forget(&dir, &json!({ "name": "more" })).unwrap();
        assert_eq!((all(&dir).len(), programs()), (1, 1));
        assert!(forget(&dir, &json!({ "name": "../kept/sums" })).is_err());
        forget(&dir, &json!({ "name": "sums" })).unwrap();
        assert_eq!((all(&dir).len(), programs()), (0, 0));
        fs::remove_dir_all(&dir.0).unwrap();
    }
}
