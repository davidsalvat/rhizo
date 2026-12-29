//! `rhizo run --image` on an image this makes (task 2.3 of `add-images`).

use super::Result;
use crate::cpython::sha256;
use crate::tools::run;
use std::fs;
use std::path::Path;
use std::process::Command;

/// An image in `file`, as `docker save` writes one without a layout: two C
/// programs in `/usr/bin`, which `/bin` is a link to.
fn image(dir: &Path, file: &Path) -> Result {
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
        "config": {"Cmd": ["greet"], "WorkingDir": "/srv/new"},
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

/// Runs the image's command, others of it, and one that cannot be placed.
pub(super) fn check(files: &Path, rhizo: &Rhizo<'_>) -> Result {
    let file = files.join("image.tar");
    image(&files.join("image"), &file)?;
    let file = file.to_string_lossy();
    let says = |more: &[&str], succeeds: bool, said: &[&str]| -> Result {
        let words = [&["run", "--image", &file], more].concat();
        let (succeeded, out) = rhizo(&words)?;
        match succeeded == succeeds && said.iter().all(|s| out.contains(s)) {
            true => Ok(()),
            false => Err(format!(
                "`rhizo {}`: not {said:?} in `{out}`",
                words.join(" ")
            )),
        }
    };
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
    says(
        &[],
        true,
        &["hello from libc, 1 argument, first greet\n", " exited 0"],
    )?;
    let args = ["--", "/bin/greet", "a", "b"];
    says(
        &args,
        true,
        &["hello from libc, 3 arguments, first /bin/greet\n"],
    )?;
    says(&["--entrypoint", "exit3"], true, &[" exited 3"])?;
    let ran = cells()?;
    // Three cells more, and none of their templates.
    if ran.len() != before.len() + 3 {
        return Err(format!("three images run left {ran:?} beside {before:?}"));
    }
    says(&["--", "gone"], false, &["the image has no program gone"])?;
    // Refused with its template loaded.
    says(&["--parent", "99999"], false, &["no such cell"])?;
    let left = cells()?;
    match left == ran {
        true => Ok(()),
        false => Err(format!("a refused image left {left:?}, not {ran:?}")),
    }
}
