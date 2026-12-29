//! `rhizo run --image` (change `add-images`): on an image this makes, and
//! with `RHIZO_DOCKER` set on one that `docker save` wrote.

use super::Result;
use crate::cpython::sha256;
use crate::tools::run;
use std::fs;
use std::path::Path;
use std::process::Command;
use std::time::Instant;

/// `python:3.13-slim` of 19 December 2026.
const PYTHON: &str =
    "python@sha256:8ecf205d1da0963036b80808e1d91b2a92c6eb305ecf9e663b5b4934e33d0f1f";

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
pub(super) fn check(files: &Path, rhizo: &Rhizo<'_>) -> Result {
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
    let before = cells()?;
    let new = "is new here, and there is no terminal to ask at: `--yes` lets it run";
    says(&[], false, &["  command:     greet\n", new])?;
    says(
        &["--yes", "--", "/bin/greet"],
        true,
        &["first /bin/greet\n"],
    )?;
    says(
        &[],
        true,
        &[
            "the image takes ",
            "hello from libc, 1 argument, first greet\n",
            " exited 0",
        ],
    )?;
    let args = ["--", "/bin/greet", "a", "b"];
    says(
        &args,
        true,
        &["hello from libc, 3 arguments, first /bin/greet\n"],
    )?;
    says(&["--entrypoint", "exit3"], true, &[" exited 3"])?;
    let ran = cells()?;
    // Four cells more, and none of their templates.
    if ran.len() != before.len() + 4 {
        return Err(format!("four images run left {ran:?} beside {before:?}"));
    }
    says(&["--", "gone"], false, &["the image has no program gone"])?;
    // Refused with its template loaded.
    says(&["--parent", "99999"], false, &["no such cell"])?;
    let left = cells()?;
    match left == ran {
        true => Ok(()),
        false => Err(format!("a refused image left {left:?}, not {ran:?}")),
    }?;
    // Another image in its place is another question.
    image(&files.join("other-image"), &file, "exit3")?;
    says(&[], false, &["  command:     exit3\n", new])?;
    let (_, log) = rhizo(&["audit", "tail"])?;
    let answers = |by: &str| log.matches(&format!("\"answer\":\"{by}\"")).count();
    match (answers("--yes"), answers("kept")) {
        (1, 4) => Ok(()),
        _ => Err(format!("one `--yes` and four kept answers, not `{log}`")),
    }?;
    // What the policy allows is in reach also while a budget for the network
    // holds it back.
    let dns = |egress: &str| -> Result<bool> {
        let given = ["--dns", "1.1.1.1", "--egress", egress, "--net-rate", "1M"];
        let words = [&["run", "--yes", "--image", &path], &given[..]].concat();
        let (_, out) = rhizo(&words)?;
        match out.contains(" exited 3") {
            true => Ok(out.contains("--dns 1.1.1.1: the cell cannot reach it")),
            false => Err(format!("`rhizo {}`: `{out}`", words.join(" "))),
        }
    };
    if dns("udp:1.1.1.1:53")? || !dns("udp:9.9.9.9:53")? {
        return Err("`--dns` is not told of when, and only when, its policy bars it".into());
    }
    docker(files, rhizo)
}

/// The image `docker save` writes of [`PYTHON`], of the store the host's
/// Docker has (task 2.5).
fn docker(files: &Path, rhizo: &Rhizo<'_>) -> Result {
    if std::env::var_os("RHIZO_DOCKER").is_none() {
        crate::report::text("[xtask] no image from Docker (RHIZO_DOCKER unset): skipped");
        return Ok(());
    }
    let file = files.join("docker.tar");
    run(Command::new("docker").args(["pull", "--quiet", PYTHON]))?;
    run(Command::new("docker")
        .args(["save", PYTHON, "--output"])
        .arg(&file))?;
    let path = file.to_string_lossy();
    let args = [
        "--yes",
        "--",
        "python3",
        "-c",
        "import json, ssl; print(6 * 7)",
    ];
    for time in ["first", "second"] {
        let t0 = Instant::now();
        says(rhizo, &path, &args, true, &["\n42\n", " exited 0"])?;
        crate::report::text(&format!(
            "[xtask] python:3.13-slim from `docker save`, {time} run: {} ms",
            t0.elapsed().as_millis()
        ));
    }
    fs::remove_file(&file).map_err(|e| format!("{}: {e}", file.display()))
}
