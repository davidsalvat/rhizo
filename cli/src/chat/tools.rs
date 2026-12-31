//! The tools' cell of `--tools bun` (change `add-chat-tools`, design D2 to
//! D5): a child of the agent's cell, from a warm Bun that every chat of the
//! VM copies, and the channel between the two.

use crate::client::{Client, duration};
use crate::image::{ask, host, name::Name, pull, run, saved::Saved};
use crate::state::Dir;
use crate::unfinished::Unfinished;
use crate::{args, audit, proxy, size};
use rhizo_control::{Body, CellInfo, Grantable, Limits, Placement, TreeInfo};
use rhizo_control::{Request, Run, State, rights};
use std::fs::File;
use std::path::PathBuf;
use std::time::{Duration, Instant};

/// `oven/bun:1.5.0-distroless`. Its warm copy is shared by all chats, so it is
/// this one and no other that a name could stand for.
const IMAGE: &str =
    "oven/bun@sha256:68cb4fac8a13b70a8f4921ef471fef7978959debf5b7381210665a873b354df2";
/// What a pull of it fetches.
const FETCHED: usize = 84 << 20;
const SERVER: &str = include_str!("../../../cells/bun/tools.js");
/// What keeps Bun small: the address space it sets aside for its heap, and
/// memory it would ask for before it needs it.
const ENV: [&str; 4] = [
    "BUN_JSC_markedBlockCageSizeInMB=64",
    "BUN_JSC_structureHeapSizeInKB=8192",
    "MIMALLOC_ARENA_EAGER_COMMIT=0",
    "HOME=/tmp",
];
/// How long Bun may take to be warm: 14 s emulated.
const WARM: Duration = Duration::from_secs(120);

/// The agent's own limits, without what its tools' cell takes of them. A
/// branch keeps an entry, which counts as a socket, for each fork since the
/// last call of a tool.
const AGENT: Limits = Limits {
    memory: 32 << 20,
    cpu_ns: u64::MAX,
    sockets: 8,
    cells: 0,
};
/// The sockets of the tools' cell: its channel, and what a snippet opens
/// within the cell.
const SOCKETS: u32 = 4;
/// Memory the image and the warm Bun take, once in a VM.
const ONCE: u64 = 402 << 20;

/// What a chat's tools' cell gets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Size {
    pub memory: u64,
    /// CPUs, in thousandths.
    pub cpus: u32,
}

/// Without `--tools-memory` and `--tools-cpus`.
pub const SIZE: Size = Size {
    memory: 128 << 20,
    cpus: 1000,
};

/// The VM, as what changes an agent's tools needs it.
pub trait Kernel {
    fn ask(&mut self, request: &Request) -> Result<Body, String>;
}

impl Kernel for Client {
    fn ask(&mut self, request: &Request) -> Result<Body, String> {
        let reply = match request {
            Request::List | Request::Grants(_) => self.list(request),
            _ => self.call(request),
        };
        reply.map(|r| r.body)
    }
}

/// The answer where no question can be put.
pub fn unasked(_: &str) -> Result<Option<bool>, String> {
    Err(
        "Bun has not run here yet: `rhizo chat --llm URL --model NAME --tools bun`, from a \
         terminal, asks to fetch it"
            .into(),
    )
}

/// The limits of an agent with room for `cells` tools' cells of `memory`.
pub fn agent_limits(memory: u64, cells: u32) -> Limits {
    Limits {
        memory: AGENT.memory + memory * u64::from(cells),
        sockets: AGENT.sockets + SOCKETS * cells,
        cells,
        ..AGENT
    }
}

fn lock(dir: &Dir, name: &str) -> Result<File, String> {
    let dir = Dir(dir.0.join(name));
    dir.create()?;
    audit::locked(&dir.0)
}

/// What the warm Bun is listed as: another server is another template.
fn name() -> Vec<u8> {
    let sum = SERVER.bytes().chain(IMAGE.bytes());
    // FNV-1a: it tells versions of `rhizo` apart, not hostile files.
    let sum = sum.fold(0xcbf2_9ce4_8422_2325_u64, |h, b| {
        (h ^ u64::from(b)).wrapping_mul(0x100_0000_01b3)
    });
    format!("chat-tools-{sum:016x}").into_bytes()
}

pub fn cells(kernel: &mut impl Kernel) -> Result<Vec<CellInfo>, String> {
    match kernel.ask(&Request::List)? {
        Body::List(cells) => Ok(cells),
        other => Err(format!("unexpected reply {other:?}")),
    }
}

/// The template of the warm Bun, made if the VM has none. `ask` answers
/// whether the image may be fetched and run, `None` for nobody there.
pub fn template(
    client: &mut Client,
    memory: u64,
    ask: impl FnOnce(&str) -> Result<Option<bool>, String>,
    say: fn(&str),
) -> Result<u32, String> {
    let name = name();
    let find = |client: &mut Client| -> Result<Option<u32>, String> {
        let is = |c: &&CellInfo| c.state == State::Template && c.image == name;
        let found = cells(client)?.iter().find(is).map(|c| c.id);
        if let Some(cell) = found {
            // One that was killed before it did leaves that to the next.
            client.call(&Request::Publish {
                cell,
                attest: false,
            })?;
        }
        Ok(found)
    };
    if let Some(template) = find(client)? {
        return Ok(template);
    }
    let started = Instant::now();
    let dir = client.dir.clone();
    let _held = lock(&dir, "tools-warm")?;
    if let Some(template) = find(client)? {
        return Ok(template);
    }
    room(client, memory)?;
    let image = Name::parse(IMAGE)?;
    // The image for this host, by the digest that its template and the answer
    // to it are kept under: `IMAGE` names all architectures'.
    let digest = |dir: &Dir| -> Result<String, String> {
        let file = pull::found(dir, IMAGE.as_ref())?;
        Ok(Saved::open(&file, host().0)?.digest.to_string())
    };
    let agreed = |digest: String| ask::answer(&dir, &digest, &client.info.arch).is_file();
    if !digest(&dir).is_ok_and(agreed) {
        let question = format!(
            "the tools of a chat run in Bun, in a cell with no network, from an image that has \
             not run here\n  image  {IMAGE}\n  to fetch  {}, once\n  it takes  {} of the VM's \
             memory, once, and {} for each chat",
            size(FETCHED),
            size(ONCE as usize),
            size((AGENT.memory + memory) as usize)
        );
        match ask(&question)? {
            Some(true) => {}
            Some(false) => return Err("not approved: nothing fetched".into()),
            None => {
                return Err(
                    "its image has not run here, and there is no terminal to ask at: \
                            `--yes` lets it be fetched and run"
                        .into(),
                );
            }
        }
        say(&format!("fetching Bun, {}", size(FETCHED)));
        let agent = proxy::direct(&proxy::roots(&proxy::Config::default())?)?;
        pull::pull(&dir, &image, host().0, agent).map_err(|e| format!("{image}: {e}"))?;
    }
    say("loading Bun into the VM");
    let args = args::Run {
        args: vec!["/app/tools.js".into(), "--in-a-cell".into()],
        env: ENV.map(String::from).into(),
        ..args::Run::default()
    };
    let request = Run {
        image: name,
        files: vec![(b"/app/tools.js".to_vec(), SERVER.into())],
        watch: true,
        ..Run::default()
    };
    // Published before a cell is made of it: that cell's program then is in
    // the frames all chats share.
    let digest = digest(&dir)?;
    let loaded = |c: &&CellInfo| c.state == State::Template && c.image == digest.as_bytes();
    if let Some(cell) = cells(client)?.iter().find(loaded).map(|c| c.id) {
        client.call(&Request::Publish {
            cell,
            attest: false,
        })?;
    }
    let from = run::Image {
        file: PathBuf::from(IMAGE),
        ..run::Image::default()
    };
    let server = Unfinished::new(&dir);
    let (id, watch) = server.start(|| {
        let publish = |client: &mut Client, cell| {
            client.call(&Request::Publish {
                cell,
                attest: false,
            })?;
            say("starting Bun");
            Ok(())
        };
        let yes = |_: &str| Ok(Some(true)); // asked above
        let (id, reply) = run::start_with(client, &from, &args, request, yes, publish)?;
        Ok((id, reply.id))
    })?;
    crate::build::until(client, id, watch, None, "warm", Some(Instant::now() + WARM))
        .and_then(|_| client.call(&Request::Freeze(id)))
        .and_then(|_| {
            client.call(&Request::Publish {
                cell: id,
                attest: false,
            })
        })
        .map_err(|e| format!("the chat's tools did not start: {e}"))?;
    server.keep();
    say(&format!(
        "Bun is ready as template {id} after {}: the next chats of this VM share it",
        duration(started.elapsed().as_nanos() as u64)
    ));
    Ok(id)
}

/// Whether the VM has the memory for the warm Bun and one chat, before
/// anything is fetched.
fn room(client: &mut Client, memory: u64) -> Result<(), String> {
    let Body::Stats(stats) = client.call(&Request::Stats)?.body else {
        return Err("no figures from the kernel".into());
    };
    let info = &client.info;
    let cpus = info.cpus;
    fits(
        stats.memory_free,
        u64::from(info.memory_mib) << 20,
        cpus,
        memory,
    )
}

fn fits(free: u64, vm: u64, cpus: u32, memory: u64) -> Result<(), String> {
    let chat = agent_limits(memory, 1).memory;
    if free >= ONCE + chat {
        return Ok(());
    }
    // A chat, a branch of it, and what the fork takes meanwhile.
    let wanted = (vm - free.min(vm)) + ONCE + 2 * chat + memory;
    let wanted = wanted.div_ceil(1 << 20).next_multiple_of(64).max(1024);
    let cpus = match cpus {
        1 => String::new(),
        n => format!(" --cpus {n}"),
    };
    Err(format!(
        "the chat's tools need {} of the VM's memory and {} is free. Nothing was fetched. A chat \
         and a fork of it fit after `rhizo down`, which ends every cell, and `rhizo up \
         --memory {wanted}{cpus}`; `--tools none` needs none of it",
        size((ONCE + chat) as usize),
        size(free as usize)
    ))
}

/// Gives `agent` a tools' cell of `memory` from `template`, and a channel to
/// it numbered `number`.
pub fn give(
    kernel: &mut impl Kernel,
    agent: u32,
    template: u32,
    size: Size,
    number: u64,
) -> Result<(), String> {
    let placement = Placement {
        parent: agent,
        label: b"tools".to_vec(),
        limits: Limits {
            memory: size.memory,
            sockets: SOCKETS,
            ..AGENT
        },
        cpu_max: size.cpus,
        ..Placement::root()
    };
    let made = kernel.ask(&Request::Fork {
        cell: template,
        n: 1,
        placement,
        watch: false,
    })?;
    let tools = one(made)?;
    connect(kernel, agent, tools, number).inspect_err(|_| {
        let _ = kernel.ask(&Request::Kill(tools));
    })
}

fn one(made: Body) -> Result<u32, String> {
    match made {
        Body::Cells(ids) if ids.len() == 1 => Ok(ids[0]),
        other => Err(format!("unexpected reply {other:?}")),
    }
}

/// Gives them a channel, numbered `number` or the next that is free: a copy
/// of an agent keeps the labels of channels it no longer has.
fn connect(kernel: &mut impl Kernel, agent: u32, tools: u32, number: u64) -> Result<(), String> {
    for number in number.. {
        let given = kernel.ask(&Request::Grant {
            to: agent,
            object: Grantable::Channel(tools),
            rights: rights::CHANNEL,
            label: format!("tools-{number}").into_bytes(),
        });
        match given {
            Err(why) if why.ends_with(LABEL_TAKEN) => {}
            other => return other.map(drop),
        }
    }
    Err("no channel number is free".into())
}

/// How the kernel says so.
const LABEL_TAKEN: &str = "has that label taken";

/// Whether the tools of `agent` are in a cell of their own: it is the static
/// agent, with room for children and no module to add.
fn has(agent: &CellInfo) -> bool {
    let room = |t: &TreeInfo| ![0, u32::MAX].contains(&t.limits.cells) && t.modules.is_none();
    agent.image == b"chat" && agent.tree.as_ref().is_some_and(room)
}

/// [`has`], of the cell of this number.
pub fn are_apart(kernel: &mut impl Kernel, agent: u32) -> Result<bool, String> {
    Ok(cells(kernel)?.iter().any(|c| c.id == agent && has(c)))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The figures of design D3, with a VM's own use before it.
    #[test]
    fn too_little_memory_is_said_with_the_line_to_use() {
        const MIB: u64 = 1 << 20;
        assert_eq!(fits(562 * MIB, 640 * MIB, 1, SIZE.memory), Ok(()));
        let why = fits(561 * MIB, 640 * MIB, 4, SIZE.memory).unwrap_err();
        assert!(why.contains("need 562.0 MiB"), "{why}");
        assert!(why.contains("Nothing was fetched"), "{why}");
        assert!(why.contains("`rhizo up --memory 1024 --cpus 4`"), "{why}");
        // Others' cells hold the memory, or the tools are given more.
        let why = fits(100 * MIB, 1024 * MIB, 1, SIZE.memory).unwrap_err();
        assert!(why.contains("`rhizo up --memory 1792`"), "{why}");
    }
}
