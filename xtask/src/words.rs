//! The instructions the chat agent takes from OpenCode (design D1 and D2 of
//! `guide-chat-agents`): `cells/chat/words/opencode` holds its files as they
//! are, and `SOURCE` says of which commit. `cargo xtask opencode` brings the
//! newest, and makes of them what the agent gives its model.

use crate::{Result, report, workspace_root};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

const PROMPTS: &str = "packages/core/src/plugin/system-prompt";
const BASE: &str = "packages/core/src/session/runner/prompt/system.txt";
/// Which model gets which of them.
const CHOICE: &str = "packages/core/src/plugin/optimize.ts";

/// What we hold, each under its own name.
fn held() -> [String; 3] {
    ["LICENSE".into(), format!("{PROMPTS}/gpt.txt"), BASE.into()]
}

/// How one text is made: of the file `from`, whose first line is changed, the
/// single `lines` and the whole `sections` named.
struct Made {
    name: &'static str,
    from: &'static str,
    lines: &'static [&'static str],
    sections: &'static [&'static str],
}

const MARKDOWN: &str = "- Responses are rendered as GitHub-flavored Markdown.";
const MADE: [Made; 2] = [
    Made {
        name: "gpt.txt",
        from: "opencode/gpt.txt",
        lines: &[MARKDOWN],
        sections: &["# Communication", "## Final Answer", "# Autonomy"],
    },
    Made {
        name: "base.txt",
        from: "opencode/system.txt",
        lines: &[MARKDOWN],
        sections: &["# Communication"],
    },
];
const THEIRS: &str = "running in OpenCode, a coding agent harness.";
const OURS: &str = "running inside an isolated Rhizo cell, a small closed computer.";

/// `SOURCE`: the git, its commit, and the object of each file we look at.
#[derive(Debug, PartialEq, Eq)]
struct Source {
    git: String,
    commit: String,
    files: BTreeMap<String, String>,
}

impl Source {
    fn parse(text: &str) -> Result<Self> {
        let mut lines = text.lines();
        let mut head = |name: &str| {
            let line = lines.next().and_then(|l| l.strip_prefix(name));
            line.map(String::from)
                .ok_or(format!("SOURCE has no `{name}`"))
        };
        let (git, commit) = (head("git ")?, head("commit ")?);
        let file = |line: &str| {
            let (object, path) = line.split_once(' ').ok_or("a line of SOURCE")?;
            Ok((path.into(), object.into()))
        };
        let files = lines.map(file).collect::<Result<_>>()?;
        Ok(Self { git, commit, files })
    }

    fn text(&self) -> String {
        let files = self.files.iter().map(|(p, o)| format!("{o} {p}\n"));
        let files: String = files.collect();
        format!("git {}\ncommit {}\n{files}", self.git, self.commit)
    }
}

/// The newest commit of a git, of which only what is read is fetched.
struct Newest {
    at: PathBuf,
    source: Source,
}

impl Newest {
    fn of(git: &str, at: PathBuf) -> Result<Self> {
        let _ = fs::remove_dir_all(&at);
        let to = at.to_string_lossy();
        let words = ["clone", "--quiet", "--depth", "1", "--no-checkout"];
        run(
            Path::new("."),
            &[&words[..], &["--filter=blob:none", git, &to]].concat(),
        )?;
        let text = |words: &[&str]| run(&at, words).map(|o| String::from_utf8_lossy(&o).into());
        let commit: String = text(&["rev-parse", "HEAD"])?;
        let prompts = format!("{PROMPTS}/");
        let list: String = text(&["ls-tree", "HEAD", "LICENSE", BASE, CHOICE, &prompts])?;
        // MODE blob OBJECT<tab>PATH
        let files = list.lines().filter_map(|l| {
            let (about, path) = l.split_once('\t')?;
            Some((path.into(), about.split(' ').nth(2)?.into()))
        });
        let source = Source {
            git: git.into(),
            commit: commit.trim().into(),
            files: files.collect(),
        };
        Ok(Self { source, at })
    }

    fn file(&self, path: &str) -> Result<Vec<u8>> {
        run(&self.at, &["show", &format!("HEAD:{path}")])
    }
}

fn run(at: &Path, words: &[&str]) -> Result<Vec<u8>> {
    let out = Command::new("git").arg("-C").arg(at).args(words).output();
    let out = out.map_err(|e| format!("cannot run git: {e}"))?;
    match out.status.success() {
        true => Ok(out.stdout),
        false => Err(format!(
            "git {}: {}",
            words.join(" "),
            String::from_utf8_lossy(&out.stderr).trim()
        )),
    }
}

/// What differs between two of them, a line each.
fn differences(old: &Source, new: &Source) -> Vec<String> {
    let paths = old.files.keys().chain(new.files.keys());
    let mut said: Vec<String> = paths
        .filter_map(|path| match (old.files.get(path), new.files.get(path)) {
            (Some(a), Some(b)) if a == b => None,
            (Some(_), Some(_)) => Some(format!("changed {path}")),
            (None, _) => Some(format!("new     {path}")),
            (_, None) => Some(format!("gone    {path}")),
        })
        .collect();
    said.sort();
    said.dedup();
    said
}

/// Brings the newest into `words`, or with `check` only says what there is.
fn bring(words: &Path, at: PathBuf, check: bool) -> Result {
    let source = words.join("opencode/SOURCE");
    let old = Source::parse(&read(&source)?)?;
    let new = Newest::of(&old.git, at)?;
    let said = differences(&old, &new.source);
    for line in &said {
        report::text(line);
    }
    let (from, to) = (&old.commit, &new.source.commit);
    if check {
        return match said.is_empty() {
            true => Ok(()),
            false => Err(format!(
                "OpenCode changed what we look at, from {from} to {to}: `cargo xtask opencode` brings it"
            )),
        };
    }
    for path in held() {
        let name = path.rsplit('/').next().unwrap_or(&path);
        write(&words.join("opencode").join(name), &new.file(&path)?)?;
    }
    write(&source, new.source.text().as_bytes())?;
    for made in &MADE {
        write(&words.join(made.name), made.text(words)?.as_bytes())?;
    }
    report::text(&format!(
        "from {from} to {to}: read `git diff` before it goes in"
    ));
    Ok(())
}

fn read(path: &Path) -> Result<String> {
    fs::read_to_string(path).map_err(|e| format!("cannot read {}: {e}", path.display()))
}

fn write(path: &Path, bytes: &[u8]) -> Result {
    fs::write(path, bytes).map_err(|e| format!("cannot write {}: {e}", path.display()))
}

impl Made {
    /// The text, of what `words` holds.
    fn text(&self, words: &Path) -> Result<String> {
        let from = read(&words.join(self.from))?;
        let gone = |what: &str| format!("{} has no `{what}` any more", self.from);
        let first = from.lines().next().unwrap_or("");
        if !first.contains(THEIRS) {
            return Err(gone(THEIRS));
        }
        let mut out = first.replace(THEIRS, OURS) + "\n\n";
        for line in self.lines {
            let has = from.lines().any(|l| l == *line);
            out += has.then_some(*line).ok_or_else(|| gone(line))?;
            out += "\n";
        }
        for name in self.sections {
            let mut lines = from.lines().skip_while(|l| l != name);
            out += &format!("\n{}\n", lines.next().ok_or_else(|| gone(name))?);
            // Up to the next heading of any level.
            let body: Vec<_> = lines.take_while(|l| !l.starts_with('#')).collect();
            out += &format!("{}\n", body.join("\n").trim_end());
        }
        Ok(out)
    }
}

/// `cargo xtask opencode [--check]`.
pub(crate) fn cmd(args: &[String]) -> Result {
    let check = match args {
        [] => false,
        [one] if one == "--check" => true,
        _ => return Err("usage: cargo xtask opencode [--check]".into()),
    };
    let root = workspace_root();
    bring(
        &root.join("cells/chat/words"),
        root.join("target/opencode"),
        check,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words() -> PathBuf {
        workspace_root().join("cells/chat/words")
    }

    #[test]
    fn what_the_agent_holds_is_made_of_what_we_took() {
        for made in &MADE {
            let text = made.text(&words()).expect("made");
            assert_eq!(text, read(&words().join(made.name)).expect("held"));
            assert!(!text.contains("OpenCode"), "{text}");
        }
        let source = read(&words().join("opencode/SOURCE")).expect("SOURCE");
        let source = Source::parse(&source).expect("SOURCE");
        for path in held() {
            let name = path.rsplit('/').next().expect("a name");
            let file = words().join("opencode").join(name);
            let object = run(Path::new("."), &["hash-object", &file.to_string_lossy()]);
            let object = String::from_utf8(object.expect("hashed")).expect("text");
            assert_eq!(source.files[&path], object.trim(), "{name} was edited here");
        }
    }

    /// A git with what we look at, and our copy of it, in `dir`.
    fn a_git(dir: &Path) -> (PathBuf, PathBuf) {
        let (git, ours) = (dir.join("git"), dir.join("words"));
        let _ = fs::remove_dir_all(dir);
        fs::create_dir_all(ours.join("opencode")).expect("made");
        for (path, name) in held().iter().zip(["LICENSE", "gpt.txt", "system.txt"]) {
            let to = git.join(path);
            fs::create_dir_all(to.parent().expect("a parent")).expect("made");
            fs::copy(words().join("opencode").join(name), to).expect("copied");
        }
        fs::write(git.join(CHOICE), "which").expect("written");
        run(&git, &["init", "--quiet"]).expect("a git");
        commits(&git);
        let source = format!("git file://{}\ncommit none\n", git.display());
        fs::write(ours.join("opencode/SOURCE"), source).expect("written");
        (git, ours)
    }

    fn commits(git: &Path) {
        run(git, &["add", "--all"]).expect("added");
        let who = ["-c", "user.name=t", "-c", "user.email=t@t.invalid"];
        run(git, &[&who[..], &["commit", "--quiet", "-m", "x"]].concat()).expect("a commit");
    }

    #[test]
    fn what_changed_there_is_said_and_brought() {
        let dir = std::env::temp_dir().join(format!("rhizo-words-{}", std::process::id()));
        let (git, ours) = a_git(&dir);
        let bring = |check| bring(&ours, dir.join("newest"), check);
        assert!(bring(true).is_err(), "all of it is new");
        bring(false).expect("brought");
        bring(true).expect("nothing is new");
        for made in &MADE {
            let text = read(&words().join(made.name)).expect("held");
            assert_eq!(read(&ours.join(made.name)).expect("made"), text);
        }

        let gpt = git.join(PROMPTS).join("gpt.txt");
        let text = read(&gpt).expect("a file");
        fs::write(
            &gpt,
            text.replace("lead with", "begin with") + "\n# More\nx\n",
        )
        .expect("ok");
        fs::write(git.join(PROMPTS).join("other.txt"), "y").expect("written");
        fs::remove_file(git.join(CHOICE)).expect("removed");
        commits(&git);
        let source = || Source::parse(&read(&ours.join("opencode/SOURCE")).expect("read"));
        let old = source().expect("SOURCE");
        assert!(bring(true).is_err());
        assert_eq!(source().expect("SOURCE"), old, "a check changes nothing");
        bring(false).expect("brought");
        assert_eq!(
            differences(&old, &source().expect("SOURCE")),
            [
                format!("changed {PROMPTS}/gpt.txt"),
                format!("gone    {CHOICE}"),
                format!("new     {PROMPTS}/other.txt"),
            ]
        );
        bring(true).expect("nothing is new");

        // A section we use is gone: said, not left out.
        fs::write(&gpt, text.replace("# Autonomy", "# Freedom")).expect("written");
        commits(&git);
        let why = bring(false).expect_err("a section is gone");
        assert!(why.contains("# Autonomy"), "{why}");
        let _ = fs::remove_dir_all(&dir);
    }
}
