//! The tools' cell of `--tools bun` and `--tools python` (change
//! `add-chat-tools`, design D2 to D5 and D10 to D14): a child of the agent's
//! cell, from a warm Bun or Python that every chat of the VM copies, and the
//! channel between the two.
//!
//! What changes an agent's tools holds [`locked`], so that no two of them,
//! in one `rhizo` or in several, are half way at once. One that is killed
//! lets go of it, and the next to join the agent [settles](settle) it.

use crate::client::{Client, duration};
use crate::image::{ask, host, name::Name, pull, run, saved::Saved};
use crate::state::Dir;
use crate::unfinished::Unfinished;
use crate::{args, audit, proxy, screen, size};
use rhizo_control::{Body, Budgets, CellInfo, Error, Grantable, Held, Limits, Placement, TreeInfo};
use rhizo_control::{Request, Run, State, rights};
use std::fs::File;
use std::path::PathBuf;
use std::time::{Duration, Instant};

/// What a chat's tools run (design D14).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Language {
    Bun,
    Python,
}

/// What differs between the languages.
struct Kit {
    /// As people call it, and as `--tools` and the agent's program do.
    name: &'static str,
    word: &'static str,
    /// Of the agent's cell, for the next `rhizo` that gives it tools.
    label: &'static [u8],
    /// Its warm copy is shared by all chats, so it is this one and no other
    /// that a name could stand for.
    image: &'static str,
    /// What a pull of it fetches.
    fetched: usize,
    /// Memory the image and the warm copy take, once in a VM.
    once: u64,
    /// Where the server is, and its text.
    server: (&'static str, &'static str),
    /// The arguments of the image's program.
    args: &'static [&'static str],
    env: &'static [&'static str],
}

const BUN: Kit = Kit {
    name: "Bun",
    word: "bun",
    label: b"chat-bun",
    // `oven/bun:1.5.0-distroless`.
    image: "oven/bun@sha256:68cb4fac8a13b70a8f4921ef471fef7978959debf5b7381210665a873b354df2",
    fetched: 84 << 20,
    once: 402 << 20,
    server: ("/app/tools.js", include_str!("../../../cells/bun/tools.js")),
    args: &["/app/tools.js", "--in-a-cell"],
    // What keeps Bun small: the address space it sets aside for its heap, and
    // memory it would ask for before it needs it.
    env: &[
        "BUN_JSC_markedBlockCageSizeInMB=64",
        "BUN_JSC_structureHeapSizeInKB=8192",
        "MIMALLOC_ARENA_EAGER_COMMIT=0",
        "HOME=/tmp",
    ],
};

const PYTHON: Kit = Kit {
    name: "Python",
    word: "python",
    label: b"chat-python",
    // `gcr.io/distroless/python3-debian13`: Python 3.13.
    image: "gcr.io/distroless/python3-debian13@sha256:\
            d8a7b1a5a8bacc87574b8e37fafaa834f87acfca20ee2cbeddda6f4c8fa4764d",
    fetched: 22 << 20,
    once: 141 << 20,
    server: (
        "/app/tools.py",
        include_str!("../../../cells/python/tools.py"),
    ),
    args: &["-I", "/app/tools.py", "--in-a-cell"],
    env: &["HOME=/tmp"],
};

impl Language {
    const ALL: [Self; 2] = [Self::Bun, Self::Python];

    fn kit(self) -> &'static Kit {
        match self {
            Self::Bun => &BUN,
            Self::Python => &PYTHON,
        }
    }

    /// The one that `--tools` calls `word`.
    pub fn called(word: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|l| l.word() == word)
    }

    pub fn word(self) -> &'static str {
        self.kit().word
    }

    pub fn name(self) -> &'static str {
        self.kit().name
    }

    pub fn label(self) -> &'static [u8] {
        self.kit().label
    }

    /// That of an agent with this label. The first ones had none, and Bun.
    fn of(label: &[u8]) -> Self {
        let is = |l: &Self| l.label() == label;
        Self::ALL.into_iter().find(is).unwrap_or(Self::Bun)
    }
}

/// How long they may take to be warm: Bun 14 s emulated.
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
    /// The template of the warm copy, for a tools' cell of this memory.
    fn warm(&mut self, language: Language, memory: u64) -> Result<u32, String>;
}

impl Kernel for Client {
    fn ask(&mut self, request: &Request) -> Result<Body, String> {
        let reply = match request {
            Request::List | Request::Grants(_) => self.list(request),
            _ => self.call(request),
        };
        reply.map(|r| r.body)
    }

    fn warm(&mut self, language: Language, memory: u64) -> Result<u32, String> {
        let unasked = |_: &str| Err(unasked(language));
        template(self, language, memory, unasked, screen::warn)
    }
}

/// Why it is not fetched where no question can be put.
fn unasked(language: Language) -> String {
    let (name, word) = (language.name(), language.word());
    format!(
        "{name} has not run here yet: `rhizo chat --llm URL --model NAME --tools {word}`, from \
         a terminal, asks to fetch it"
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

/// Held while an agent's tools change in the VM of `dir`.
pub fn locked(dir: &Dir) -> Result<File, String> {
    lock(dir, "tools")
}

fn lock(dir: &Dir, name: &str) -> Result<File, String> {
    let dir = Dir(dir.0.join(name));
    dir.create()?;
    audit::locked(&dir.0)
}

/// What the warm copy is listed as: another server is another template.
fn name(kit: &Kit) -> Vec<u8> {
    let sum = kit.server.1.bytes().chain(kit.image.bytes());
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

/// The template of the warm copy, made if the VM has none. `ask` answers
/// whether the image may be fetched and run, `None` for nobody there.
pub fn template(
    client: &mut Client,
    language: Language,
    memory: u64,
    ask: impl FnOnce(&str) -> Result<Option<bool>, String>,
    say: fn(&str),
) -> Result<u32, String> {
    let kit = language.kit();
    let name = name(kit);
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
    room(client, language, memory)?;
    let image = Name::parse(kit.image)?;
    // The image for this host, by the digest that its template and the answer
    // to it are kept under: the name is of all architectures'.
    let digest = |dir: &Dir| -> Result<String, String> {
        let file = pull::found(dir, kit.image.as_ref())?;
        Ok(Saved::open(&file, host().0)?.digest.to_string())
    };
    let agreed = |digest: String| ask::answer(&dir, &digest, &client.info.arch).is_file();
    if !digest(&dir).is_ok_and(agreed) {
        let question = format!(
            "the tools of a chat run in {}, in a cell with no network, from an image that has \
             not run here\n  image  {}\n  to fetch  {}, once\n  it takes  {} of the VM's \
             memory, once, and {} for each chat",
            kit.name,
            kit.image,
            size(kit.fetched),
            size(kit.once as usize),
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
        say(&format!("fetching {}, {}", kit.name, size(kit.fetched)));
        let agent = proxy::direct(&proxy::roots(&proxy::Config::default())?)?;
        pull::pull(&dir, &image, host().0, agent).map_err(|e| format!("{image}: {e}"))?;
    }
    say(&format!("loading {} into the VM", kit.name));
    let args = args::Run {
        args: kit.args.iter().map(|a| a.to_string()).collect(),
        env: kit.env.iter().map(|e| e.to_string()).collect(),
        ..args::Run::default()
    };
    let request = Run {
        image: name,
        files: vec![(kit.server.0.into(), kit.server.1.into())],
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
        file: PathBuf::from(kit.image),
        ..run::Image::default()
    };
    let server = Unfinished::new(&dir);
    let (id, watch) = server.start(|| {
        let publish = |client: &mut Client, cell| {
            client.call(&Request::Publish {
                cell,
                attest: false,
            })?;
            say(&format!("starting {}", kit.name));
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
        "{} is ready as template {id} after {}: the next chats of this VM share it",
        kit.name,
        duration(started.elapsed().as_nanos() as u64)
    ));
    Ok(id)
}

/// Whether the VM has the memory for the warm copy and one chat, before
/// anything is fetched.
fn room(client: &mut Client, language: Language, memory: u64) -> Result<(), String> {
    let Body::Stats(stats) = client.call(&Request::Stats)?.body else {
        return Err("no figures from the kernel".into());
    };
    let info = &client.info;
    let cpus = info.cpus;
    fits(
        stats.memory_free,
        u64::from(info.memory_mib) << 20,
        cpus,
        (language.kit().once, memory),
    )
}

fn fits(free: u64, vm: u64, cpus: u32, (once, memory): (u64, u64)) -> Result<(), String> {
    let chat = agent_limits(memory, 1).memory;
    if free >= once + chat {
        return Ok(());
    }
    // A chat, a branch of it, and what the fork takes meanwhile.
    let wanted = (vm - free.min(vm)) + once + 2 * chat + memory;
    let wanted = wanted.div_ceil(1 << 20).next_multiple_of(64).max(1024);
    let cpus = match cpus {
        1 => String::new(),
        n => format!(" --cpus {n}"),
    };
    Err(format!(
        "the chat's tools need {} of the VM's memory and {} is free. Nothing was fetched. A chat \
         and a fork of it fit after `rhizo down`, which ends every cell, and `rhizo up \
         --memory {wanted}{cpus}`; `--tools none` needs none of it",
        size((once + chat) as usize),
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

/// An agent and its tools as the kernel has them.
#[derive(Debug, PartialEq, Eq)]
struct Found {
    language: Language,
    limits: Limits,
    /// What a tools' cell of its takes.
    memory: u64,
    /// The number of its newest channel, 0 for none.
    number: u64,
    /// Its tools' cells, and whether it shares a channel with each.
    tools: Vec<(u32, bool)>,
}

impl Found {
    fn own(&self) -> Option<u32> {
        self.tools.iter().find(|(_, shares)| *shares).map(|t| t.0)
    }
}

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

/// The tools' cell of `agent`, if it has one.
pub fn own(kernel: &mut impl Kernel, agent: u32) -> Result<Option<u32>, String> {
    Ok(look(kernel, agent)?.and_then(|found| found.own()))
}

/// What there is of `agent` and its tools, if they [are apart](are_apart).
fn look(kernel: &mut impl Kernel, agent: u32) -> Result<Option<Found>, String> {
    let cells = cells(kernel)?;
    let found = cells.iter().find(|c| c.id == agent && has(c));
    let Some(tree) = found.and_then(|c| c.tree.as_ref()) else {
        return Ok(None);
    };
    let room = tree.limits.cells;
    let children = cells.iter().filter(|c| {
        let lives = matches!(c.state, State::Running | State::Suspended { .. });
        lives && c.tree.as_ref().is_some_and(|t| t.parent == agent)
    });
    let mut ends = |cell| -> Result<Vec<(u32, u64)>, String> {
        let Body::Grants(rows) = kernel.ask(&Request::Grants(cell))? else {
            return Err("unexpected reply to `grants`".into());
        };
        let rows = rows.into_iter().filter(|g| g.holder == cell);
        let end = rows.filter_map(|g| {
            let Held::Endpoint(end) = g.object else {
                return None;
            };
            let number = std::str::from_utf8(&g.label).ok()?.strip_prefix("tools-")?;
            Some((end, number.parse().ok()?))
        });
        Ok(end.collect())
    };
    let own = ends(agent)?;
    let tools = children.map(|c| {
        let theirs = ends(c.id)?;
        let shares = |(end, _): &(u32, u64)| own.iter().any(|(e, _)| e ^ 1 == *end);
        Ok((c.id, theirs.iter().any(shares)))
    });
    Ok(Some(Found {
        language: Language::of(&tree.label),
        limits: tree.limits,
        memory: (tree.limits.memory.saturating_sub(AGENT.memory)) / u64::from(room),
        number: own.iter().map(|(_, n)| *n).max().unwrap_or(0),
        tools: tools.collect::<Result<_, String>>()?,
    }))
}

fn set_limits(kernel: &mut impl Kernel, cell: u32, limits: Limits) -> Result<(), String> {
    kernel
        .ask(&Request::Limits {
            cell,
            limits,
            budgets: Budgets::NONE,
        })
        .map(drop)
}

/// Puts right what a `rhizo` that was killed left of `agent`'s tools (design
/// D4): one tools' cell, which shares a channel with it, and a new chat's
/// limits. A new cell, of `cpus`, comes with a channel numbered above `used`.
pub fn settle(kernel: &mut impl Kernel, agent: u32, cpus: u32, used: u64) -> Result<(), String> {
    let Some(found) = look(kernel, agent)? else {
        return Ok(());
    };
    let own = found.own();
    for &(cell, _) in found.tools.iter().filter(|(id, _)| Some(*id) != own) {
        kernel.ask(&Request::Kill(cell))?;
    }
    let limits = agent_limits(found.memory, 1);
    if found.limits != limits {
        set_limits(kernel, agent, limits)?;
    }
    if own.is_none() {
        let memory = found.memory;
        let template = kernel.warm(found.language, memory)?;
        let size = Size { memory, cpus };
        give(kernel, agent, template, size, found.number.max(used) + 1)?;
    }
    Ok(())
}

/// Ends the tools' cell of `agent` that it gave up on channel `number`, and
/// gives it another; nothing if somebody did since.
pub fn renew(kernel: &mut impl Kernel, agent: u32, cpus: u32, number: u64) -> Result<(), String> {
    match look(kernel, agent)? {
        Some(found) if found.number <= number => {
            for (cell, _) in found.tools {
                kernel.ask(&Request::Kill(cell))?;
            }
            settle(kernel, agent, cpus, number)
        }
        _ => Ok(()),
    }
}

/// Gives `agent`, a branch heard on `client`, a new tools' cell as [`renew`]
/// does, while no other `rhizo` changes its tools.
pub fn replace(client: &mut Client, agent: u32, cpus: u32, number: u64) -> Result<(), String> {
    let _held = locked(&client.dir)?;
    renew(client, agent, cpus, number)
        .map_err(|why| format!("cannot give it a new tools' cell: {why}"))
}

/// Makes `k` branches of `agent`, each with a copy of its tools' cell, in the
/// order of design D4. If a step is refused nothing of it stays.
pub fn fork(kernel: &mut impl Kernel, agent: u32, k: u32) -> Result<Vec<u32>, String> {
    let found = look(kernel, agent)?.ok_or("its tools are gone")?;
    let tools = found.own().ok_or("its tools' cell is gone")?;
    let made = match kernel.ask(&Request::fork(agent, k))? {
        Body::Cells(made) => made,
        other => return Err(format!("unexpected reply {other:?}")),
    };
    // Each in turn: the first agent never has room for more than one more.
    let mut copy = || -> Result<(), String> {
        set_limits(kernel, agent, agent_limits(found.memory, 2)).map_err(|why| {
            // It is refused so for want of memory alone.
            match why.starts_with(Error::Invalid.as_str()) {
                true => format!("{}: for the copy of its tools", Error::NoMemory.as_str()),
                false => why,
            }
        })?;
        for &to in &made {
            let copy = one(kernel.ask(&Request::fork(tools, 1))?)?;
            let cell = copy;
            kernel.ask(&Request::Reparent { cell, to, cpus: 0 })?;
            connect(kernel, to, copy, found.number + 1)?;
        }
        set_limits(kernel, agent, found.limits)
    };
    let Err(why) = copy() else {
        return Ok(made);
    };
    for &branch in &made {
        let _ = kernel.ask(&Request::KillTree(branch));
        // And it is not listed as ended.
        let _ = kernel.ask(&Request::Kill(branch));
    }
    let undone = settle(kernel, agent, SIZE.cpus, found.number);
    Err(match undone {
        Ok(()) => why,
        Err(undone) => format!("{why}; and undoing it: {undone}"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chat::session::{Event, Heard, RENEWALS};
    use crate::proxy::tests::temp;
    use rhizo_control::{GrantInfo, cell::Modules};
    use std::sync::{Arc, Mutex};

    /// The template of a language's warm copy.
    fn warm(language: Language) -> u32 {
        1 + Language::ALL.iter().position(|l| *l == language).unwrap() as u32
    }

    /// `check` of a VM with an agent of each language and its tools.
    fn each(check: impl Fn(Vm, u32)) {
        for language in Language::ALL {
            let (vm, agent) = Vm::new(language);
            check(vm, agent);
        }
    }

    /// The cells of a VM, as far as chats with tools need them.
    #[derive(Debug, Clone, Default)]
    struct Vm {
        cells: Vec<CellInfo>,
        grants: Vec<GrantInfo>,
        next: u32,
        /// Labels each cell has had: a copy keeps its source's.
        labels: Vec<(u32, Vec<u8>)>,
        /// Requests that change something yet to come before `then`.
        left: Option<u32>,
        /// The next one alone is refused, or it and all after it: `rhizo` is
        /// killed.
        killed: bool,
        /// There is no memory to raise a limit.
        full: bool,
    }

    impl Vm {
        /// With an agent and its tools.
        fn new(language: Language) -> (Self, u32) {
            let mut vm = Vm {
                next: 10,
                ..Vm::default()
            };
            for l in Language::ALL {
                vm.cell(warm(l), &name(l.kit()), State::Template, Placement::root());
            }
            let limits = agent_limits(SIZE.memory, 1);
            let agent = vm.made(
                b"chat",
                Placement {
                    limits,
                    label: language.label().into(),
                    ..Placement::root()
                },
            );
            give(&mut vm, agent, warm(language), SIZE, 1).unwrap();
            (vm, agent)
        }

        fn cell(&mut self, id: u32, image: &[u8], state: State, p: Placement) {
            self.cells.push(CellInfo {
                id,
                image: image.to_vec(),
                state,
                tree: Some(TreeInfo {
                    parent: p.parent,
                    root: 0,
                    label: p.label,
                    limits: p.limits,
                    egress: p.egress,
                    module: false,
                    modules: None,
                }),
            });
        }

        fn made(&mut self, image: &[u8], p: Placement) -> u32 {
            let id = self.next;
            self.next += 1;
            self.cell(id, image, State::Running, p);
            id
        }

        fn tree(&mut self, id: u32) -> &mut TreeInfo {
            let cell = self.cells.iter_mut().find(|c| c.id == id).unwrap();
            cell.tree.as_mut().unwrap()
        }

        fn kill(&mut self, id: u32) {
            self.cells.retain(|c| c.id != id);
            self.grants.retain(|g| g.holder != id);
            let under = |c: &CellInfo| c.tree.as_ref().is_some_and(|t| t.parent == id);
            while let Some(child) = self.cells.iter().find(|c| under(c)).map(|c| c.id) {
                self.kill(child);
            }
        }

        /// Whether `parent` has room for one more child of `limits`.
        fn room(&mut self, parent: u32, limits: Limits) -> bool {
            let all = self.tree(parent).limits;
            let under = self.cells.iter().filter_map(|c| c.tree.as_ref());
            let under: Vec<_> = under.filter(|t| t.parent == parent).collect();
            let taken: u64 = under.iter().map(|t| t.limits.memory).sum();
            under.len() < all.cells as usize && taken + limits.memory <= all.memory
        }

        /// Asserts that `agent` is as a new chat's, with one tools' cell, of
        /// its language.
        fn whole(&mut self, agent: u32) {
            assert_eq!(self.tree(agent).limits, agent_limits(SIZE.memory, 1));
            let found = look(self, agent).unwrap().unwrap();
            let own = found.own().unwrap();
            assert_eq!(found.tools, [(own, true)], "{self:?}");
            let label = self.tree(agent).label.clone();
            let image = &self.cells.iter().find(|c| c.id == own).unwrap().image;
            assert_eq!(*image, name(Language::of(&label).kit()));
        }
    }

    impl Kernel for Vm {
        fn ask(&mut self, request: &Request) -> Result<Body, String> {
            match request {
                Request::List if !(self.killed && self.left == Some(0)) => {
                    return Ok(Body::List(self.cells.clone()));
                }
                Request::Grants(cell) if !(self.killed && self.left == Some(0)) => {
                    let of = self.grants.iter().filter(|g| g.holder == *cell);
                    return Ok(Body::Grants(of.cloned().collect()));
                }
                _ => {}
            }
            match &mut self.left {
                Some(0) if self.killed => return Err("killed".into()),
                Some(0) => {
                    self.left = None;
                    return Err(Error::NoMemory.as_str().into());
                }
                Some(left) => *left -= 1,
                None => {}
            }
            match request.clone() {
                Request::Fork {
                    cell, n, placement, ..
                } => {
                    let from = self.cells.iter().find(|c| c.id == cell).unwrap().clone();
                    let tree = from.tree.unwrap();
                    let placement = match from.state {
                        State::Template => placement,
                        _ => Placement {
                            parent: tree.parent,
                            label: tree.label,
                            limits: tree.limits,
                            ..Placement::root()
                        },
                    };
                    let mut made = Vec::new();
                    for _ in 0..n {
                        let parent = placement.parent;
                        if parent != 0 && !self.room(parent, placement.limits) {
                            return Err("no room under the parent".into());
                        }
                        let id = self.made(&from.image, placement.clone());
                        let had = self.labels.iter().filter(|(of, _)| *of == cell);
                        let had: Vec<_> = had.map(|(_, l)| (id, l.clone())).collect();
                        self.labels.extend(had);
                        made.push(id);
                    }
                    Ok(Body::Cells(made))
                }
                Request::Limits { cell, limits, .. } => {
                    if self.full && limits.memory > self.tree(cell).limits.memory {
                        return Err(format!("{}: the budget", Error::Invalid.as_str()));
                    }
                    self.tree(cell).limits = limits;
                    Ok(Body::None)
                }
                Request::Reparent { cell, to, .. } => {
                    let limits = self.tree(cell).limits;
                    assert!(self.room(to, limits), "no room under {to}");
                    self.tree(cell).parent = to;
                    Ok(Body::None)
                }
                Request::Grant {
                    to,
                    object: Grantable::Channel(other),
                    rights,
                    label,
                } => {
                    if self.labels.contains(&(to, label.clone())) {
                        return Err("the holder has that label taken".into());
                    }
                    self.labels.push((to, label.clone()));
                    let end = self.next * 2;
                    self.next += 1;
                    for (holder, end) in [(to, end), (other, end + 1)] {
                        self.grants.push(GrantInfo {
                            id: end + 100,
                            holder,
                            object: Held::Endpoint(end),
                            rights,
                            label: label.clone(),
                            grantor: 0,
                            parent: None,
                        });
                    }
                    Ok(Body::None)
                }
                Request::Kill(id) | Request::KillTree(id) => {
                    self.kill(id);
                    Ok(Body::None)
                }
                other => panic!("{other:?}"),
            }
        }

        fn warm(&mut self, language: Language, _: u64) -> Result<u32, String> {
            Ok(warm(language))
        }
    }

    /// The cells and limits, without the order.
    fn all(vm: &Vm) -> Vec<(u32, u32, Limits)> {
        let tree = |c: &CellInfo| (c.id, c.tree.as_ref().unwrap().clone());
        let mut all: Vec<_> = vm.cells.iter().map(tree).collect();
        all.sort_by_key(|(id, _)| *id);
        all.into_iter()
            .map(|(id, t)| (id, t.parent, t.limits))
            .collect()
    }

    #[test]
    fn each_branch_has_its_own_tools() {
        each(|mut vm, agent| {
            let made = fork(&mut vm, agent, 3).unwrap();
            assert_eq!(made.len(), 3);
            for branch in made.iter().chain([&agent]) {
                vm.whole(*branch);
            }
            let number = |vm: &mut Vm, agent| look(vm, agent).unwrap().unwrap().number;
            assert_eq!([number(&mut vm, agent), number(&mut vm, made[0])], [1, 2]);
            // A branch of a branch: never a number its agent has used.
            let again = fork(&mut vm, made[0], 1).unwrap();
            assert_eq!(number(&mut vm, again[0]), 3);
            // Settling what is whole changes nothing.
            let before = all(&vm);
            settle(&mut vm, agent, 1000, 0).unwrap();
            assert_eq!(all(&vm), before);
        });
    }

    /// A branch that plain `rhizo fork` made has no tools until a chat joins it.
    #[test]
    fn a_branch_without_tools_gets_them() {
        each(|mut vm, agent| {
            let branch = one(vm.ask(&Request::fork(agent, 1)).unwrap()).unwrap();
            settle(&mut vm, branch, 1000, 0).unwrap();
            vm.whole(branch);
            assert_eq!(look(&mut vm, branch).unwrap().unwrap().number, 2);
        });
    }

    /// Two branches take 9 requests: whichever is refused, nothing of the
    /// fork stays.
    #[test]
    fn a_fork_refused_leaves_nothing() {
        each(|whole, agent| {
            for left in 0..9 {
                let mut vm = whole.clone();
                vm.left = Some(left);
                let why = fork(&mut vm, agent, 2).unwrap_err();
                assert!(why.starts_with(Error::NoMemory.as_str()), "{left}: {why}");
                assert_eq!(all(&vm), all(&whole), "request {left} refused");
                vm.whole(agent);
            }
            let mut vm = whole;
            vm.left = Some(9);
            assert!(fork(&mut vm, agent, 2).is_ok(), "it takes 9 requests");
        });
    }

    /// The kernel has other words when it cannot set the memory aside for the
    /// copy of the tools: they are said as those for the agent's.
    #[test]
    fn a_fork_without_memory_for_the_tools_says_so() {
        each(|whole, agent| {
            let mut vm = whole.clone();
            vm.full = true;
            let why = fork(&mut vm, agent, 1).unwrap_err();
            assert!(why.starts_with(Error::NoMemory.as_str()), "{why}");
            assert_eq!(all(&vm), all(&whole));
        });
    }

    /// `rhizo` is killed after each request of a fork, and another one joins
    /// each agent that is left.
    #[test]
    fn a_fork_cut_short_is_settled() {
        each(|whole, agent| {
            for left in 0..9 {
                let mut vm = whole.clone();
                (vm.left, vm.killed) = (Some(left), true);
                assert!(fork(&mut vm, agent, 2).is_err());
                (vm.left, vm.killed) = (None, false);
                let own = look(&mut vm, agent).unwrap().unwrap().own();
                let agents = vm.cells.iter().filter(|c| c.image == b"chat");
                let agents: Vec<_> = agents.map(|c| c.id).collect();
                for &a in &agents {
                    settle(&mut vm, a, 1000, 0).unwrap();
                }
                for &a in &agents {
                    vm.whole(a);
                }
                let after = look(&mut vm, agent).unwrap().unwrap().own();
                assert_eq!(after, own, "the first one keeps its tools");
                // Nothing beside the agents, their tools and the templates.
                assert_eq!(vm.cells.len(), 2 + 2 * agents.len(), "killed after {left}");
            }
        });
    }

    /// Another `rhizo`, or `rhizo web`, joins the agent while one forks it.
    #[test]
    fn who_settles_waits_for_a_fork() {
        struct Slow(Arc<Mutex<Vm>>);
        impl Kernel for Slow {
            fn ask(&mut self, request: &Request) -> Result<Body, String> {
                std::thread::sleep(Duration::from_millis(5));
                self.0.lock().unwrap().ask(request)
            }
            fn warm(&mut self, language: Language, memory: u64) -> Result<u32, String> {
                self.0.lock().unwrap().warm(language, memory)
            }
        }
        let (vm, agent) = Vm::new(Language::Python);
        let vm = Arc::new(Mutex::new(vm));
        let dir = Dir(temp("chat-tools"));
        let held = locked(&dir).unwrap();
        std::thread::scope(|s| {
            let other = s.spawn(|| {
                let _held = locked(&dir).unwrap();
                settle(&mut Slow(Arc::clone(&vm)), agent, 1000, 0)
            });
            let made = fork(&mut Slow(Arc::clone(&vm)), agent, 2).unwrap();
            drop(held);
            other.join().unwrap().unwrap();
            for a in made.into_iter().chain([agent]) {
                vm.lock().unwrap().whole(a);
            }
        });
    }

    #[test]
    fn a_lost_cell_is_replaced_once() {
        each(|mut vm, agent| {
            let first = look(&mut vm, agent).unwrap().unwrap().own();
            renew(&mut vm, agent, 1000, 1).unwrap();
            vm.whole(agent);
            let found = look(&mut vm, agent).unwrap().unwrap();
            assert_eq!(found.number, 2);
            assert_ne!(found.own(), first);
            // A second `rhizo` heard it too.
            renew(&mut vm, agent, 1000, 1).unwrap();
            assert_eq!(look(&mut vm, agent).unwrap().unwrap(), found);
            // The kernel forgot the channels of a copy: the agent's number counts.
            vm.grants.clear();
            renew(&mut vm, agent, 1000, 7).unwrap();
            assert_eq!(look(&mut vm, agent).unwrap().unwrap().number, 8);
        });
    }

    /// An agent that says without pause that its tools are lost gets so many
    /// cells for a message, then a line that says so, and more for the next.
    #[test]
    fn cells_are_not_replaced_without_end() {
        let (mut vm, agent) = Vm::new(Language::Python);
        let mut heard = Heard::default();
        for message in 0..2 {
            heard.ask(agent, Instant::now());
            let before = vm.next;
            let mut said = 0;
            for number in 1..100 {
                let data = format!("\x1etools lost {}\n", message * 100 + number).into();
                let output = rhizo_control::Message::Output { cell: agent, data };
                heard.hear(output, Instant::now()).unwrap();
                for event in std::mem::take(&mut heard.events) {
                    match event {
                        Event::Lost { cell, channel } => {
                            renew(&mut vm, cell, 1000, channel).unwrap();
                        }
                        Event::Said { text, .. } if text.contains("next message") => said += 1,
                        other => panic!("{other:?}"),
                    }
                }
            }
            // Each is a cell and a channel, which the double numbers alike.
            assert_eq!((vm.next - before, said), (2 * RENEWALS, 1));
            vm.whole(agent);
        }
    }

    #[test]
    fn other_agents_have_no_tools_cell() {
        let (mut vm, agent) = Vm::new(Language::Python);
        assert_eq!(are_apart(&mut vm, agent), Ok(true));
        vm.tree(agent).modules = Some(Box::new(Modules::default()));
        assert_eq!(
            are_apart(&mut vm, agent),
            Ok(false),
            "its Python is a module"
        );
        vm.tree(agent).modules = None;
        vm.tree(agent).limits.cells = 0;
        assert_eq!(are_apart(&mut vm, agent), Ok(false), "without tools");
        assert_eq!(are_apart(&mut vm, 99), Ok(false));
    }

    /// The figures of design D3, with a VM's own use before it.
    #[test]
    fn too_little_memory_is_said_with_the_line_to_use() {
        const MIB: u64 = 1 << 20;
        let [bun, python] = Language::ALL.map(|l| (l.kit().once, SIZE.memory));
        assert_eq!(fits(562 * MIB, 640 * MIB, 1, bun), Ok(()));
        let why = fits(561 * MIB, 640 * MIB, 4, bun).unwrap_err();
        assert!(why.contains("need 562.0 MiB"), "{why}");
        assert!(why.contains("Nothing was fetched"), "{why}");
        assert!(why.contains("`rhizo up --memory 1024 --cpus 4`"), "{why}");
        // Others' cells hold the memory, or the tools are given more.
        let why = fits(100 * MIB, 1024 * MIB, 1, bun).unwrap_err();
        assert!(why.contains("`rhizo up --memory 1792`"), "{why}");
        // Python takes less.
        assert_eq!(fits(301 * MIB, 640 * MIB, 1, python), Ok(()));
        let why = fits(300 * MIB, 640 * MIB, 1, python).unwrap_err();
        assert!(why.contains("need 301.0 MiB"), "{why}");
    }
}
