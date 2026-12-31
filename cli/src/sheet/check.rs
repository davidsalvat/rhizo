//! `rhizo test SHEET CHECKS` (design D9 of `add-cell-creator`): runs a
//! sheet's program on made-up data and compares how it ended and what it
//! printed with what was written before. Nobody's opinion is a result.

use super::{Resolved, SHEET_MAX, Sheet, Value, is_label, quoted, value};
use crate::approvals::{seen, time, wrapped};
use crate::client::Client;
use crate::state::Dir;
use crate::{audit, module, tree};
use rhizo_control::{Egress, Message, Request, State};
use serde_json::json;
use std::io::Read;
use std::path::Path;
use std::time::{Duration, Instant};

const CHECKS_MAX: usize = 16;
/// Time a check has if it does not say, and the most it may ask for.
const WITHIN: u64 = 30_000_000_000;
const WITHIN_MAX: u64 = 600_000_000_000;
/// Most bytes kept of what a check prints: more than one can expect.
const PRINTED_MAX: usize = 64 << 10;
/// For the kernel to say that a cell ended whose time passed.
const PATIENCE: Duration = Duration::from_secs(30);

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Check {
    name: String,
    /// Instead of the sheet's.
    args: Option<Vec<String>>,
    input: String,
    exit: i32,
    /// All it prints, if that is compared.
    prints: Option<String>,
    within: u64,
}

/// Checks as written.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Checks {
    all: Vec<Check>,
    /// Where the sheet's files are that are its program: they are read.
    uses: Vec<String>,
    /// In the place of the sheet's files: where, and what each holds.
    data: Vec<(String, String)>,
}

impl Checks {
    pub fn parse(source: &str) -> Result<Self, String> {
        if source.len() > SHEET_MAX {
            return Err("checks have at most 16 KiB".into());
        }
        let mut checks = Self::default();
        // The table a line is in, and the keys seen there.
        let (mut table, mut seen) = ("", Vec::new());
        let mut version = false;
        for (n, line) in source.lines().enumerate() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let at = |why: String| format!("line {}: {why}", n + 1);
            let bad = || at(format!("`{}` is not known", crate::shown(line.as_bytes())));
            match line {
                "[[check]]" if checks.all.len() == CHECKS_MAX => {
                    return Err(at(format!("more than {CHECKS_MAX} checks")));
                }
                "[[data]]" if checks.data.len() == super::FILES_MAX => {
                    return Err(at(format!("more than {} files", super::FILES_MAX)));
                }
                "[[check]]" => checks.all.push(Check {
                    name: format!("check {}", checks.all.len() + 1),
                    args: None,
                    input: String::new(),
                    exit: 0,
                    prints: None,
                    within: WITHIN,
                }),
                "[[data]]" => checks.data.push(<_>::default()),
                _ => {}
            }
            if line.starts_with("[[") {
                (table, seen) = (line, Vec::new());
                if !["[[check]]", "[[data]]"].contains(&table) {
                    return Err(bad());
                }
                continue;
            }
            let (key, rest) = line.split_once('=').ok_or_else(bad)?;
            let (key, value) = (key.trim(), value(rest).ok_or_else(bad)?);
            if seen.contains(&key) {
                return Err(at(format!("`{key}` twice")));
            }
            seen.push(key);
            let check = checks.all.last_mut();
            match (table, key, value, check) {
                ("", "rhizo-checks", Value::Bare(v), _) if v == "1" => version = true,
                ("", "uses", Value::List(uses), _) => checks.uses = uses,
                ("[[check]]", "name", Value::Text(name), Some(c)) if is_label(&name) => {
                    c.name = name;
                }
                ("[[check]]", "args", Value::List(args), Some(c))
                    if args.len() <= super::ARGS_MAX && !args.iter().any(|a| a.contains('\0')) =>
                {
                    c.args = Some(args);
                }
                ("[[check]]", "input", Value::Text(input), Some(c)) => c.input = input,
                ("[[check]]", "prints", Value::Text(text), Some(c)) => c.prints = Some(text),
                ("[[check]]", "exit", Value::Bare(code), Some(c)) => {
                    let code = code.parse().ok().filter(|c| (0..256).contains(c));
                    c.exit = code.ok_or_else(|| at("`exit` is 0 to 255".into()))?;
                }
                ("[[check]]", "within", Value::Text(within), Some(c)) => {
                    let ns = tree::time(&within).ok();
                    c.within = (ns.filter(|ns| (1..=WITHIN_MAX).contains(ns)))
                        .ok_or_else(|| at("`within` is a time up to \"10m\"".into()))?;
                }
                ("[[data]]", "at", Value::Text(at), _) => {
                    checks.data.last_mut().expect("in one").0 = at;
                }
                ("[[data]]", "holds", Value::Text(holds), _) => {
                    checks.data.last_mut().expect("in one").1 = holds;
                }
                _ => return Err(bad()),
            }
        }
        match (version, checks.all.is_empty()) {
            (false, _) => Err("`rhizo-checks = 1` is missing: are they checks?".into()),
            (_, true) => Err("there is no `[[check]]`".into()),
            _ => Ok(checks),
        }
    }

    /// `sheet`, with made-up data in the place of each of its files, which
    /// are not read, but for those that are its program. `program` is where
    /// one of these is and what it holds, instead of what is there.
    pub(super) fn on(
        &self,
        mut sheet: Sheet,
        (folder, dir): (&Path, &Dir),
        program: Option<(&str, &str)>,
    ) -> Result<Resolved, String> {
        if sheet.model.is_some() {
            return Err("an agent's words are not compared: test a program".into());
        }
        let files = std::mem::take(&mut sheet.files);
        let shown = |at: &str| crate::shown(at.as_bytes());
        let data = self.data.iter().map(|(at, _)| ("[[data]]", at));
        let named = data.chain(self.uses.iter().map(|at| ("uses", at)));
        for (what, at) in named {
            if files.iter().all(|f| f.at != *at) {
                let at = shown(at);
                return Err(format!("`{what}` at {at}: the sheet has no such file"));
            }
        }
        let contents = files.iter().map(|f| {
            let mut data = self.data.iter().filter(|(at, _)| *at == f.at);
            let used = self.uses.contains(&f.at);
            match (data.next(), data.next()) {
                (None, _) if used => match program {
                    Some((at, text)) if at == f.at => Ok(text.into()),
                    _ => held(&folder.join(&f.from)),
                },
                (Some((_, holds)), None) if !used => Ok(holds.clone().into_bytes()),
                (None, _) => Err(format!(
                    "a test gets none of your files: write a `[[data]]` with what {} may hold, or \
                     name it in `uses` if it is the program",
                    shown(&f.at)
                )),
                _ => Err(format!(
                    "two `[[data]]` at {0}, or `uses` too",
                    shown(&f.at)
                )),
            }
        });
        let contents = contents.collect::<Result<Vec<_>, _>>()?;
        if contents.iter().map(Vec::len).sum::<usize>() > super::CONTENTS_MAX {
            return Err("the files of a sheet hold at most 960 KiB together".into());
        }
        sheet.network = Egress::None;
        let mut sheet = sheet.resolve(folder, dir)?;
        (sheet.sheet.files, sheet.contents) = (files, contents);
        Ok(sheet)
    }

    pub(super) fn first(&self) -> &Check {
        &self.all[0]
    }

    /// Runs `on` as each check says, below cell `parent` if there is one: the
    /// names of those that passed, and of the others with why not. `say`
    /// hears of each as it ends.
    pub(super) fn run(
        &self,
        dir: &Dir,
        on: &Resolved,
        parent: Option<u32>,
        say: &Say,
    ) -> Result<Vec<Done<'_>>, String> {
        let one = |c: &Check| {
            let why = c.differs(&c.run(dir, on.clone(), parent)?);
            say(&match &why {
                None => format!("ok {}", c.name),
                Some(why) => format!("FAILED {}: {}", c.name, why.trim_end()),
            })?;
            Ok::<_, String>(why)
        };
        (self.all.iter())
            .map(|c| Ok((&c.name[..], one(c)?)))
            .collect()
    }
}

/// The name of a check, and what was not as it says.
pub(super) type Done<'a> = (&'a str, Option<String>);

/// How many failed.
pub(super) fn failed(done: &[Done]) -> usize {
    done.iter().filter(|(_, why)| why.is_some()).count()
}

/// Hears how a work goes, in lines, and ends it with an error.
pub type Say<'a> = dyn Fn(&str) -> Result<(), String> + 'a;

/// What the program's file at `path` holds.
fn held(path: &Path) -> Result<Vec<u8>, String> {
    let at = |why: &str| {
        let path = path.as_os_str().as_encoded_bytes();
        format!("{}: {why}", crate::shown(path))
    };
    // Asked first, as opening a pipe would wait for its other end.
    if !(std::fs::metadata(path).map_err(|e| at(&e.to_string()))?).is_file() {
        return Err(at("not a file"));
    }
    let mut held = Vec::new();
    (std::fs::File::open(path))
        .and_then(|f| {
            f.take(super::CONTENTS_MAX as u64 + 1)
                .read_to_end(&mut held)
        })
        .map_err(|e| at(&e.to_string()))?;
    Ok(held)
}

/// How a check's cell ended, and all it printed up to [`PRINTED_MAX`].
#[derive(Debug, PartialEq, Eq)]
struct End {
    state: State,
    signal: Option<u8>,
    printed: Vec<u8>,
}

impl Check {
    /// As an example for who writes the program.
    pub(super) fn example(&self) -> String {
        let prints = self.prints.as_deref().unwrap_or_default();
        let (input, prints) = (quoted(&self.input), quoted(prints));
        format!(
            "With the input {input} it prints {prints} and exits {}.",
            self.exit
        )
    }

    /// What of `end` is not as it was written before.
    fn differs(&self, end: &End) -> Option<String> {
        let lines = |text: &[u8]| {
            let text = String::from_utf8_lossy(text);
            let mut short: String = text.chars().take(512).collect();
            if short.len() < text.len() {
                short += "...";
            }
            wrapped(&seen(quoted(&short).as_bytes()))
        };
        let row = |name: &str, text: &str| crate::approvals::row(name, text);
        match (end.state, end.signal) {
            (State::Exited(code), None) if code == self.exit => {}
            (State::Killed, None) => {
                return Some(format!("it did not end within {}\n", time(self.within)));
            }
            (state, signal) => {
                let how = match signal {
                    Some(signal) => format!("killed by signal {signal}"),
                    None => crate::describe(state),
                };
                let printed = row("it printed", &lines(&end.printed));
                return Some(format!("it {how}, not exited {}\n{printed}", self.exit));
            }
        }
        let expected = self.prints.as_ref()?;
        (end.printed != expected.as_bytes()).then(|| {
            let (expected, got) = (lines(expected.as_bytes()), lines(&end.printed));
            let rows = row("expected", &expected) + &row("printed", &got);
            format!("it printed something else\n{rows}")
        })
    }

    /// Runs `sheet` as this check says, in a cell of its own.
    fn run(&self, dir: &Dir, sheet: Resolved, parent: Option<u32>) -> Result<End, String> {
        let mut run = sheet.run();
        run.place.parent = parent;
        if let Some(args) = &self.args {
            run.args.clone_from(args);
        }
        run.input = true;
        run.place.deadline = Some(Some(self.within));
        let cell = crate::cmd_run(dir, &run)?;
        let mut client = Client::connect(dir)?;
        // One that ended without reading its input is judged by its end.
        let data = self.input.clone().into_bytes();
        if !data.is_empty() {
            let _ = client.call(&Request::Input { cell, data });
        }
        let _ = client.call(&Request::CloseInput(cell));
        let watch = client.send(&Request::Output(cell))?;
        let end = Instant::now() + Duration::from_nanos(self.within) + PATIENCE;
        let mut printed = Vec::new();
        loop {
            let left = end.saturating_duration_since(Instant::now());
            client.wait_at_most(Some(left.max(Duration::from_millis(1))))?;
            match client.next()? {
                (w, Message::Output { data, .. }) if w == watch => {
                    let room = PRINTED_MAX - printed.len();
                    printed.extend(data.into_iter().take(room));
                }
                (w, Message::Ended { state, signal, .. }) if w == watch => {
                    return Ok(End {
                        state,
                        signal,
                        printed,
                    });
                }
                (w, Message::Failed { error, .. }) if w == watch => {
                    return Err(format!("cell {cell}: {}", error.as_str()));
                }
                _ => {}
            }
        }
    }
}

/// `rhizo test SHEET CHECKS`: an error unless every check passes.
pub fn test(dir: &Dir, sheet: &Path, checks: &Path) -> Result<(), String> {
    let source = super::source(checks)?;
    let at = |file: &Path, e: String| format!("{}: {e}", file.display());
    let its = Checks::parse(&source).map_err(|e| at(checks, e))?;
    let read = || Sheet::parse(&super::source(sheet)?).map_err(|e| at(sheet, e));
    let folder = sheet.parent().unwrap_or(Path::new(""));
    let on = (its.on(read()?, (folder, dir), None)).map_err(|e| at(sheet, e))?;
    let say = |line: &str| {
        println!("{line}");
        Ok(())
    };
    let failed = failed(&its.run(dir, &on, None, &say)?);
    let of = its.all.len();
    let record = json!({
        "kind": "sheet-tested", "sheet": on.sheet.name, "failed": failed, "of": of,
        "checks": module::sha256(source.as_bytes()),
    });
    audit::append_host(&audit::dir(&dir.0), &record)?;
    match failed {
        0 => {
            println!("{of} of {of} checks passed");
            Ok(())
        }
        _ => Err(format!("{failed} of {of} checks failed")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ONE: &str =
        "rhizo-checks = 1\n[[check]]\nname = \"sums\"\ninput = \"1\\n2\\n\"\nprints = \"3\\n\"\n";

    fn end(state: State, printed: &str) -> End {
        let printed = printed.into();
        End {
            state,
            signal: None,
            printed,
        }
    }

    /// Spec `cell-creator`, "Checks are compared, not judged".
    #[test]
    fn only_what_was_written_before_passes() {
        let checks = Checks::parse(ONE).unwrap();
        let check = &checks.all[0];
        let exited = State::Exited(0);
        assert_eq!(check.differs(&end(exited, "3\n")), None);
        for (state, printed, why) in [
            (exited, "3", "something else"),
            (exited, "3\n3\n", "something else"),
            (exited, "it works, trust me\n", "it works, trust me"),
            (State::Exited(1), "3\n", "not exited 0"),
            (State::Fault, "3\n", "not exited 0"),
            (State::Killed, "3\n", "did not end within 30 s"),
        ] {
            let said = check.differs(&end(state, printed)).unwrap();
            assert!(said.contains(why), "{state:?} {printed:?}: {said}");
        }
        // Without `prints` the code alone is compared, one that fails too.
        let source = "rhizo-checks = 1\n[[check]]\nexit = 3\n";
        let check = &Checks::parse(source).unwrap().all[0];
        assert_eq!(check.differs(&end(State::Exited(3), "any")), None);
        assert!(check.differs(&end(exited, "any")).is_some());
        // What it printed is shown as text, not as the terminal's.
        let said = check.differs(&end(exited, "\u{1b}[2Jok")).unwrap();
        assert!(!said.contains('\u{1b}'), "{said}");
    }

    #[test]
    fn what_is_not_known_is_no_check() {
        for (from, to, why) in [
            ("rhizo-checks = 1\n", "", "is missing"),
            ("[[check]]", "[[checks]]", "line 2"),
            ("prints", "print", "line 5"),
            ("input = \"1\\n2\\n\"", "exit = 256", "0 to 255"),
            ("input = \"1\\n2\\n\"", "within = \"1h\"", "up to"),
            ("input = \"1\\n2\\n\"", "name = \"b\"", "twice"),
        ] {
            let said = Checks::parse(&ONE.replace(from, to)).unwrap_err();
            assert!(said.contains(why), "{to}: {said}");
        }
        assert!(Checks::parse("rhizo-checks = 1\n").is_err());
        let many = format!("rhizo-checks = 1\n{}", "[[check]]\n".repeat(17));
        assert!(Checks::parse(&many).unwrap_err().contains("more than"));
    }

    /// The owner's file is not read, so not even its absence is seen, and one
    /// with nothing in its place stops the test.
    #[test]
    fn a_test_gets_made_up_data_only() {
        let dir = Dir(std::env::temp_dir().join("rhizo-no-such-state"));
        let source = "rhizo-cell = 1\nprogram = \"idle\"\nnetwork = \"full\"\n[[file]]\nfrom = \"/no/such\"\nat = \"/data\"\n";
        let on = |data: &str| {
            let checks = Checks::parse(&format!("{ONE}{data}")).unwrap();
            checks.on(Sheet::parse(source).unwrap(), (Path::new("/"), &dir), None)
        };
        let said = on("").unwrap_err();
        assert!(said.contains("/data may hold"), "{said}");
        let made_up = "[[data]]\nat = \"/data\"\nholds = \"a,b\"\n";
        assert!(on(&made_up.repeat(2)).unwrap_err().contains("two"));
        let other = made_up.replace("/data", "/other");
        assert!(on(&other).unwrap_err().contains("no such file"));
        // The program is read, or is what is given instead.
        let uses = |place| {
            let source = ONE.replace("[[check]]", &format!("uses = [\"{place}\"]\n[[check]]"));
            Checks::parse(&source).unwrap()
        };
        let sheet = || Sheet::parse(source).unwrap();
        let at = (Path::new("/"), &dir);
        let said = uses("/data").on(sheet(), at, None).unwrap_err();
        assert!(said.contains("/no/such"), "{said}");
        let given = uses("/data").on(sheet(), at, Some(("/data", "code")));
        assert_eq!(given.unwrap().contents, [b"code"]);
        assert!(uses("/other").on(sheet(), at, None).is_err());
        let resolved = on(made_up).unwrap();
        assert_eq!(resolved.contents, [b"a,b"]);
        assert_eq!(resolved.sheet.network, Egress::None);
    }
}
