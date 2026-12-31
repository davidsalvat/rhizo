//! Skills (design D6 of `add-cell-creator`): a folder in the Agent Skills
//! format, `SKILL.md` with a name, a description and instructions for the
//! model, and one file of ours, `rhizo.toml`, which says what the skill needs.
//! It asks and gives nothing: a sheet that lacks what one of its skills needs
//! is refused, naming both. The digest of all its files is its version.

use super::{Sheet, Value, is_label, value};
use crate::{module, tree};
use rhizo_control::Egress;
use std::path::Path;

/// Most skills of a cell, and most bytes of a skill's parts.
pub const MAX: usize = 4;
const DESCRIPTION_MAX: usize = 200;
const INSTRUCTIONS_MAX: usize = 4 << 10;
const WHOLE_MAX: usize = 256 << 10;
const FILES_MAX: usize = 32;

/// A skill, read whole.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Skill {
    pub name: String,
    pub description: String,
    /// By name, as they are in its folder.
    pub files: Vec<(String, Vec<u8>)>,
    needs: Needs,
}

/// What `rhizo.toml` asks for.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Needs {
    program: Option<String>,
    memory: Option<u64>,
    cpus: Option<u32>,
    network: Option<Egress>,
}

macro_rules! ours {
    ($($name:literal),*) => {
        &[$(($name, &[
            ("SKILL.md", include_str!(concat!("../../skills/", $name, "/SKILL.md"))),
            ("rhizo.toml", include_str!(concat!("../../skills/", $name, "/rhizo.toml"))),
        ])),*]
    };
}

/// Those `rhizo` brings: name, and files.
const OURS: &[(&str, &[(&str, &str)])] = ours!("csv", "json", "report", "text");

impl Skill {
    /// One that `rhizo` brings.
    pub fn ours(name: &str) -> Result<Self, String> {
        let (_, files) = OURS.iter().find(|(n, _)| *n == name).ok_or_else(|| {
            let names: Vec<_> = OURS.iter().map(|(n, _)| *n).collect();
            format!(
                "no skill `{}`: there are {}, and `from` takes a folder of yours",
                crate::shown(name.as_bytes()),
                names.join(", ")
            )
        })?;
        Self::new(
            files
                .iter()
                .map(|(n, t)| (n.to_string(), t.as_bytes().to_vec()))
                .collect(),
        )
    }

    /// One in a folder: regular files, at most in one folder more.
    pub fn read(folder: &Path) -> Result<Self, String> {
        let mut files = Vec::new();
        let mut left = WHOLE_MAX;
        take(folder, "", &mut files, &mut left)?;
        Self::new(files)
    }

    fn new(mut files: Vec<(String, Vec<u8>)>) -> Result<Self, String> {
        files.sort();
        let text = |name: &str| {
            let found = files.iter().find(|(n, _)| n == name);
            let (_, held) = found.ok_or_else(|| format!("it has no {name}"))?;
            std::str::from_utf8(held).map_err(|_| format!("{name} is not text"))
        };
        let (name, description) = about(text("SKILL.md")?)?;
        let needs = Needs::parse(text("rhizo.toml")?).map_err(|e| format!("rhizo.toml: {e}"))?;
        Ok(Self {
            name,
            description,
            files,
            needs,
        })
    }

    /// Where the file `name` of it goes in a cell.
    pub fn place(&self, name: &str) -> String {
        format!("/skills/{}/{name}", self.name)
    }

    /// The digest of the names and contents of all its files.
    pub fn digest(&self) -> String {
        let mut all = Vec::new();
        for (name, held) in &self.files {
            for part in [name.as_bytes(), held] {
                all.extend_from_slice(&(part.len() as u64).to_le_bytes());
                all.extend_from_slice(part);
            }
        }
        module::sha256(&all)
    }

    /// What it needs, for people.
    pub fn asks(&self) -> String {
        let n = &self.needs;
        let mut out = Vec::new();
        out.extend(n.program.as_ref().map(|p| format!("program {p}")));
        out.extend(
            n.memory
                .map(|m| format!("memory {}", crate::approvals::bytes(m))),
        );
        out.extend(n.cpus.map(|c| format!("{} CPUs", f64::from(c) / 1000.0)));
        out.extend(
            n.network
                .as_ref()
                .map(|e| format!("network {}", tree::show_egress(e))),
        );
        match out.is_empty() {
            true => "nothing".into(),
            false => out.join(", "),
        }
    }

    /// Refuses a sheet that does not give what it needs.
    pub fn fits(&self, sheet: &Sheet) -> Result<(), String> {
        let n = &self.needs;
        let network = n
            .network
            .as_ref()
            .is_none_or(|asked| match (asked, &sheet.network) {
                (Egress::None, _) | (_, Egress::Full) => true,
                (Egress::Rules(asked), Egress::Rules(given)) => {
                    asked.iter().all(|r| given.contains(r))
                }
                _ => false,
            });
        let lacks = [
            (
                n.program.as_ref().is_none_or(|p| *p == sheet.program),
                "program",
            ),
            (n.memory.is_none_or(|m| m <= sheet.memory), "memory"),
            (n.cpus.is_none_or(|c| c <= sheet.cpus), "cpus"),
            (network, "network"),
        ];
        match lacks.iter().find(|(given, _)| !given) {
            None => Ok(()),
            Some((_, what)) => Err(format!(
                "the skill `{}` asks for {}, and the sheet's `{what}` does not give it",
                self.name,
                self.asks()
            )),
        }
    }
}

/// Takes the files of `folder`, named from `under`.
fn take(
    folder: &Path,
    under: &str,
    files: &mut Vec<(String, Vec<u8>)>,
    left: &mut usize,
) -> Result<(), String> {
    use std::io::Read;
    let at = |e: std::io::Error| {
        format!(
            "{}: {e}",
            crate::shown(folder.as_os_str().as_encoded_bytes())
        )
    };
    for entry in std::fs::read_dir(folder).map_err(at)? {
        let entry = entry.map_err(at)?;
        let name = entry.file_name();
        let name = (name.to_str())
            .filter(|n| is_label(n) && !n.starts_with('.'))
            .ok_or("its files are named with letters, digits, `.`, `_` and `-`")?;
        // As it is there: what a link leads to is not in the folder.
        let kind = entry.file_type().map_err(at)?;
        if kind.is_dir() && under.is_empty() {
            take(&entry.path(), &format!("{name}/"), files, left)?;
        } else if kind.is_file() {
            if files.len() == FILES_MAX {
                return Err(format!("more than {FILES_MAX} files"));
            }
            let mut held = Vec::new();
            (std::fs::File::open(entry.path()))
                .and_then(|f| f.take(*left as u64 + 1).read_to_end(&mut held))
                .map_err(at)?;
            *left = left.checked_sub(held.len()).ok_or("more than 256 KiB")?;
            files.push((format!("{under}{name}"), held));
        } else {
            return Err(format!("{under}{name}: only files, and folders one deep"));
        }
    }
    Ok(())
}

/// The name and description at the front of `SKILL.md`, whose rest is the
/// instructions.
fn about(source: &str) -> Result<(String, String), String> {
    let front = "SKILL.md begins with `---`, `name:`, `description:` and `---`";
    let (head, rest) = (source.strip_prefix("---\n"))
        .and_then(|s| s.split_once("\n---\n"))
        .ok_or(front)?;
    let field = |key: &str| {
        let line = head
            .lines()
            .find_map(|l| l.strip_prefix(key)?.strip_prefix(':'));
        line.map(|l| l.trim().trim_matches('"').to_string())
            .ok_or(front)
    };
    let (name, description) = (field("name")?, field("description")?);
    if !is_label(&name) {
        return Err("a skill's name is 1 to 64 letters, digits, `.`, `_` or `-`".into());
    }
    if description.is_empty() || description.len() > DESCRIPTION_MAX {
        return Err("a skill's description has 1 to 200 bytes".into());
    }
    if rest.len() > INSTRUCTIONS_MAX {
        return Err("a skill's instructions have at most 4 KiB".into());
    }
    Ok((name, description))
}

impl Needs {
    fn parse(source: &str) -> Result<Self, String> {
        let mut needs = Self::default();
        // Read as a sheet's lines are, by the sheet itself.
        let mut sheet = Sheet::closed();
        for (n, line) in source.lines().enumerate() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let at = |why: String| format!("line {}: {why}", n + 1);
            let bad = || at(format!("`{}` is not known", crate::shown(line.as_bytes())));
            let (key, rest) = line.split_once('=').ok_or_else(bad)?;
            let (key, value) = (key.trim(), value(rest).ok_or_else(bad)?);
            if key == "skill" && value == Value::Bare("1".into()) {
                continue;
            }
            if !["program", "memory", "cpus", "network"].contains(&key) {
                return Err(bad());
            }
            sheet.set(key, value).map_err(at)?;
            match key {
                "program" => needs.program = Some(sheet.program.clone()),
                "memory" => needs.memory = Some(sheet.memory),
                "cpus" => needs.cpus = Some(sheet.cpus),
                _ => needs.network = Some(sheet.network.clone()),
            }
        }
        Ok(needs)
    }
}

#[cfg(test)]
mod tests;
