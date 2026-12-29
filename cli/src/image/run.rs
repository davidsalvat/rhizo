//! `rhizo run --image FILE` (design D1 of `add-images`): a cell of a saved
//! image, made of a template that goes as soon as the cell is there.

use super::ask;
use super::saved::Saved;
use super::start::{self, Asked};
use crate::client::{Client, Reply};
use crate::state::{Dir, Info};
use crate::unfinished::Unfinished;
use crate::{args, floor, keys, screen, send_load, size};
use rhizo_cell::elf::Machine;
use rhizo_control::{Body, Placement, Request};
use std::net::Ipv4Addr;
use std::path::PathBuf;

/// What `--image` and the options that need it gave.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Image {
    pub file: PathBuf,
    pub entrypoint: Option<String>,
    pub dns: Vec<Ipv4Addr>,
    /// Whether it runs without a question.
    pub yes: bool,
}

/// Memory a VM needs beside what a template of `bytes` takes while it loads.
const BESIDE: u64 = 32 << 20;

/// Starts a cell of `image` at `placement` as `run` says: its number, and the
/// reply to the request that made it, which watches it if `watch`. `whole` is
/// the placement with what its budgets hold back.
pub fn start(
    client: &mut Client,
    image: &Image,
    run: &args::Run,
    files: &[(Vec<u8>, Vec<u8>)],
    placement: Placement,
    whole: &Placement,
    watch: bool,
) -> Result<(u32, Reply), String> {
    let at = |e: String| format!("{}: {e}", image.file.display());
    let ask = ask::at_terminal;
    let bytes = allowed(&client.dir, &client.info, image, run, files, whole, ask).map_err(at)?;
    let cells = Unfinished::new(&client.dir);
    let (template, ()) = cells
        .start(|| {
            let sent = send_load(client, bytes, true, Placement::root(), Vec::new())?;
            match sent.body {
                Body::Cell(template) => Ok((template, ())),
                other => Err(format!("unexpected reply {other:?}")),
            }
        })
        .map_err(at)?;
    let reply = client.call(&Request::Fork {
        cell: template,
        n: 1,
        placement,
        watch,
    });
    // Whatever came of it: the cell keeps its share. The first ends it, the
    // second takes it out of the list.
    if cells.end(client, template).is_ok() {
        let _ = client.call(&Request::Kill(template));
    }
    let reply = reply?;
    match &reply.body {
        Body::Cells(made) if made.len() == 1 => Ok((made[0], reply)),
        other => Err(format!("unexpected reply {other:?}")),
    }
}

/// The snapshot file of the template, once the operator let the image run.
/// The file at the image's path is not read again after the question.
pub(super) fn allowed(
    dir: &Dir,
    vm: &Info,
    image: &Image,
    run: &args::Run,
    files: &[(Vec<u8>, Vec<u8>)],
    placement: &Placement,
    ask: impl FnOnce(&str) -> Result<Option<bool>, String>,
) -> Result<Vec<u8>, String> {
    let kernel = vm.arch.as_str();
    if kernel != std::env::consts::ARCH {
        return Err(format!(
            "the VM is {kernel} and this host {}: images start on a VM of the host's architecture",
            std::env::consts::ARCH
        ));
    }
    let (arch, machine) = match kernel {
        "x86_64" => ("amd64", Machine::X86_64),
        _ => ("arm64", Machine::Aarch64),
    };
    let saved = Saved::open(&image.file, arch)?;
    let tree = saved.tree()?;
    if tree.left_out_dev() {
        screen::warn("the image's /dev is left out: a cell has the kernel's");
    }
    let bytes = |words: &[String]| -> Vec<Vec<u8>> {
        words.iter().map(|w| w.as_bytes().to_vec()).collect()
    };
    let asked = Asked {
        entrypoint: image.entrypoint.as_deref().map(str::as_bytes),
        args: &bytes(&run.args),
        env: &bytes(&run.env),
        files,
        dns: &image.dns,
    };
    let start = &saved.config.config;
    let (bytes, note) = start::template(&tree, start, &asked, machine, keys::random()?)?;
    room(bytes.len() as u64, vm.memory_mib.into())?;
    if let Some(note) = note {
        screen::warn(&note);
    }
    for &server in &image.dns {
        if let Some(why) = floor::no_dns(vm.floor.as_ref(), &placement.egress, server) {
            screen::warn(&format!("--dns {server}: the cell cannot reach it: {why}"));
        }
    }
    let takes = ask::takes(bytes.len());
    let given = ask::given(image, run, placement)?;
    let question = ask::question(image, (&saved, &tree), kernel, &takes, &given);
    let of = (&*saved.digest.to_string(), kernel);
    ask::agreed(dir, of, &question, &given, image, ask)?;
    screen::warn(&format!("the image takes {takes}"));
    Ok(bytes)
}

/// Whether a VM of `memory` MiB can take a template of `bytes` at all: the
/// kernel holds the file and the files decoded from it at once (design D8).
fn room(bytes: u64, memory: u64) -> Result<(), String> {
    let needed = 2 * bytes + BESIDE;
    if needed <= memory << 20 {
        return Ok(());
    }
    Err(format!(
        "takes {}, too much for this VM of {memory} MiB: end it with `rhizo down` and start \
         one with `rhizo up --memory {}`",
        size(bytes as usize),
        needed.div_ceil(1 << 20).next_multiple_of(64)
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `python:3.13-slim`, 124.4 MiB, loads in 288 MiB and not in 280.
    #[test]
    fn a_vm_too_small_is_told_before_anything_is_sent() {
        let python = 130_453_842;
        assert_eq!(room(python, 288), Ok(()));
        assert_eq!(
            room(python, 256).unwrap_err(),
            "takes 124.4 MiB, too much for this VM of 256 MiB: end it with `rhizo down` and \
             start one with `rhizo up --memory 320`"
        );
        assert!(room(python, 280).is_err());
    }
}
