//! What the operator sees of an image before it first runs, and answers
//! (design D5 of `add-images`).

use super::reader::Made;
use super::run::Image;
use super::saved::{Saved, Start};
use crate::approvals::{bytes, count, foreign, row, time};
use crate::state::Dir;
use crate::{args, audit, private, size, tree};
use rhizo_control::{NetBudget, OnDeadline, Placement};
use serde_json::{Value, json};
use std::io::{IsTerminal, Write};
use std::path::PathBuf;

/// What the options of `run` give the cell, a name and a value each. The
/// question and the audit log say the same.
pub type Given = Vec<(&'static str, String)>;

/// What `run`, whose cell goes at `placement`, gives. Of `--env` only names:
/// a value can be a secret.
pub fn given(image: &Image, run: &args::Run, placement: &Placement) -> Result<Given, String> {
    let mut given = vec![("network", tree::show_egress(&placement.egress))];
    if let Some(ceiling) = &placement.ceiling {
        given.push(("ceiling", tree::show_egress(ceiling)));
    }
    let mut list = |name, of: Vec<String>| {
        if !of.is_empty() {
            given.push((name, of.join(", ")));
        }
    };
    list("DNS", image.dns.iter().map(|a| a.to_string()).collect());
    let ports = run.publish.ports.iter();
    let port = |p: &crate::publish::Port| format!("{} to its {}", p.host, p.cell);
    list("ports", ports.map(port).collect());
    let files = run.files.iter().map(|(path, from)| match from {
        args::FileValue::Text(_) | args::FileValue::Read(_) => path.clone(),
        args::FileValue::Host(host) => format!("{path} from {}", host.display()),
    });
    list("files", files.collect());
    let name = |var: &String| var.split('=').next().unwrap_or_default().to_string();
    list("env", run.env.iter().map(name).collect());
    let volumes = run.volumes.iter().map(|v| {
        let how = if v.write { "" } else { ", to read" };
        let text = String::from_utf8_lossy;
        format!("{} at {}{how}", text(&v.name), text(&v.at))
    });
    list("volumes", volumes.collect());
    let accel = |a: &args::RunAccel| {
        let may = rhizo_control::rights::text(a.rights);
        format!("{} [{may}] as {}", a.name, a.label)
    };
    list("accelerators", run.accel.iter().map(accel).collect());
    let modules = run.modules.iter().map(|path| path.display().to_string());
    list("modules", modules.collect());
    if run.cpu_profile != rhizo_control::CpuProfile::Host {
        list("CPU", vec!["the baseline profile".into()]);
    }
    let limits = &placement.limits;
    given.extend([
        ("memory", bytes(limits.memory)),
        ("CPU time", time(limits.cpu_ns)),
        ("sockets", count(limits.sockets)),
        ("cells", count(limits.cells)),
    ]);
    let budgets = run.place.budgets()?;
    if let Some(Some(NetBudget { bps, conns })) = budgets.net {
        given.push(("bytes/s", bytes(bps)));
        given.push(("connections", count(conns)));
    }
    if let Some(Some((ns, then))) = budgets.deadline {
        let then = match then {
            OnDeadline::Suspend => "suspended",
            OnDeadline::Kill => "ended",
        };
        given.push(("deadline", format!("{}, then {then}", time(ns))));
    }
    Ok(given)
}

/// Image `saved` for `arch`, whose layers came to `made`, and what it is `given`,
/// for the operator. `takes`: as [`takes`] says.
pub fn question(
    image: &Image,
    (saved, made): (&Saved, &Made),
    arch: &str,
    takes: &str,
    given: &Given,
) -> String {
    let sizes: Vec<u64> = saved.sizes().collect();
    let Start {
        entrypoint,
        cmd,
        env,
        working_dir,
        ..
    } = &saved.config.config;
    let mut out = String::from("an image that has not run here before\n");
    let mut field = |name: &str, text: &str| out += &row(name, &foreign(text.as_bytes()));
    field("image", &image.file.to_string_lossy());
    field("digest", &saved.digest.to_string());
    field("for", arch);
    field(
        "layers",
        &format!(
            "{}, {}",
            sizes.len(),
            size(sizes.iter().sum::<u64>() as usize)
        ),
    );
    field(
        "files",
        &format!("{}, {}", made.names, size(made.data as usize)),
    );
    let words = [entrypoint, cmd].into_iter().flatten().flatten();
    field(
        "command",
        &words.map(|w| quoted(w)).collect::<Vec<_>>().join(" "),
    );
    field("in", working_dir.as_deref().unwrap_or("/"));
    let names = env.iter().flatten();
    let names = names.map(|v| v.split('=').next().unwrap_or_default());
    field("env", &names.collect::<Vec<_>>().join(", "));
    field("not kept", &not_kept(&saved.config.config));
    out += "this run gives it\n";
    for (name, value) in given {
        out += &row(name, &foreign(value.as_bytes()));
    }
    out += &format!("it takes {takes}\n");
    out + "the answer is kept for the image alone: later runs of it do not ask, whatever they give"
}

/// What an image whose template is of `bytes` takes of the VM: the files a
/// cell shares with its template stay the host's.
pub fn takes(bytes: usize) -> String {
    format!(
        "{} of the VM's memory while it is loaded, beside what --mem lets each cell use",
        size(bytes)
    )
}

/// The directory of the images that ran, made if it is not there.
pub fn images(dir: &Dir) -> Result<Dir, String> {
    let kept = Dir(dir.0.join("images"));
    kept.create()?;
    Ok(kept)
}

/// `word`, its ends to be seen when it holds a space.
fn quoted(word: &str) -> String {
    match word.is_empty() || word.contains([' ', '"']) {
        true => format!("\"{}\"", word.replace('"', "\\\"")),
        false => word.into(),
    }
}

/// What `image` asks for that no cell gets.
fn not_kept(image: &Start) -> String {
    let mut out = Vec::new();
    if let Some(user) = image.user.as_ref().filter(|u| !u.is_empty()) {
        out.push(format!("user {user}"));
    }
    for (what, of) in [("port", &image.exposed_ports), ("volume", &image.volumes)] {
        let mut names: Vec<_> = of.iter().flat_map(|of| of.keys()).collect();
        names.sort();
        out.extend(names.iter().map(|name| format!("{what} {name}")));
    }
    if image.healthcheck.is_some() {
        out.push("health check".into());
    }
    match out.is_empty() {
        true => "nothing it asks for".into(),
        false => out.join(", "),
    }
}

/// Where the yes to image `digest` for `arch` is kept.
pub fn answer(dir: &Dir, digest: &str, arch: &str) -> PathBuf {
    let name = format!("{arch}-{}", digest.replace(':', "-"));
    dir.0.join("images").join(name)
}

/// Lets image `digest` for `arch` start, or says why not: by the answer
/// kept in `dir`, or else to `question`, by `--yes` (`yes`) or by what `ask`
/// says, `None` where nobody can answer. The audit log has which, before it starts.
pub fn agreed(
    dir: &Dir,
    (digest, arch): (&str, &str),
    question: impl FnOnce() -> Result<String, String>,
    given: &Given,
    image: &Image,
    ask: impl FnOnce(&str) -> Result<Option<bool>, String>,
) -> Result<(), String> {
    let at = answer(dir, digest, arch);
    let mut shown = String::new();
    let by = if at.is_file() {
        "kept"
    } else {
        shown = question()?;
        let answer = match image.yes {
            true => {
                eprintln!("{shown}");
                None
            }
            false => ask(&shown)?,
        };
        match answer {
            _ if image.yes => "--yes",
            Some(true) => "asked",
            Some(false) => return Err("not approved: nothing started".into()),
            None => {
                return Err(
                    "is new here, and there is no terminal to ask at: `--yes` lets it run".into(),
                );
            }
        }
    };
    let file = std::path::absolute(&image.file).unwrap_or_else(|_| image.file.clone());
    let given: serde_json::Map<_, _> = (given.iter())
        .map(|(name, value)| (name.to_string(), Value::from(value.as_str())))
        .collect();
    audit::append_host(
        &audit::dir(&dir.0),
        &json!({
            "kind": "image",
            "digest": digest,
            "arch": arch,
            "file": file.to_string_lossy(),
            "answer": by,
            "given": given,
        }),
    )?;
    if by != "kept" {
        images(dir)?;
        private::write(&at, shown.as_bytes())?;
    }
    Ok(())
}

/// Shows `question` and reads the answer, at a terminal only.
pub fn at_terminal(question: &str) -> Result<Option<bool>, String> {
    eprintln!("{question}");
    if !(std::io::stdin().is_terminal() && std::io::stderr().is_terminal()) {
        return Ok(None);
    }
    eprint!("Run it? [y/N] ");
    let _ = std::io::stderr().flush();
    let mut line = String::new();
    let read = std::io::stdin().read_line(&mut line);
    read.map_err(|e| format!("cannot read: {e}"))?;
    Ok(Some(matches!(line.trim(), "y" | "Y" | "yes")))
}
