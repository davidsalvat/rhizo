//! `rhizo run --image` (change `add-images`): on an image this makes, and
//! with `RHIZO_DOCKER` set on one that `docker save` wrote.

use super::Result;
use crate::cpython::sha256;
use crate::tools::run;
use std::fs;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::Instant;

/// `python:3.13-slim` of 19 December 2026.
const PYTHON: &str =
    "python@sha256:8ecf205d1da0963036b80808e1d91b2a92c6eb305ecf9e663b5b4934e33d0f1f";

/// The configuration of its x86_64 image, which names its layers unpacked: the
/// same whichever store Docker saves it from, where the manifests differ.
const PYTHON_CONFIG: &str =
    "sha256:1aa6f25f1b9e3956c73e545a3d8077d93cde4396a8455a7fb29e46842bd3ca13";

/// An image in `file`, as `docker save` writes one without a layout: two C
/// programs in `/usr/bin`, which `/bin` is a link to. It starts `command`.
fn image(dir: &Path, file: &Path, command: &str) -> Result {
    let at = |e: std::io::Error| format!("{}: {e}", dir.display());
    let layer = dir.join("layer");
    let parts = dir.join("parts");
    fs::create_dir_all(layer.join("usr/bin")).map_err(at)?;
    fs::create_dir_all(&parts).map_err(at)?;
    std::os::unix::fs::symlink("usr/bin", layer.join("bin")).map_err(at)?;
    for (program, name) in [("libc_hello", "greet"), ("exit3", "exit3")] {
        let to = layer.join("usr/bin").join(name);
        fs::copy(crate::cells_dir().join(program), to).map_err(at)?;
    }
    let tar = |from: &Path, to: &Path| {
        let mut tar = Command::new("tar");
        tar.arg("-C").arg(from).arg("-cf").arg(to).arg(".");
        run(&mut tar)
    };
    let layer_tar = parts.join("layer.tar");
    tar(&layer, &layer_tar)?;
    let arch = match crate::arch::current() {
        crate::arch::Arch::X86_64 => "amd64",
        crate::arch::Arch::Aarch64 => "arm64",
    };
    let config = serde_json::json!({
        "architecture": arch,
        "os": "linux",
        "config": {"Cmd": [command], "WorkingDir": "/srv/new"},
        "rootfs": {"type": "layers", "diff_ids": [format!("sha256:{}", sha256(&layer_tar)?)]},
    });
    let path = parts.join("config");
    fs::write(&path, config.to_string()).map_err(at)?;
    let name = format!("{}.json", sha256(&path)?);
    fs::rename(&path, parts.join(&name)).map_err(at)?;
    let manifest = serde_json::json!([{"Config": name, "Layers": ["layer.tar"]}]);
    fs::write(parts.join("manifest.json"), manifest.to_string()).map_err(at)?;
    tar(&parts, file)
}

/// Runs `rhizo` with some words: whether it succeeded, and what it said.
type Rhizo<'a> = dyn Fn(&[&str]) -> Result<(bool, String)> + 'a;

/// Runs image `path` with the options `more`, to its end as told, and finds
/// each of `said` in what `rhizo` says.
fn says(rhizo: &Rhizo<'_>, path: &str, more: &[&str], succeeds: bool, said: &[&str]) -> Result {
    let words = [&["run", "--image", path], more].concat();
    let (succeeded, out) = rhizo(&words)?;
    match succeeded == succeeds && said.iter().all(|s| out.contains(s)) {
        true => Ok(()),
        false => Err(format!(
            "`rhizo {}`: not {said:?} in `{out}`",
            words.join(" ")
        )),
    }
}

/// Runs the image's command, others of it, and one that cannot be placed.
pub(super) fn check(files: &Path, (tool, state): (&Path, &Path), rhizo: &Rhizo<'_>) -> Result {
    let file = files.join("image.tar");
    image(&files.join("image"), &file, "greet")?;
    let path = file.to_string_lossy();
    let says =
        |more: &[&str], succeeds: bool, said: &[&str]| says(rhizo, &path, more, succeeds, said);
    let cells = || -> Result<Vec<String>> {
        let (_, out) = rhizo(&["ps"])?;
        let id = |l: &str| {
            Some(
                l.split_whitespace()
                    .next()?
                    .parse::<u32>()
                    .ok()?
                    .to_string(),
            )
        };
        Ok(out.lines().filter_map(id).collect())
    };
    // The image's own row, one if it is loaded.
    let loaded = || -> Result<Vec<String>> {
        let (_, out) = rhizo(&["ps"])?;
        let rows = out
            .lines()
            .filter(|l| l.contains(" image ") && l.contains(" sha256:"));
        let id = |l: &str| l.split_whitespace().next().unwrap_or_default().to_string();
        Ok(rows.map(id).collect())
    };
    let before = cells()?;
    let new = "is new here, and there is no terminal to ask at: `--yes` lets it run";
    says(&[], false, &["  command:     greet\n", new])?;
    // Two first runs at once.
    let first = || {
        let mut run = Command::new(tool);
        run.args(["run", "--image", &path, "--yes", "--", "/bin/greet"]);
        run.env("RHIZO_STATE", state).stdin(Stdio::null());
        let run = run.stdout(Stdio::piped()).stderr(Stdio::piped());
        run.spawn().map_err(|e| e.to_string())
    };
    let two = [first()?, first()?].map(|run| {
        let out = run.wait_with_output().map_err(|e| e.to_string())?;
        let text = [out.stdout, out.stderr].concat();
        let text = String::from_utf8_lossy(&text).into_owned();
        Ok::<_, String>((out.status.success(), text))
    });
    let [one, other] = two;
    let (one, other) = (one?, other?);
    let stays = "the image stays loaded as ";
    for (succeeded, out) in [&one, &other] {
        if !succeeded || !out.contains("first /bin/greet\n") {
            return Err(format!("one of two first runs said `{out}`"));
        }
    }
    let image_rows = loaded()?;
    let said = [&one.1, &other.1]
        .iter()
        .filter(|o| o.contains(stays))
        .count();
    let [id] = &image_rows[..] else {
        return Err(format!("two first runs left the images {image_rows:?}"));
    };
    if said != 1 {
        return Err(format!("two first runs, `{}` and `{}`", one.1, other.1));
    }
    let exited = " exited 0";
    says(
        &[],
        true,
        &["hello from libc, 1 argument, first greet\n", exited],
    )?;
    let args = ["--", "/bin/greet", "a", "b"];
    says(
        &args,
        true,
        &["hello from libc, 3 arguments, first /bin/greet\n"],
    )?;
    says(&["--entrypoint", "exit3"], true, &[" exited 3"])?;
    let ran = cells()?;
    // Five cells more, and the image.
    if ran.len() != before.len() + 6 {
        return Err(format!("five runs left {ran:?} beside {before:?}"));
    }
    says(&["--", "gone"], false, &["the image has no program gone"])?;
    says(&["--parent", "99999"], false, &["no such cell"])?;
    // Want of memory names what holds it, and how much.
    let ends = format!("MiB: `rhizo kill {id}` ends it");
    let held = ["an image is loaded, sha256:", &ends];
    says(&["--mem", "8K"], false, &held)?;
    let (_, stats) = rhizo(&["stats", id])?;
    if !stats.contains(" sha256:") {
        return Err(format!("`stats {id}` of an image said `{stats}`"));
    }
    let left = cells()?;
    if left != ran {
        return Err(format!("refused runs left {left:?}, not {ran:?}"));
    }
    // Ended, it is loaded again, with the answer kept.
    rhizo(&["kill", id])?;
    if !loaded()?.is_empty() {
        return Err(format!("image {id} is there after `kill`"));
    }
    says(&[], true, &[stays, exited])?;
    // Another image in its place is another question.
    image(&files.join("other-image"), &file, "exit3")?;
    says(&[], false, &["  command:     exit3\n", new])?;
    let (_, log) = rhizo(&["audit", "tail"])?;
    let answers = |by: &str| log.matches(&format!("\"answer\":\"{by}\"")).count();
    // Of two at once, the second may find the first's answer or its own.
    match (answers("--yes"), answers("kept")) {
        (1, 8) | (2, 7) => Ok(()),
        _ => Err(format!("one or two `--yes`, nine starts, not `{log}`")),
    }?;
    // A sheet with it is a question of its own, and no other follows.
    let sheet = files.join("image.toml");
    let text = "rhizo-cell = 1\nname = \"greeter\"\nimage = \"image.tar\"\nargs = [\"/bin/greet\", \"a\"]\n";
    fs::write(&sheet, text).map_err(|e| e.to_string())?;
    let sheet = sheet.to_string_lossy();
    let (_, card) = rhizo(&["create", &sheet, "--check"])?;
    let (made, out) = rhizo(&["create", &sheet, &super::sheets::code_in(&card)?])?;
    let cell = super::cell_in(&out)?.to_string();
    let (_, said) = rhizo(&["attach", &cell])?;
    if !made || !said.contains("2 arguments, first /bin/greet") {
        return Err(format!("a sheet with an image: `{out}`, then `{said}`"));
    }
    // What the policy allows is in reach also while a budget for the network
    // holds it back.
    let dns = |egress: &str| -> Result<bool> {
        let given = ["--dns", "1.1.1.1", "--egress", egress, "--net-rate", "1M"];
        let words = [&["run", "--yes", "--image", &path], &given[..]].concat();
        match rhizo(&words)? {
            (true, out) => Ok(out.contains("--dns 1.1.1.1: the cell cannot reach it")),
            (false, out) => Err(format!("`rhizo {}`: `{out}`", words.join(" "))),
        }
    };
    if dns("udp:1.1.1.1:53")? || !dns("udp:9.9.9.9:53")? {
        return Err("`--dns` is not told of when, and only when, its policy bars it".into());
    }
    Ok(())
}

/// Runs [`PYTHON`] from `file`, which `docker save` writes unless it did
/// before (task 2.5).
pub(super) fn docker(file: &Path, rhizo: &Rhizo<'_>) -> Result {
    let t0 = Instant::now();
    if !file.exists() {
        let at = |e: std::io::Error| format!("{}: {e}", file.display());
        fs::create_dir_all(file.parent().unwrap_or(Path::new("."))).map_err(at)?;
        run(Command::new("docker").args(["pull", "--quiet", PYTHON]))?;
        // Under its name once whole.
        let partial = file.with_extension("partial");
        run(Command::new("docker")
            .args(["save", PYTHON, "--output"])
            .arg(&partial))?;
        fs::rename(&partial, file).map_err(at)?;
    }
    let saved = t0.elapsed();
    let path = file.to_string_lossy();
    let (_, question) = rhizo(&["run", "--image", &path])?;
    let found = config(file, &question);
    if found.as_deref() != Ok(PYTHON_CONFIG) {
        return Err(format!(
            "{path} does not hold the image {PYTHON_CONFIG} ({found:?}): remove it, and it is \
             saved again"
        ));
    }
    let args = [
        "--yes",
        "--",
        "python3",
        "-c",
        "import json, ssl; print(6 * 7)",
    ];
    says(rhizo, &path, &args, true, &["\n42\n", " exited 0"])?;
    crate::report::text(&format!(
        "[xtask] python:3.13-slim: {:.1} s to have its file, {:.1} s to ask and run",
        saved.as_secs_f64(),
        (t0.elapsed() - saved).as_secs_f64()
    ));
    Ok(())
}

/// The configuration that the manifest `rhizo` shows in `question` names in
/// `file`.
fn config(file: &Path, question: &str) -> Result<String> {
    let bad = || format!("no digest of a manifest in `{question}`");
    let (_, rest) = question.split_once("  digest:").ok_or_else(bad)?;
    let (digest, _) = rest.split_once("  for:").ok_or_else(bad)?;
    let digest: String = digest.split_whitespace().collect();
    let name = digest.replacen("sha256:", "blobs/sha256/", 1);
    let out = Command::new("tar")
        .arg("-xOf")
        .arg(file)
        .arg(&name)
        .output()
        .map_err(|e| format!("cannot run tar: {e}"))?;
    let manifest: serde_json::Value =
        serde_json::from_slice(&out.stdout).map_err(|e| format!("{name}: {e}"))?;
    let config = manifest["config"]["digest"].as_str();
    config
        .map(String::from)
        .ok_or_else(|| format!("{name} names no configuration"))
}
