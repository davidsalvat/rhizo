//! `rhizo run --image FILE` (designs D1 and D7 of `add-images`): a cell of a
//! saved image, from the files of a template that stays loaded.

use super::ask;
use super::pull;
use super::reader::{self, Made};
use super::saved::Saved;
use super::start::{self, Asked, Command};
use crate::client::{Client, Reply, upgrade};
use crate::state::{Dir, Info};
use crate::{args, audit, floor, screen, size};
use rhizo_control::{Body, Error, Request, Run, VERSION};
use std::net::Ipv4Addr;
use std::path::PathBuf;

/// What `--image` and the options that need it gave.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Image {
    /// Its file, or the name it was pulled by.
    pub file: PathBuf,
    /// The digest it has to have, if it was approved by one.
    pub digest: Option<String>,
    pub entrypoint: Option<String>,
    pub dns: Vec<Ipv4Addr>,
    /// Whether it runs without a question.
    pub yes: bool,
}

/// Memory a VM needs beside what a template of `bytes` takes while it loads.
const BESIDE: u64 = 32 << 20;

/// Starts a cell of `image` by `request`, which has what else `run` says: its
/// number, and the reply to it. The image is loaded unless it is there.
pub fn start(
    client: &mut Client,
    image: &Image,
    run: &args::Run,
    request: Run,
) -> Result<(u32, Reply), String> {
    start_with(client, image, run, request, ask::at_terminal, |_, _| Ok(()))
}

/// [`start`], with `ask` to put the question to, and `loaded` to see the
/// image's template when it was loaded for this, before a cell is made of it.
pub fn start_with(
    client: &mut Client,
    image: &Image,
    run: &args::Run,
    request: Run,
    ask: impl FnOnce(&str) -> Result<Option<bool>, String>,
    loaded: impl FnOnce(&mut Client, u32) -> Result<(), String>,
) -> Result<(u32, Reply), String> {
    if client.protocol != VERSION {
        return Err(upgrade(client.protocol));
    }
    let at = |e: String| format!("{}: {e}", image.file.display());
    let allowed = Allowed::new(&client.dir, &client.info, image, run, &request, ask);
    let allowed = allowed.map_err(at)?;
    let Command { argv, env, files } = allowed.command.clone();
    let name = match request.image.is_empty() {
        true => image.file.file_name().unwrap_or_default().to_string_lossy(),
        false => String::from_utf8_lossy(&request.image),
    };
    let request = Request::Run(Run {
        image: name.into_owned().into_bytes(),
        digest: Some(allowed.saved.digest.0),
        argv,
        envp: env,
        files,
        ..request
    });
    let mut reply = client.attempt(&request)?;
    let missing = |r: &Result<_, (Error, String)>| matches!(r, Err((Error::NoImage, _)));
    if missing(&reply) {
        // Whoever else runs it first loads it, and this one waits.
        let _held = audit::locked(&ask::images(&client.dir)?.0)?;
        reply = client.attempt(&request)?;
        if missing(&reply) {
            let template = allowed.load(client).map_err(at)?;
            loaded(client, template)?;
            reply = client.attempt(&request)?;
        }
    }
    let reply = match reply {
        Err((Error::NoMemory, why)) => return Err(why + &super::loaded(client)),
        reply => reply.map_err(|(_, why)| at(why))?,
    };
    match reply.body {
        Body::Cell(cell) => Ok((cell, reply)),
        other => Err(format!("unexpected reply {other:?}")),
    }
}

/// An image the operator let run. The file at its path is not read again for
/// what was read before the question.
pub(super) struct Allowed {
    pub saved: Saved,
    pub command: Command,
    /// Of the VM, in MiB.
    memory: u64,
    /// What its layers came to, if the question needed it.
    made: Option<Made>,
}

impl Allowed {
    pub fn new(
        dir: &Dir,
        vm: &Info,
        image: &Image,
        run: &args::Run,
        request: &Run,
        ask: impl FnOnce(&str) -> Result<Option<bool>, String>,
    ) -> Result<Self, String> {
        let kernel = vm.arch.as_str();
        if kernel != std::env::consts::ARCH {
            return Err(format!(
                "the VM is {kernel} and this host {}: images start on a VM of the host's \
                 architecture",
                std::env::consts::ARCH
            ));
        }
        let saved = Saved::open(&pull::found(dir, &image.file)?, super::host().0)?;
        if image
            .digest
            .as_ref()
            .is_some_and(|d| *d != saved.digest.to_string())
        {
            return Err("it is not the image that was approved".into());
        }
        let bytes = |words: &[String]| -> Vec<Vec<u8>> {
            words.iter().map(|w| w.as_bytes().to_vec()).collect()
        };
        let command = start::command(
            &saved.config.config,
            &Asked {
                entrypoint: image.entrypoint.as_deref().map(str::as_bytes),
                args: &bytes(&run.args),
                env: &bytes(&run.env),
                files: &request.files,
                dns: &image.dns,
            },
        )?;
        let mut this = Self {
            saved,
            command,
            memory: vm.memory_mib.into(),
            made: None,
        };
        let given = ask::given(image, run, &request.placement)?;
        let of = (&*this.saved.digest.to_string(), kernel);
        let question = || {
            let made = this.read(Some(&this.command))?;
            let takes = ask::takes(made.snapshot.len());
            let question = ask::question(image, (&this.saved, &made), kernel, &takes, &given);
            this.made = Some(made);
            Ok(question)
        };
        ask::agreed(dir, of, question, &given, image, ask)?;
        if let Some(note) = this.command.note() {
            screen::warn(&note);
        }
        for &server in &image.dns {
            if let Some(why) = floor::no_dns(vm.floor.as_ref(), &request.placement.egress, server) {
                screen::warn(&format!("--dns {server}: the cell cannot reach it: {why}"));
            }
        }
        Ok(this)
    }

    /// Has its layers read, among whose files `command`, if given, is found.
    fn read(&self, command: Option<&Command>) -> Result<Made, String> {
        let Saved {
            file,
            config,
            layers,
            ..
        } = &self.saved;
        let job = (&layers[..], &config.config, command);
        let made = reader::read(file, job, |bytes| room(bytes, self.memory))?;
        if made.left_out_dev {
            screen::warn("the image's /dev is left out: a cell has the kernel's");
        }
        Ok(made)
    }

    /// The snapshot file of its template, whose layers are read now if the
    /// operator's answer was kept.
    pub fn file(&mut self) -> Result<Vec<u8>, String> {
        let made = self.made.take().map_or_else(|| self.read(None), Ok)?;
        Ok(made.snapshot)
    }

    /// Loads it, and says what that means: its template.
    fn load(mut self, client: &mut Client) -> Result<u32, String> {
        let bytes = self.file()?;
        let (takes, digest) = (size(bytes.len()), self.saved.digest.0);
        let reply = crate::sent(client, bytes, |size, host| Request::LoadImage {
            size,
            host,
            digest,
        })?;
        let Body::Cell(cell) = reply.body else {
            return Err(format!("unexpected reply {:?}", reply.body));
        };
        screen::warn(&format!(
            "the image stays loaded as {cell} ({takes}) and later runs start from it: `rhizo \
             kill {cell}` ends it"
        ));
        Ok(cell)
    }
}

/// Whether a VM of `memory` MiB can take a template of `bytes` at all: the
/// kernel holds the file and the files decoded from it at once (design D8).
pub(super) fn room(bytes: u64, memory: u64) -> Result<(), String> {
    let needed = bytes.saturating_mul(2).saturating_add(BESIDE);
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
        assert!(room(1 << 63, 512).is_err() && room(u64::MAX, 512).is_err());
    }
}
