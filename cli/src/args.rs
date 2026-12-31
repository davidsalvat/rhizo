//! The command line of `rhizo`.

use crate::chat::tools;
use crate::tree::{Place, cpu_max};
use std::path::PathBuf;
use std::time::Duration;
use xtask::arch::Arch;
use xtask::vmm::Accel;

pub const USAGE: &str = "\
Usage: rhizo [--state DIR] <command> [options]

Commands:
  up [options]               Boot a Rhizo VM with the control kernel
      --vmm <name>           qemu (default: qemu-microvm on x86_64, qemu-virt
                             on AArch64), qemu-q35, firecracker,
                             cloud-hypervisor
      --arch <a>             aarch64 or x86_64 (default: the host's)
      --memory <MiB>         Memory of the VM (default 256)
      --cpus <n>             Virtual CPUs (default 1)
      --accel <auto|kvm|tcg> QEMU acceleration (default auto)
      --kernel <path>        A control kernel already built (default: build
                             it with `cargo xtask`)
      --accelerator <spec>   Register an accelerator the VM's broker serves,
                             which `run --accel` gives cells handles on
                             (protocol 6): fake (the deterministic engine)
      --store <file>         The file that holds the VM's volumes, made if
                             missing; one VM uses it at a time. What a cell
                             made durable in a volume outlives the VM
                             (protocol 16)
      --store-size <size>    A new store's size (default 16G, which takes
                             room only as volumes fill); one that is there is
                             made longer, never shorter
      --pin                  Each vCPU on a host core of its own, for
                             exclusive CPU sets
      --production           Refuse a host unfit for tenants that do not
                             trust each other (open CPU vulnerabilities,
                             shared hyperthreads, merged pages, swap)
                             instead of warning, and exclusive CPU sets
                             without --pin
      --clear-buffers        Clear the CPU's internal buffers before every
                             return to a cell, on a CPU that leaks them and
                             whose clearing the hypervisor hides. For the
                             whole VM. Nothing there can confirm that it has
                             an effect, and it makes a bare system call 4 to
                             5 times slower on the AMD CPUs measured (about
                             0.2 us more), a CPython program 7 to 12%.
                             Without effect on other CPUs
      --unlimited            Let a cell without a memory limit take all the
                             memory. By default it is refused more once it
                             holds 75% of what was free for it, so that other
                             cells still start; `run --mem` gives a cell
                             memory of its own

      The deny floor no egress policy reaches holds the host's own addresses,
      private networks (10/8, 172.16/12, 192.168/16, 100.64/10), loopback,
      link-local 169.254/16, 0/8 and 240/4 (behind NAT, a host does not know
      its public address: add it with --deny). These change it:
      --model <host:port>    The model endpoint, carved out of the floor:
                             every cell whose policy allows it gets there,
                             those with egress `full` too (and what
                             `--egress model` names). `run --llm` is the
                             narrow way: it opens the endpoint for that
                             cell alone
      --deny <cidr>          More addresses in the floor (A.B.C.D/N)
      --allow <rule>         Carve an endpoint or a range out of the floor:
                             PROTO:CIDR:PORTS (tcp:192.168.1.5:5432,
                             any:10.8.0.0/16:0-65535); a range opens neither
                             the host's own addresses nor what --deny holds
      --allow-host-port <p>  One more host port carved out of the floor
      --index <host:port>    The package proxy (`rhizo proxy --listen`),
                             carved out of the floor for builders only
  run <template> [options] [-- args...]
                             Start a cell and show its output until it ends
      --detach               Print its identifier and return at once
      --file <path>=<value>  A file the cell starts with (@<host file> for
                             a file's contents)
      --env <name>=<value>   An environment variable
                             Templates: python-agent (see below), python
                             (CPython with its standard library; args go to
                             python3), or any program the kernel holds
                             (hello, idle, ...)
                             Placement (protocol 4):
      --parent <id>          Place it under this cell (default: a root)
      --label <name>         Its label ([A-Za-z0-9._-], at most 64 bytes)
      --egress <policy>      none (default), model, full, or rules
                             PROTO:CIDR:PORTS (tcp:140.82.112.0/20:443),
                             several joined by commas
      --ceiling <policy>     Its exposure ceiling (default: its egress)
      --mem <size>           Memory limit (256M, 2G), set aside for the cell.
                             Without it nothing is: several cells without a
                             limit can leave too little for a new one or for
                             each other. Give it to cells you do not trust
      --cpu-time <time>      CPU time limit (90s, 500ms)
      --sockets <n>          Socket limit
      --cells <n>            Descendant limit (its children need one)
      --on-parent-end <p>    cascade (default) or promote
      --cpus <set>           An exclusive CPU set, roots only (2-3,5)
      --cpu-weight <n>       CPU weight among its siblings (1 to 10000)
      --cpu-max <cpus>       CPU cap of its subtree (1.5)
      --llm <url>            The model endpoint `--egress model` names,
                             opened in the deny floor for this cell and
                             those below it whose policy names it too;
                             `gate`: the way of an agent of `chat`, `web` or
                             `run python-agent`, saved and loaded again
      --net-rate <rate>      Network budget through the card, bytes per
                             second each way (256K, 10M; none), shared
                             with its children that have none of their own
      --net-conns <n>        TCP connections through the card at once
      --deadline <time>      Live time before --on-deadline acts on its
                             subtree (90s, 10m)
      --on-deadline <a>      suspend (default) or kill
                             An accelerator handle (protocol 6):
      --accel <name>:<r,..>  On accelerator <name> with rights infer,
                             compute, stats, as /run/rhizo/accel/<label>
      --accel-label <name>   Its label (default chat)
      --accel-mem <size>     Device memory it reserves (default 256M); on a
                             hosted model, the text its sessions may hold:
                             a turn past it fails with EDQUOT
      --accel-time <pct>     Share of device time (default 100%)
      --accel-sessions <n>   Sessions open at once (default 4)
      --accel-kv <size>      Memory of the cell its sessions' KV may take
                             in its snapshots, so that a resume prefills
                             nothing again (default 0)
      --volume <name>:<path>[:rw]
                             Volume <name> as directory <path>, to read, or
                             to write too with :rw. Repeated, several
                             (protocol 16)
      --modules <file>       Its module policy (TOML: [budget], approver,
                             [[allow]] entries), with a kernel endpoint to
                             add modules on, before it first runs
                             (protocol 6)
      --builder              A builder cell: a root whose egress is the
                             package proxy `up --index` named, which no
                             other cell reaches (protocol 6)
      --cpu-profile <name>   What it may learn of the CPU: host (default,
                             everything the host has) or baseline (the
                             host's features within a fixed baseline, so
                             its snapshots resume on other machines);
                             kept by its copies and snapshots (protocol 6)
      --publish [<address>:]<port>:<cell port>
                             A port of this host for a port of the cell
                             (8080:80), until the cell ends (protocol 15;
                             the VM needs a vsock). The address is 127.0.0.2
                             if not given: http://127.0.0.2:8080, not
                             localhost, whose cookies the cell's pages would
                             read. Any program and any web page of this
                             machine can connect to it, and what the cell
                             answers leaves it whatever its egress policy.
                             For a browser on Windows with rhizo in WSL:
                             127.0.0.1:8080:80
      --publish-beyond-this-host
                             Lets --publish take an address other machines
                             reach (0.0.0.0:8080:80): nothing encrypts or
                             authenticates what they send
  create [--group <name>] <file> [<code> | --check]
                             Make a cell from its sheet, a TOML file that
                             says all it gets: name, program or image (a
                             file, or a name `image pull` fetched), args,
                             memory, cpus, cpu-time, sockets, network, ends
                             (when it is ended, by time running) and [[file]]
                             tables (from, at). What it leaves out is closed or low:
                             no network, 128M, one CPU, ten minutes of CPU
                             time, one day. [[skill]] tables (name: csv, json,
                             report or text; from: a folder of yours) go to
                             /skills in the cell. It shows all that and asks;
                             without a terminal it needs the code that
                             --check, which makes nothing, prints. In a
                             group, what its rules allow is not asked
  test <sheet> <checks>      Run a sheet's program as a TOML file of checks
                             says, each in a cell of its own without network,
                             and compare: [[check]] tables (name, args, input,
                             exit, prints: all of it, within: 30s) and [[data]]
                             tables (at, holds), made up, in the place of the
                             sheet's files, which are not read, but for the
                             program's own, named in `uses`
  write <sheet> <checks> --llm <url> --model <name>
                             Have an agent write the checks, unless they are
                             there, and another the program: the sheet's file
                             that is not beside it yet. It is kept once it
                             passes them, in three tries. Neither agent gets
                             what your files hold
  group start <file> [<code> | --check]
                             Start a group from its rules, a TOML file with
                             what its cells may have in all (memory, cpus,
                             cpu-time, sockets, cells, network) and each
                             (each-memory and so on), and which programs,
                             images and skills. The kernel holds the totals,
                             set aside whole
  group stop <name>          End a group and all its cells
  run --image <file|name> [options] [-- args...]
                             Start a cell of a container image: one that
                             `image pull` fetched, by its name, or one saved
                             in a file (`docker save`, or an OCI layout in a
                             tar archive). A file is as trusted as where it is
                             from: nothing in it says who made it. Args go
                             in place of the image's CMD. The program runs
                             alone, as user 0, with no USER, EXPOSE, VOLUME
                             or HEALTHCHECK of the image kept; the options
                             are `run`'s, but not --builder. The first run
                             leaves the image loaded, where `ps` shows it,
                             and later ones start from it: it takes its size
                             of the VM's memory once, beside what --mem lets
                             each cell use, until `kill` ends it
      --entrypoint <program> Start this in place of the image's ENTRYPOINT
                             and CMD, for one that is a shell script: a cell
                             runs one program
      --dns <address>        A name server for the cell (none by default);
                             its --egress has to allow it too
      --yes                  Run it without asking. An image that has not run
                             here is shown and asked about; without a terminal
                             it needs this
  run python-agent --llm <url> --model <name> [--turns <n>] [--transcript]
                             The CPython agent against an OpenAI-compatible
                             model: suspended and resumed after every turn,
                             forked into 3 branches at its decision point
  chat --llm <url> --model <name> [--tools none|bun|python]
       [--agent static|python]
                             Talk to a new agent in a cell, its tools
                             running in the cell; /help inside. The static
                             agent (default) adds module `python` at its
                             first snippet; it has no tools with `--tools
                             none`, or when the kernel holds no Python.
                             `--agent python` is CPython. With `--tools bun`
                             it runs JavaScript, and with `--tools python`
                             Python, in a cell of their own with no network,
                             from an image: the first time that is fetched,
                             after a question
      --tools-memory <size>  Memory of that cell (128M)
      --tools-cpus <cpus>    CPUs of that cell (1)
      --yes                  Fetch and run the image without asking
      --steps <n>            Most requests to the model for one message, from
                             4 to 200 (30); the last one is for an answer
  chat <id>                  Talk to it again, resuming it if suspended
  web <the same> [--port <n>] [--lan <address>]
                             The same on a page that only this computer
                             reaches, on 127.0.0.1 (port 7446): it prints
                             a link that works once
      --lan <address>        Serve it on this address of this computer in a
                             local network too, with TLS and a password that
                             it prints: who comes in there reads and writes
                             in every task, and makes no cell
  ps [--tree]                List the cells (--tree: under their parents,
                             with labels, egress, limits and module
                             policies, delegated ones marked)
  stats [<id>] [--json]      Memory and cells of the VM, and what each cell
                             uses (<id>: that cell alone). The free memory
                             is what cells may still take: not the kernel's
                             reserve, nor what is set aside for cells with a
                             memory limit. A copy's memory counts all that
                             it maps, shared or not, so the cells' can add
                             up to more than the VM has. CPU time is counted
                             from the first question on, and until none came
                             for ten minutes. --json: one object a line, the
                             VM first, null for what is not known
  fork <id> [n] [options]    Fork a running cell into n (default 1), or
                             make n cells of a template, placed as `run`'s
  suspend <id> [--tree]      Suspend a running cell (--tree: its subtree)
  resume <id> [--tree]       Resume a suspended cell (--tree: its subtree)
  freeze <id>                Freeze a running cell into a template, which
                             `fork` makes cells from
  publish <id> [--attest]    Let the template's copies placed in other
                             domains share its memory (--attest: it holds
                             no secret, though its cell used the network)
  withdraw <id>              End that: later copies placed in other domains
                             are full copies
  save <id> <file> [--tree | --with-views | --track | --since <base>]
                             Save a suspended cell or a template to a file
                             (--tree: its subtree, every cell suspended,
                             with the channels between them, in one file;
                             --with-views: the live views it receives as
                             read-only copies of them as they are now;
                             --track: a suspended cell, tracking the pages
                             it writes from then on; --since <base>: only
                             the pages written since its tracked save
                             <base>, a diff that names <base> and is
                             tracked in turn)
  load <file> [--template] [--bind <label>=<id>[:<r,..>]]...
       [--bind-accel <label>=<accelerator>]...
       [--bind-volume <label>=<name>[:rw]]...
       [--publish [<address>:]<port>:<cell port>]... [options]
                             Load a saved file as a suspended cell, or as a
                             template, into this VM, placed as `run`'s;
                             --bind gives the cell handle it recorded as
                             <label> again, on cell <id>, when it resumes
                             (a loaded cell holds no handle otherwise), with
                             the rights given that the file asks for too:
                             those of `grant cell`, observe by default
                             (protocol 14);
                             --bind-accel <label>=<accelerator> gives its
                             model sessions opened under <label> a handle
                             on that accelerator (right infer, reserving
                             --accel-mem, --accel-time, --accel-sessions
                             and --accel-kv as `run` does; protocol 6),
                             their KV imported, or their tokens prefilled
                             again on another model; a subtree's file
                             loads whole as running cells, its root a root;
                             --bind-volume <label>=<name> gives it volume
                             <name> for the one it held as <label>, to read,
                             or with :rw to write too if it could; it must be
                             the same volume, and no older than the save; one
                             that changed since is said (protocol 16);
                             --publish as `run`'s, for one cell
  grant cell <id> --to <holder> --rights <r,..> --label <name>
                             Give running cell <holder> a handle on cell
                             <id> as /run/rhizo/cell/<name>; rights:
                             observe, input, message, control,
                             signal (protocol 6)
  grant channel <a> <b> --label <name> [--rights <r,..>]
                             Make a channel between running cells <a> and
                             <b>, each holding one end as
                             /run/rhizo/chan/<name>; rights: send, receive
                             (default both), carry
  grant accel <n> --to <holder> --rights <r,..> --label <name> [options]
                             Give running cell <holder> a handle on every
                             model of accelerator <n> (as `accel ls` numbers
                             it) as /run/rhizo/accel/<name>, reserving
                             --accel-mem, --accel-time, --accel-sessions and
                             --accel-kv as `run` does; rights: infer,
                             compute, stats
                             (protocol 6)
  grant volume <name> --to <holder> --at <path> [--rights <r,..>]
               [--label <l>]
                             Give running cell <holder> volume <name> as
                             directory <path>; rights: read (default), write;
                             the label is the name unless given (protocol 16)
  image pull <name>          Fetch a container image from its registry, over
                             TLS, by its digests: `python:3.13-slim` is
                             Docker's, `ghcr.io/a/b:1` another's. The name
                             stands for it until it is pulled again
  image ls                   List the images pulled, with their digests
  registry login <registry> --user <name>
                             Keep a password or token for a registry, or for
                             images on it that are not for everybody, once it
                             takes it: typed, or a line of standard input. It
                             is kept in the state directory, for you alone to
                             read, and sent to the registry and the token
                             service it names. Give one that can only pull
  registry logout <registry> Forget it
  registry ls                List the registries with a login, and its user
  volume create <name> --size <size> [--max-size <size>] [--files <n>]
                [--cache <size>]
                             Make an empty volume in the VM's store: room for
                             <size> of file contents and <n> files and
                             directories (default 4096); --cache (default 8M)
                             is memory of the VM it takes while a cell has it;
                             --max-size is the largest it can ever grow to
                             (default: four times <size>, within a quarter of
                             the store's largest hole; protocol 18)
  volume grow <name> [--size <size>] [--files <n>]
                             Let a volume hold more, up to its largest, while
                             cells use it (protocol 18)
  volume ls                  List the volumes: size, largest, what is used of
                             those that cells hold, and what `grants` calls
                             them
  volume rm <name>           Remove a volume no cell holds, with its files
  revoke <grant>             Revoke a grant and everything derived from it
  grants [<id>]              List the grants cell <id> holds or that are on
                             it (default: every grant)
  attach <id>                Show a cell's output until it ends (as `run`:
                             a reader over 16 MiB behind loses output, and a
                             line says how much); from a terminal, Ctrl-C
                             sends SIGINT and Ctrl-\\ SIGQUIT to the cell,
                             and Ctrl-] detaches, leaving it running; on a
                             terminal, control characters are written out and
                             only rhizo's own words are in reverse video: for
                             the exact bytes, `rhizo attach <id> | cat`
  kill <id> [--tree]         End a cell, or forget one that ended (--tree:
                             its whole subtree)
  kill --signal <sig> <id> [--tree]
                             Send a cell a signal (TERM, SIGTERM or 1 to 64;
                             --tree: every cell of its subtree; protocol 10)
  reparent <id> --to <id|root> [--cpus <set>]
                             Move a cell under another, or make it a root
                             (--cpus: with an exclusive CPU set, protocol 5)
  approvals                  List the adds of modules waiting for the
                             operator (protocol 5),
                             with all each grants and its code
  approve <n> [<code>]       Approve waiting add <n>: shows it and asks, or
                             takes the code of what `approvals` showed
                             (needed when not at a terminal)
  deny <n>                   Deny waiting add <n>
  policy <id> [--egress <p>] [--ceiling <p>] [--mem ...] [--net-rate ...]
                             Narrow or set a cell's egress, limits, network
                             budget and deadline
  scope <id> --socket <path> [--save]
                             Serve on <path> requests limited to the cell's
                             subtree, until interrupted; its clients may save
                             the cells, their memory and files, only with
                             --save (always, on a kernel before protocol 14).
                             Without it they still drive the cells and read
                             what they print
  audit tail [--cell <id>] [--domain <id>] [--kind <k>] [--follow]
                             Show the audit log: what the kernel refused and
                             what was administered (kinds: egress-denied,
                             scope-denied, tree-denied, load-narrowed,
                             publish-refused, auth-refused, created, ended,
                             moved, policy, limits, publish-attested,
                             scoped, saved, granted, revoked, approval-asked,
                             approved, approval-refused, delegated,
                             module-loaded, module-unloaded,
                             module-requested, expired)
  audit verify               Check the audit log's hash chain: edited,
                             removed, reordered and missing records
  down                       Power the VM off
  snapshot upgrade <in> <out>
                             Convert a file saved by an older kernel (one
                             format version before) to the current version
  keys generate --purpose <modules|revocation> [--owner <name>] [--days <n>]
                             Make a signing key pair: the secret key
                             encrypted with a passphrase (asked twice) in
                             ~/.config/rhizo/signing, the public key trusted
                             in $RHIZO_TRUST (default ~/.rhizo/trust) with
                             its purpose and validity (--days: its end)
  module load <file> [--unsigned] [--deadline <time>]
                             Verify a module file (<file>.minisig against
                             the trust directory, its revocation list, its
                             architecture and its base) and load it into
                             the kernel's module table (protocol 6);
                             --unsigned: without a signature, matched only
                             by entries that allow unsigned modules. A
                             module of wheels is installed in a cell with
                             no network and its packages are imported there
                             (--deadline: within this time, 60s by default)
  module list                The modules loaded, with their children
  module check               Loaded modules the revocation list revokes,
                             and catalogue files refused or whose key
                             expires within 30 days
  module unload <name>[@<version>] [--kill]
                             Drop a module from the table (no new adds; its
                             template goes when no other module uses it);
                             --kill ends its children
  module resign <file> [--key <id>]
                             Sign a module file again with a module key (by
                             default the only one trusted)
  module build <lock> --name <n> --version <v> [options]
                             Install a lockfile's wheels in a builder (the
                             package proxy `up --index` named, run here),
                             load them once and write the unsigned module
                             file <out>/<n>-<v>.rzmod
      --twice                Two independent builders, whose installed
                             trees must be equal
      --import <m,...>       Modules imported as the warm-up
      --out <dir>            Where the file goes (default .)
      --offline              The proxy serves its cache alone
      --proxy-can-change-my-files
                             Go on where the kernel has no Landlock (Linux
                             5.13): a proxy that a package or the index takes
                             over could read and change your files, and so
                             run commands as you
  module review <file> [--files [--deadline <time>]]
                             What a module file holds, checked: its
                             manifest, lockfile and wheels, or the memory
                             of an older one; --files: also what its wheels
                             install, in a cell of the running VM that
                             imports nothing (--deadline: within this time,
                             60s by default)
  keys rotate <key> [--grace <days>]
                             Make a new module key, re-sign the catalogue's
                             files signed by <key> ($RHIZO_CATALOGUE,
                             default ~/.rhizo/catalogue) and end <key>'s
                             validity after the grace period (default 30)
  keys revoke [--key <id>]... [--digest <d>]... --reason <text> [--by <key>]
                             Add keys or module files to the revocation
                             list, raise its sequence number and sign it
                             with the revocation key; a signing command in
                             ~/.config/rhizo/signing.toml (signer = \"...\")
                             signs instead of key files
  proxy --lock <file> [options]
                             Serve a build the files its lockfile pins
                             (pip --require-hashes format) and nothing
                             else, until the standard input closes; the
                             index is ~/.config/rhizo/proxy.toml's (default
                             PyPI), the log and cache in <state>/proxy/
      --listen <addr:port>   Where the guest reaches the host (default
                             127.0.0.1:0; never all interfaces)
      --build <id>           The build's name in the logs (default build)
      --offline              Serve the cache alone
      --proxy-can-change-my-files
                             As for `module build`
  accel ls                   List the accelerators, the handles the host
                             granted on them, their domains, budgets and
                             open sessions (protocol 6)
  accel serve [options]      Run an accelerator broker until interrupted
      --engine <e>           fake (deterministic, no model), llama (a
                             llama-server; needs --server and --model), or
                             api (the model gateway: a hosted model's
                             OpenAI-compatible API; needs --server, --model
                             and --api-key-env). Repeated, one broker serves
                             several engines: the options after each
                             --engine are its own
      --listen <addr>        Where the kernel reaches it (default
                             127.0.0.1:7070)
      --mem <size>           The fake engine's device memory (default 1G)
      --server <url>         The llama-server (http://host:port), up, started
                             with --cache-ram 0, and with a slot (-np) for
                             each domain that works at the same time. Close
                             its port to all but this broker, which alone
                             keeps the domains apart
      --model <file|name>    The GGUF file llama serves, for the
                             fingerprint; the hosted model's name for api
      --api-key-env <var>    The variable holding the API key, which stays
                             on the host
      --lifetime <l>         short (default) or long: how long the provider
                             keeps cached prompts

`rhizo <command> --help` prints that command's part of this text.
Every command prints the time the kernel took and the round trip from the
host. The state (VM, control socket, console log) lives in --state, or
$RHIZO_STATE, or ~/.rhizo; after `down` only the last console log and the
audit log (audit/) stay.
";

/// Options of `up` (and of the background server it starts).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Up {
    pub vmm: Option<String>,
    pub arch: Arch,
    pub memory_mib: u32,
    pub cpus: u32,
    pub accel: Accel,
    pub kernel: Option<PathBuf>,
    /// Each vCPU pinned to a host core of its own (design D17 of
    /// `add-cell-hierarchy`).
    pub pin: bool,
    /// Refuse a host unfit for tenants that do not trust each other
    /// (design D2 of `contain-speculation`).
    pub production: bool,
    /// Clear the CPU's buffers although it does not show that it can
    /// (design D5 of `contain-speculation`).
    pub clear_buffers: bool,
    /// No rule for cells without a memory limit (change
    /// `finite-default-limits`).
    pub unlimited: bool,
    /// The deny floor (`--model`, `--deny`, `--allow-host-port`).
    pub floor: crate::floor::Options,
    /// The accelerator registered once the VM is up (`--accelerator`).
    pub accelerator: Option<String>,
    /// The volumes' file (`--store`), and the size to make it or to make it
    /// longer to.
    pub store: Option<PathBuf>,
    pub store_size: Option<u64>,
}

/// An accelerator handle `run` gives its cell (`--accel`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunAccel {
    pub name: String,
    pub rights: u16,
    pub label: String,
    pub budget: rhizo_control::AccelBudget,
}

/// Contents of a `--file`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileValue {
    Text(String),
    /// A file on the host.
    Host(PathBuf),
    /// What one held when it was read (`rhizo create`).
    Read(Vec<u8>),
}

/// What `chat` talks to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Chat {
    /// A new chat cell against this model.
    New {
        llm: String,
        model: String,
        agent: Agent,
        /// The most model requests for a message, if not the agent's own.
        steps: Option<u32>,
    },
    /// An existing chat cell.
    Cell(u32),
}

/// The agent of a new chat.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Agent {
    /// The static agent, its Python in a module; without tools when there is
    /// no Python.
    Static,
    /// The static agent without tools (`--tools none`).
    Bare,
    /// The static agent, its tools in a cell of their own (`--tools bun`,
    /// `--tools python`).
    Apart {
        language: tools::Language,
        size: tools::Size,
        /// Its image is fetched and run without a question.
        yes: bool,
    },
    /// The CPython agent (`--agent python`).
    Python,
}

/// What `web` serves, and where.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Web {
    pub chat: Chat,
    /// On 127.0.0.1.
    pub port: u16,
    /// The address of a local network it is served on besides.
    pub lan: Option<std::net::Ipv4Addr>,
}

/// Options of `run`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Run {
    pub template: String,
    pub args: Vec<String>,
    pub files: Vec<(String, FileValue)>,
    pub env: Vec<String>,
    pub detach: bool,
    pub llm: Option<String>,
    pub model: Option<String>,
    pub turns: u32,
    pub transcript: bool,
    /// Where the cell goes in the tree (protocol 4).
    pub place: Place,
    /// An accelerator handle it holds from its start (protocol 6).
    pub accel: Option<RunAccel>,
    /// Volumes it holds from its start (protocol 16).
    pub volumes: Vec<rhizo_control::VolumeGrant>,
    /// Its module policy file (protocol 6, design D3 of
    /// `add-cell-modules`).
    pub modules: Option<PathBuf>,
    /// A builder cell (protocol 6, design D5 of `add-cell-modules`).
    pub builder: bool,
    /// Its CPU profile (protocol 6, design D6 of `add-cpu-profile`).
    pub cpu_profile: rhizo_control::CpuProfile,
    /// Ports of the host for ports of it (change `publish-ports`).
    pub publish: crate::publish::Publish,
    /// The saved image it is of, instead of a template (`add-images`).
    pub image: Option<crate::image::run::Image>,
    /// Whether it may be written to: an agent from a sheet.
    pub input: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    Up(Up),
    Proxy {
        lock: PathBuf,
        listen: std::net::SocketAddr,
        build: String,
        terms: crate::proxy::Terms,
    },
    /// The background server `up` starts (not for users).
    Serve(Up),
    /// Boxed: the largest options by far.
    Run(Box<Run>),
    /// A cell from its sheet (change `add-cell-creator`).
    Create {
        file: PathBuf,
        /// The group it is made in (`--group`).
        group: Option<String>,
        code: Option<String>,
        /// Only show it (`--check`).
        check: bool,
    },
    /// A sheet's program on made-up data, compared with what `checks` say.
    Test {
        sheet: PathBuf,
        checks: PathBuf,
    },
    /// The checks and the program of a sheet, by two agents.
    Write {
        sheet: PathBuf,
        checks: PathBuf,
        llm: String,
        model: String,
    },
    /// A group from its rules.
    GroupStart {
        file: PathBuf,
        code: Option<String>,
        check: bool,
    },
    GroupStop(String),
    Chat(Chat),
    Web(Web),
    Ps,
    /// `ps --tree`.
    PsTree,
    Stats {
        id: Option<u32>,
        json: bool,
    },
    Fork {
        id: u32,
        n: u32,
        place: Place,
    },
    Suspend(u32),
    SuspendTree(u32),
    Resume(u32),
    ResumeTree(u32),
    Freeze(u32),
    /// Publishes a template (`attest`: the host's word it holds no secret).
    Publish {
        id: u32,
        attest: bool,
    },
    Withdraw(u32),
    Save {
        id: u32,
        file: PathBuf,
        /// The subtree in one file (`--tree`).
        tree: bool,
        /// Live views received as snapshot views (`--with-views`).
        views: bool,
        /// A tracked save (`--track`, or `--since`; change `diff-save`).
        track: bool,
        /// The file of the tracked save a diff is relative to (`--since`).
        since: Option<PathBuf>,
    },
    Load {
        file: PathBuf,
        template: bool,
        /// Where the bases of a diff are, besides the file's directory
        /// (`--base`, design D3 of `diff-save`).
        base: Option<PathBuf>,
        place: Place,
        /// Labels of its recorded cell handles bound to cells (`--bind`).
        bind: Binds,
        /// Accelerator handles its model sessions take under their labels
        /// (`--bind-accel`, protocol 6).
        bind_accel: Vec<rhizo_control::AccelGrant>,
        /// Volumes for those it recorded (`--bind-volume`, protocol 16).
        bind_volume: Vec<rhizo_control::VolumeBind>,
        publish: crate::publish::Publish,
    },
    /// Grants running cell `to` `object` with `rights` under `label`.
    Grant {
        to: u32,
        object: rhizo_control::Grantable,
        rights: u16,
        label: String,
    },
    Revoke(u32),
    /// The grants of a cell, every grant for 0.
    Grants(u32),
    Attach(u32),
    Kill(u32),
    KillTree(u32),
    /// Sends signal `sig` to a cell, or with `tree` to its subtree.
    Signal {
        id: u32,
        sig: u8,
        tree: bool,
    },
    Volume(crate::volume::Volume),
    Image(crate::image::pull::Do),
    Registry(crate::image::login::Do),
    /// Moves a cell under `to` (0: makes it a root, with the exclusive
    /// CPU set `cpus`, 0 for none).
    Reparent {
        id: u32,
        to: u32,
        cpus: u64,
    },
    /// The adds waiting for the operator.
    Approvals,
    /// Approves a waiting add, named by the code of what was shown.
    Approve {
        id: u32,
        code: Option<String>,
    },
    /// Denies one.
    Deny(u32),
    /// Sets a cell's egress, ceiling and limits (those given).
    Policy {
        id: u32,
        place: Place,
    },
    /// Serves requests limited to a cell's subtree on a socket.
    Scope {
        id: u32,
        socket: PathBuf,
        /// Its clients may save the cells.
        save: bool,
    },
    Down,
    /// `audit tail`: shows the records `filter` keeps, then, with
    /// `follow`, new ones as they come.
    AuditTail {
        filter: crate::audit::Filter,
        follow: bool,
    },
    /// `audit verify`: walks the log's hash chain.
    AuditVerify,
    /// `snapshot upgrade IN OUT`: converts a saved file to the current
    /// format version (no VM needed).
    SnapshotUpgrade {
        input: PathBuf,
        output: PathBuf,
    },
    /// `accel serve`: the accelerator broker.
    AccelServe(AccelServe),
    /// `accel ls`.
    AccelLs,
    /// `keys generate`, `rotate` or `revoke`.
    Keys(Keys),
    /// `module load`, `list`, `check`, `unload`, `resign`, `build`,
    /// `review`, `approve` or `request`.
    Module(Module),
    /// The text to print: all of it, or one command's.
    Help(String),
}

/// The module table and catalogue (task 2.2 of `add-cell-modules`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Module {
    /// Verifies a module file and loads it (`unsigned`: without a
    /// signature, for development).
    Load {
        file: PathBuf,
        unsigned: bool,
        /// How long making the memory of a module of wheels may take.
        deadline: Duration,
    },
    List,
    Check,
    /// Drops `name` (at `version`, needed when several are loaded) from
    /// the kernel's table; `kill` ends its children.
    Unload {
        name: String,
        version: Option<String>,
        kill: bool,
    },
    /// Signs a module file again with `key` (default: the only module key
    /// trusted), its signature counting already.
    Resign {
        file: PathBuf,
        key: Option<String>,
    },
    /// Builds a module from a lockfile (task 3.2).
    Build(crate::build::Options),
    /// Shows what a built module file holds.
    /// With `files`, the files of a module of wheels too, installed in the
    /// running VM within `deadline`.
    Review {
        file: PathBuf,
        files: bool,
        deadline: Duration,
    },
    /// Signs a reviewed module file with `key` (default: the only module
    /// key trusted) into the catalogue.
    Approve {
        file: PathBuf,
        key: Option<String>,
    },
    /// Shows the lockfiles cells asked for modules with (task 3.2b).
    Request,
}

/// Key management (task 2.1a of `add-cell-modules`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Keys {
    Generate {
        purpose: crate::module::Purpose,
        owner: Option<String>,
        days: Option<u64>,
    },
    /// Rotates module key `key`, the old one valid `grace` seconds more.
    Rotate { key: String, grace: u64 },
    Revoke {
        keys: Vec<String>,
        digests: Vec<String>,
        reason: String,
        by: Option<String>,
    },
}

/// Options of `accel serve`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccelServe {
    pub listen: String,
    /// The file with the key of the VM it serves.
    pub key_file: PathBuf,
    /// One at least; each serves models the others do not.
    pub engines: Vec<Engine>,
}

/// The engine behind a broker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Engine {
    /// The deterministic fake with this much device memory.
    Fake { mem: u64 },
    /// A `llama-server` at `server` serving the GGUF file `model`.
    Llama { server: String, model: PathBuf },
    /// Hosted model `model` at `server`, with the API key in environment
    /// variable `key_env`; `long`: the provider's extended cache lifetime.
    Api {
        server: String,
        model: String,
        key_env: String,
        long: bool,
    },
}

/// A parsed command line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Args {
    pub state: Option<PathBuf>,
    pub command: Command,
}

/// The host's architecture, the kernel's by default (CPython is built
/// natively).
pub fn host_arch() -> Arch {
    if std::env::consts::ARCH == "aarch64" {
        Arch::Aarch64
    } else {
        Arch::X86_64
    }
}

pub fn number<T: std::str::FromStr>(what: &str, value: &str) -> Result<T, String> {
    value
        .parse()
        .map_err(|_| format!("{what}: `{value}` is not a number"))
}

/// Names of the standard signals, from 1 (Linux's numbers, as in a cell).
const SIGNALS: [&str; 31] = [
    "HUP", "INT", "QUIT", "ILL", "TRAP", "ABRT", "BUS", "FPE", "KILL", "USR1", "SEGV", "USR2",
    "PIPE", "ALRM", "TERM", "STKFLT", "CHLD", "CONT", "STOP", "TSTP", "TTIN", "TTOU", "URG",
    "XCPU", "XFSZ", "VTALRM", "PROF", "WINCH", "IO", "PWR", "SYS",
];

/// The name of signal `sig` (`SIGINT`), for a standard one.
pub fn signal_name(sig: u8) -> Option<String> {
    let name = SIGNALS.get(usize::from(sig).checked_sub(1)?)?;
    Some(format!("SIG{name}"))
}

/// A signal by name (`TERM`, `SIGTERM`, any case) or number (1 to 64).
fn signal(value: &str) -> Result<u8, String> {
    let upper = value.to_ascii_uppercase();
    let name = upper.strip_prefix("SIG").unwrap_or(&upper);
    let found = match SIGNALS.iter().position(|&s| s == name) {
        Some(i) => Some(i as u8 + 1),
        None => value.parse().ok().filter(|n| (1..=64).contains(n)),
    };
    found.ok_or_else(|| format!("signal: `{value}` is neither a signal's name nor 1 to 64"))
}

fn id(args: &[String], command: &str) -> Result<u32, String> {
    match args {
        [id] => number("cell", id),
        _ => Err(format!("usage: rhizo {command} <id>")),
    }
}

/// A cell, with or without `--tree`.
fn id_tree(args: &[String], command: &str) -> Result<(u32, bool), String> {
    match args {
        [id] => Ok((number("cell", id)?, false)),
        [id, flag] | [flag, id] if flag == "--tree" => Ok((number("cell", id)?, true)),
        _ => Err(format!("usage: rhizo {command} <id> [--tree]")),
    }
}

/// The words of `args` that are not options, its placement options, and
/// whether each of `switches` (options without a value) was given.
fn split(
    args: &[String],
    switches: &[&str],
    command: &str,
) -> Result<(Vec<String>, Place, Vec<bool>), String> {
    let (mut words, mut place) = (Vec::new(), Place::default());
    let mut on = vec![false; switches.len()];
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        if let Some(k) = switches.iter().position(|s| s == arg) {
            on[k] = true;
        } else if arg.starts_with("--") {
            let value = it.next().ok_or_else(|| format!("{arg} needs a value"))?;
            if !place.option(arg, value)? {
                return Err(format!("unknown option `{arg}` for `{command}`"));
            }
        } else {
            words.push(arg.clone());
        }
    }
    Ok((words, place, on))
}

/// `<file> [<code> | --check]`: something shown to the owner first.
fn approval(args: &[String], usage: &str) -> Result<(PathBuf, Option<String>, bool), String> {
    match args {
        [file, flag] if flag == "--check" => Ok((file.into(), None, true)),
        [file] => Ok((file.into(), None, false)),
        [file, code] if !code.starts_with('-') => Ok((file.into(), Some(code.clone()), false)),
        _ => Err(usage.into()),
    }
}

/// What `USAGE` says of command `name`, when `args` ask for it with
/// `--help` or `-h` before any `--` (what follows is the cell's). A second
/// word that `USAGE` has too, as in `module load`, narrows it to that one.
fn help_asked(name: &str, args: &[String]) -> Option<String> {
    let mut own = args.iter().take_while(|a| *a != "--");
    if !own.any(|a| a == "--help" || a == "-h") {
        return None;
    }
    let (_, commands) = USAGE.split_once("\nCommands:\n")?;
    // A command starts two spaces in; what it takes, further in.
    let mut entries: Vec<Vec<&str>> = Vec::new();
    for line in commands.lines() {
        if line.starts_with("  ") && !line.starts_with("   ") {
            entries.push(vec![line]);
        } else if line.is_empty() || line.starts_with(' ') {
            entries.last_mut()?.push(line);
        } else {
            break;
        }
    }
    let of = |words: &[&str]| -> Vec<String> {
        let named = |e: &&Vec<&str>| {
            let mut has = e[0].split_whitespace();
            words.iter().all(|w| has.next() == Some(w))
        };
        let text = |e: &Vec<&str>| e.join("\n").trim_end().to_string();
        entries.iter().filter(named).map(text).collect()
    };
    let mut found = args.first().map_or(vec![], |sub| of(&[name, sub]));
    if found.is_empty() {
        found = of(&[name]);
    }
    (!found.is_empty()).then(|| {
        format!(
            "Usage: rhizo [--state DIR] <command> [options]\n\n{}\n",
            found.join("\n")
        )
    })
}

/// Parses the arguments after the program's name.
pub fn parse(args: &[String]) -> Result<Args, String> {
    let mut state = None;
    let mut rest = args;
    while let [flag, value, tail @ ..] = rest {
        if flag != "--state" {
            break;
        }
        state = Some(PathBuf::from(value));
        rest = tail;
    }
    let Some((name, args)) = rest.split_first() else {
        return Ok(Args {
            state,
            command: Command::Help(USAGE.into()),
        });
    };
    if let Some(help) = help_asked(name, args) {
        return Ok(Args {
            state,
            command: Command::Help(help),
        });
    }
    let command = match name.as_str() {
        "up" => Command::Up(parse_up(args)?),
        "__serve" => Command::Serve(parse_up(args)?),
        "run" => Command::Run(Box::new(parse_run(args)?)),
        "create" => {
            let usage = "usage: rhizo create [--group <name>] <file> [<code> | --check]";
            let (group, args) = match args {
                [flag, name, rest @ ..] if flag == "--group" => (Some(name.clone()), rest),
                _ => (None, args),
            };
            let (file, code, check) = approval(args, usage)?;
            Command::Create {
                file,
                group,
                code,
                check,
            }
        }
        "test" => match args {
            [sheet, checks] => Command::Test {
                sheet: sheet.into(),
                checks: checks.into(),
            },
            _ => return Err("usage: rhizo test <sheet> <checks>".into()),
        },
        "write" => match args {
            [sheet, checks, of @ ..] if !of.is_empty() => match parse_chat(of)? {
                Chat::New {
                    llm,
                    model,
                    agent: Agent::Static,
                    steps: None,
                } => Command::Write {
                    sheet: sheet.into(),
                    checks: checks.into(),
                    llm,
                    model,
                },
                _ => return Err(WRITE.into()),
            },
            _ => return Err(WRITE.into()),
        },
        "group" => {
            let usage = "usage: rhizo group start <file> [<code> | --check], or stop <name>";
            match args {
                [sub, rest @ ..] if sub == "start" => {
                    let (file, code, check) = approval(rest, usage)?;
                    Command::GroupStart { file, code, check }
                }
                [sub, name] if sub == "stop" => Command::GroupStop(name.clone()),
                _ => return Err(usage.into()),
            }
        }
        "chat" => Command::Chat(parse_chat(args)?),
        "web" => Command::Web(parse_web(args)?),
        "ps" | "list" => match args {
            [] => Command::Ps,
            [flag] if flag == "--tree" => Command::PsTree,
            _ => return Err("usage: rhizo ps [--tree]".into()),
        },
        "stats" => {
            let json = args.iter().any(|a| a == "--json");
            let ids: Vec<_> = args.iter().filter(|a| *a != "--json").collect();
            let id = match ids[..] {
                [] => None,
                [id] if !id.starts_with('-') => Some(number("cell", id)?),
                _ => return Err("usage: rhizo stats [<id>] [--json]".into()),
            };
            Command::Stats { id, json }
        }
        "fork" => {
            let (words, place, _) = split(args, &[], "fork")?;
            if place.budgets()? != rhizo_control::Budgets::NONE {
                return Err(
                    "fork: copies keep their source's network budget and deadline; change \
                     them with `rhizo policy`"
                        .into(),
                );
            }
            match words.as_slice() {
                [id] => Command::Fork {
                    id: number("cell", id)?,
                    n: 1,
                    place,
                },
                [id, n] => Command::Fork {
                    id: number("cell", id)?,
                    n: number("count", n)?,
                    place,
                },
                _ => return Err("usage: rhizo fork <id> [n] [options]".into()),
            }
        }
        "suspend" => match id_tree(args, "suspend")? {
            (id, false) => Command::Suspend(id),
            (id, true) => Command::SuspendTree(id),
        },
        "resume" => match id_tree(args, "resume")? {
            (id, false) => Command::Resume(id),
            (id, true) => Command::ResumeTree(id),
        },
        "freeze" => Command::Freeze(id(args, "freeze")?),
        "publish" => match args {
            [id] => Command::Publish {
                id: number("cell", id)?,
                attest: false,
            },
            [id, flag] if flag == "--attest" => Command::Publish {
                id: number("cell", id)?,
                attest: true,
            },
            _ => return Err("usage: rhizo publish <id> [--attest]".into()),
        },
        "withdraw" => Command::Withdraw(id(args, "withdraw")?),
        "save" => {
            let usage =
                "usage: rhizo save <id> <file> [--tree | --with-views | --track | --since <base>]";
            let (args, since) = valued(args, "--since")?;
            let flag = |f: &str| args.iter().any(|a| a == f);
            let (tree, views, track) = (flag("--tree"), flag("--with-views"), flag("--track"));
            let words: Vec<&String> = args
                .iter()
                .filter(|a| !["--tree", "--with-views", "--track"].contains(&a.as_str()))
                .collect();
            // Each flag once, and one kind of save.
            let once = words.len() + [tree, views, track].iter().filter(|&&f| f).count();
            let kinds = [tree, views, track || since.is_some()];
            match words[..] {
                [id, file] if once == args.len() && kinds.iter().filter(|&&k| k).count() <= 1 => {
                    Command::Save {
                        id: number("cell", id)?,
                        file: PathBuf::from(file),
                        tree,
                        views,
                        track: track || since.is_some(),
                        since: since.map(PathBuf::from),
                    }
                }
                _ => return Err(usage.into()),
            }
        }
        "load" => {
            let (args, base) = valued(args, "--base")?;
            let (args, bind) = binds(&args)?;
            let (args, bind_accel) = accel_binds(&args)?;
            let (args, bind_volume) = volume_binds(&args)?;
            let (args, publish) = published(&args)?;
            let (words, place, on) = split(&args, &["--template"], "load")?;
            if on[0] && !(bind.is_empty() && bind_accel.is_empty() && bind_volume.is_empty()) {
                return Err(
                    "a template holds no handle: --bind, --bind-accel and --bind-volume are for \
                     a cell"
                        .into(),
                );
            }
            if on[0] && !publish.ports.is_empty() {
                return Err("a template never runs: --publish is for a cell".into());
            }
            match words.as_slice() {
                [file] => Command::Load {
                    file: PathBuf::from(file),
                    template: on[0],
                    base: base.map(PathBuf::from),
                    place,
                    bind,
                    bind_accel,
                    bind_volume,
                    publish,
                },
                _ => {
                    return Err(
                        "usage: rhizo load <file> [--template] [--bind <label>=<id>[:<r,..>]]... \
                         [--bind-accel <label>=<accelerator>]... \
                         [--bind-volume <label>=<name>[:rw]]... \
                         [--publish [<address>:]<port>:<cell port>]... [options]"
                            .into(),
                    );
                }
            }
        }
        "grant" => parse_grant(args)?,
        "volume" => Command::Volume(crate::volume::parse(args)?),
        "image" => Command::Image(crate::image::pull::parse(args)?),
        "registry" => Command::Registry(crate::image::login::parse(args)?),
        "revoke" => Command::Revoke(match args {
            [g] => number("grant", g)?,
            _ => return Err("usage: rhizo revoke <grant>".into()),
        }),
        "grants" => Command::Grants(match args {
            [] => 0,
            [id] => number("cell", id)?,
            _ => return Err("usage: rhizo grants [<id>]".into()),
        }),
        "attach" => Command::Attach(id(args, "attach")?),
        "kill" => match args.iter().position(|a| a == "--signal") {
            Some(at) => {
                let usage = "usage: rhizo kill --signal <sig> <id> [--tree]";
                let sig = signal(args.get(at + 1).ok_or(usage)?)?;
                let rest: Vec<String> = [&args[..at], &args[at + 2..]].concat();
                let (id, tree) = id_tree(&rest, "kill --signal <sig>")?;
                Command::Signal { id, sig, tree }
            }
            None => match id_tree(args, "kill")? {
                (id, false) => Command::Kill(id),
                (id, true) => Command::KillTree(id),
            },
        },
        "reparent" => {
            let usage = "usage: rhizo reparent <id> --to <id|root> [--cpus <set>]";
            let (id, to, cpus) = match args {
                [id, flag, to] if flag == "--to" => (id, to, 0),
                [id, flag, to, c, set] if flag == "--to" && c == "--cpus" => {
                    (id, to, crate::tree::cpu_set(set)?)
                }
                _ => return Err(usage.into()),
            };
            let to = match to.as_str() {
                "root" => 0,
                to => number("cell", to)?,
            };
            if cpus != 0 && to != 0 {
                return Err("--cpus: an exclusive CPU set goes to a root (--to root)".into());
            }
            Command::Reparent {
                id: number("cell", id)?,
                to,
                cpus,
            }
        }
        "approvals" => match args {
            [] => Command::Approvals,
            _ => return Err("usage: rhizo approvals".into()),
        },
        "approve" => match args {
            [n, code @ ..] if code.len() < 2 => Command::Approve {
                id: number("approval", n)?,
                code: code.first().cloned(),
            },
            _ => return Err("usage: rhizo approve <n> [<code>]".into()),
        },
        "deny" => match args {
            [n] => Command::Deny(number("approval", n)?),
            _ => return Err("usage: rhizo deny <n>".into()),
        },
        "policy" => {
            let (words, place, _) = split(args, &[], "policy")?;
            let only = Place {
                egress: place.egress.clone(),
                ceiling: place.ceiling.clone(),
                memory: place.memory,
                cpu_ns: place.cpu_ns,
                sockets: place.sockets,
                cells: place.cells,
                llm: place.llm.clone(),
                net_rate: place.net_rate,
                net_conns: place.net_conns,
                deadline: place.deadline,
                on_deadline: place.on_deadline,
                ..Place::default()
            };
            let budgets = place.budgets()? != rhizo_control::Budgets::NONE;
            match words.as_slice() {
                [id] if only == place
                    && (place.egress.is_some() || place.has_limits() || budgets) =>
                {
                    if place.ceiling.is_some() && place.egress.is_none() {
                        return Err("--ceiling goes with --egress".into());
                    }
                    Command::Policy {
                        id: number("cell", id)?,
                        place,
                    }
                }
                _ => {
                    return Err("usage: rhizo policy <id> [--egress <p>] [--ceiling <p>] \
                                [--mem <size>] [--cpu-time <t>] [--sockets <n>] [--cells <n>] \
                                [--net-rate <r>] [--net-conns <n>] [--deadline <t>] \
                                [--on-deadline suspend|kill]"
                        .into());
                }
            }
        }
        "scope" => {
            let (args, socket) = valued(args, "--socket")?;
            let (id, save, socket) = match (args.as_slice(), socket) {
                ([id], Some(path)) => (id, false, path),
                ([id, flag], Some(path)) | ([flag, id], Some(path)) if flag == "--save" => {
                    (id, true, path)
                }
                _ => return Err("usage: rhizo scope <id> --socket <path> [--save]".into()),
            };
            Command::Scope {
                id: number("cell", id)?,
                socket: PathBuf::from(socket),
                save,
            }
        }
        "down" => Command::Down,
        "audit" => parse_audit(args)?,
        "snapshot" => match args {
            [sub, input, output] if sub == "upgrade" => Command::SnapshotUpgrade {
                input: PathBuf::from(input),
                output: PathBuf::from(output),
            },
            _ => return Err("usage: rhizo snapshot upgrade <in> <out>".into()),
        },
        "accel" => parse_accel(args)?,
        "keys" => Command::Keys(parse_keys(args)?),
        "module" => Command::Module(parse_module(args)?),
        "proxy" => parse_proxy(args)?,
        "help" | "--help" | "-h" => Command::Help(USAGE.into()),
        other => return Err(format!("unknown command `{other}`\n\n{USAGE}")),
    };
    Ok(Args { state, command })
}

/// Labels of a loaded cell's recorded cell handles bound to cells.
type Binds = Vec<rhizo_control::Bind>;

/// `args` without option `name` and its value, and the value, given once.
fn valued(args: &[String], name: &str) -> Result<(Vec<String>, Option<String>), String> {
    let (mut rest, mut value) = (Vec::new(), None);
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        if arg != name {
            rest.push(arg.clone());
            continue;
        }
        let v = it.next().ok_or_else(|| format!("{name} needs a value"))?;
        if value.replace(v.clone()).is_some() {
            return Err(format!("{name} is given once"));
        }
    }
    Ok((rest, value))
}

/// `args` without its `--bind <label>=<id>[:<rights>]` options, and those:
/// `observe` where no rights are given.
fn binds(args: &[String]) -> Result<(Vec<String>, Binds), String> {
    let (mut rest, mut bind) = (Vec::new(), Vec::new());
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        if arg != "--bind" {
            rest.push(arg.clone());
            continue;
        }
        let value = it.next().ok_or("--bind needs a value")?;
        let (label, id) = value
            .split_once('=')
            .filter(|(label, _)| !label.is_empty())
            .ok_or_else(|| format!("--bind {value}: expected LABEL=ID[:RIGHTS]"))?;
        let (id, given) = match id.split_once(':') {
            Some((id, given)) => (id, rights("--bind", "cell", given)?),
            None => (id, rhizo_control::rights::OBSERVE),
        };
        bind.push(rhizo_control::Bind {
            label: label.into(),
            cell: number("--bind", id)?,
            rights: given,
        });
    }
    Ok((rest, bind))
}

/// `args` without its `--publish` options, and those.
fn published(args: &[String]) -> Result<(Vec<String>, crate::publish::Publish), String> {
    let (mut rest, mut publish) = (Vec::new(), crate::publish::Publish::default());
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        if !publish.option(arg, &mut it)? {
            rest.push(arg.clone());
        }
    }
    publish.check()?;
    Ok((rest, publish))
}

/// `args` without its `--bind-accel <label>=<accelerator>` options and
/// the `--accel-mem`, `--accel-time`, `--accel-sessions` and `--accel-kv`
/// that each of those handles reserves, and the handles (right `infer`).
fn accel_binds(args: &[String]) -> Result<(Vec<String>, Vec<rhizo_control::AccelGrant>), String> {
    let (mut rest, mut bind, mut budgeted) = (Vec::new(), Vec::new(), false);
    let mut budget = default_accel_budget();
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        if arg != "--bind-accel" && !arg.starts_with("--accel-") {
            rest.push(arg.clone());
            continue;
        }
        let value = it.next().ok_or_else(|| format!("{arg} needs a value"))?;
        if arg != "--bind-accel" {
            accel_budget_flag(&mut budget, arg, value)?;
            budgeted = true;
            continue;
        }
        let (label, accel) = value
            .split_once('=')
            .filter(|(label, accel)| !label.is_empty() && !accel.is_empty())
            .ok_or_else(|| format!("--bind-accel {value}: expected LABEL=ACCELERATOR"))?;
        bind.push((label.to_string(), accel.to_string()));
    }
    if budgeted && bind.is_empty() {
        return Err(
            "--accel-mem, --accel-time, --accel-sessions and --accel-kv go with --bind-accel"
                .into(),
        );
    }
    let bind = bind
        .into_iter()
        .map(|(label, accel)| rhizo_control::AccelGrant {
            accel: accel.into_bytes(),
            rights: rhizo_control::rights::INFER,
            label: label.into_bytes(),
            budget,
        })
        .collect();
    Ok((rest, bind))
}

/// `args` without its `--bind-volume` options, and those.
fn volume_binds(args: &[String]) -> Result<(Vec<String>, Vec<rhizo_control::VolumeBind>), String> {
    let (mut rest, mut bind) = (Vec::new(), Vec::new());
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        if arg == "--bind-volume" {
            let value = it.next().ok_or("--bind-volume needs a value")?;
            bind.push(crate::volume::bound(value)?);
        } else {
            rest.push(arg.clone());
        }
    }
    Ok((rest, bind))
}

/// Rights by name, given to option `flag`: those of `kind` (`cell`,
/// `channel`, `accelerator` or `volume`) only.
fn rights(flag: &str, kind: &str, value: &str) -> Result<u16, String> {
    use rhizo_control::rights::{ACCEL, CELL, CHANNEL, NAMES, VOLUME};
    let of = match kind {
        "cell" => CELL,
        "accelerator" => ACCEL,
        "volume" => VOLUME,
        _ => CHANNEL,
    };
    let names = NAMES.iter().filter(|(_, bit)| of & bit != 0);
    let mut bits = 0;
    for name in value.split(',') {
        let Some((_, bit)) = names.clone().find(|(n, _)| *n == name) else {
            let known: Vec<&str> = names.map(|(n, _)| *n).collect();
            return Err(format!(
                "{flag}: no {kind} right `{name}` (rights: {})",
                known.join(", ")
            ));
        };
        bits |= bit;
    }
    Ok(bits)
}

fn parse_grant(args: &[String]) -> Result<Command, String> {
    const USAGE: &str = "usage: rhizo grant cell <id> --to <holder> --rights <r,..> --label \
                         <name>, rhizo grant channel <a> <b> --label <name> [--rights <r,..>], \
                         rhizo grant accel <n> --to <holder> --rights <r,..> --label <name> \
                         [--accel-mem <size>] [--accel-time <pct>] [--accel-sessions <n>] \
                         [--accel-kv <size>], or rhizo grant volume <name> --to <holder> \
                         --at <path> [--rights <r,..>] [--label <name>]";
    let (mut words, mut to, mut given, mut label) = (Vec::new(), None, None, None);
    let (mut budget, mut budgeted) = (default_accel_budget(), false);
    let mut at = None;
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        let mut value = || it.next().ok_or_else(|| format!("{arg} needs a value"));
        match arg.as_str() {
            "--to" => to = Some(number("--to", value()?)?),
            "--rights" => given = Some(value()?.clone()),
            "--label" => label = Some(value()?.clone()),
            "--at" => at = Some(value()?.clone()),
            flag if flag.starts_with("--accel-") => {
                accel_budget_flag(&mut budget, flag, value()?)?;
                budgeted = true;
            }
            flag if flag.starts_with("--") => {
                return Err(format!("unknown option `{flag}` for `grant`"));
            }
            word => words.push(word),
        }
    }
    if let (["volume", name], None) = (words.as_slice(), &label) {
        label = Some(name.to_string());
    }
    let label = label.ok_or("--label is needed: the name the holder finds it under")?;
    if at.is_some() && words.first() != Some(&"volume") {
        return Err("--at is for `grant volume`".into());
    }
    let (object, to, kind) = match (words.as_slice(), to) {
        (["volume", name], Some(to)) => {
            let at = at.filter(|at| at.starts_with('/'));
            let at = at.ok_or("--at is needed: the absolute path it appears at")?;
            let (name, at) = (name.as_bytes().to_vec(), at.into_bytes());
            (rhizo_control::Grantable::Volume { name, at }, to, "volume")
        }
        (["cell", id], Some(to)) => (
            rhizo_control::Grantable::Cell(number("cell", id)?),
            to,
            "cell",
        ),
        (["channel", a, b], None) => (
            rhizo_control::Grantable::Channel(number("cell", b)?),
            number("cell", a)?,
            "channel",
        ),
        (["accel", n], Some(to)) => (
            rhizo_control::Grantable::Accel {
                accel: number("accel", n)?,
                budget,
            },
            to,
            "accelerator",
        ),
        _ => return Err(USAGE.into()),
    };
    if budgeted && kind != "accelerator" {
        return Err(
            "--accel-mem, --accel-time, --accel-sessions and --accel-kv are for `grant accel`"
                .into(),
        );
    }
    let rights = match (given, kind) {
        (Some(r), _) => rights("--rights", kind, &r)?,
        (None, "volume") => rhizo_control::rights::READ,
        (None, "channel") => rhizo_control::rights::SEND | rhizo_control::rights::RECEIVE,
        (None, _) => return Err(format!("--rights is needed for a handle on a {kind}")),
    };
    Ok(Command::Grant {
        to,
        object,
        rights,
        label,
    })
}

fn parse_audit(args: &[String]) -> Result<Command, String> {
    const USAGE: &str = "usage: rhizo audit tail [--cell <id>] [--domain <id>] [--kind <k>] \
                         [--follow], or rhizo audit verify";
    match args.split_first() {
        Some((sub, [])) if sub == "verify" => Ok(Command::AuditVerify),
        Some((sub, rest)) if sub == "tail" => {
            let (mut filter, mut follow) = (crate::audit::Filter::default(), false);
            let mut it = rest.iter();
            while let Some(flag) = it.next() {
                if flag == "--follow" || flag == "-f" {
                    follow = true;
                    continue;
                }
                let value = it.next().ok_or_else(|| format!("{flag} needs a value"))?;
                match flag.as_str() {
                    "--cell" => filter.cell = Some(number("--cell", value)?),
                    "--domain" => filter.domain = Some(number("--domain", value)?),
                    "--kind" => {
                        filter.kind = Some(
                            rhizo_control::audit::Kind::parse(value)
                                .ok_or_else(|| format!("--kind: no kind `{value}`"))?,
                        );
                    }
                    other => return Err(format!("unknown option `{other}`; {USAGE}")),
                }
            }
            Ok(Command::AuditTail { filter, follow })
        }
        _ => Err(USAGE.into()),
    }
}

fn parse_keys(args: &[String]) -> Result<Keys, String> {
    const USAGE: &str = "usage: rhizo keys generate --purpose modules|revocation [--owner <name>] \
                         [--days <n>], rhizo keys rotate <key> [--grace <days>], or rhizo keys \
                         revoke [--key <id>]... [--digest <d>]... --reason <text> [--by <key>]";
    let (sub, rest) = args.split_first().ok_or(USAGE)?;
    let mut words = Vec::new();
    let mut options: Vec<(&str, &String)> = Vec::new();
    let mut it = rest.iter();
    while let Some(arg) = it.next() {
        if arg.starts_with("--") {
            let value = it.next().ok_or_else(|| format!("{arg} needs a value"))?;
            options.push((arg, value));
        } else {
            words.push(arg);
        }
    }
    let all = |name: &str| -> Vec<String> {
        options
            .iter()
            .filter(|(k, _)| *k == name)
            .map(|(_, v)| (*v).clone())
            .collect()
    };
    let one = |name: &str| all(name).pop();
    let known: &[&str] = match sub.as_str() {
        "generate" => &["--purpose", "--owner", "--days"],
        "rotate" => &["--grace"],
        "revoke" => &["--key", "--digest", "--reason", "--by"],
        _ => return Err(USAGE.into()),
    };
    if let Some((k, _)) = options.iter().find(|(k, _)| !known.contains(k)) {
        return Err(format!("unknown option `{k}`; {USAGE}"));
    }
    match (sub.as_str(), words.as_slice()) {
        ("generate", []) => Ok(Keys::Generate {
            purpose: one("--purpose")
                .as_deref()
                .and_then(crate::module::Purpose::parse)
                .ok_or(USAGE)?,
            owner: one("--owner"),
            days: one("--days").map(|d| number("--days", &d)).transpose()?,
        }),
        ("rotate", [key]) => Ok(Keys::Rotate {
            key: (*key).clone(),
            grace: one("--grace")
                .map(|d| number::<u64>("--grace", &d))
                .transpose()?
                .map_or(crate::keys::GRACE, |d| d * 86_400),
        }),
        ("revoke", []) => Ok(Keys::Revoke {
            keys: all("--key"),
            digests: all("--digest"),
            reason: one("--reason").ok_or(USAGE)?,
            by: one("--by"),
        }),
        _ => Err(USAGE.into()),
    }
}

/// How long a module's load, or the install of `review --files`, may take
/// unless `--deadline` says otherwise.
pub const LOAD_TIME: Duration = Duration::from_secs(60);

fn parse_module(args: &[String]) -> Result<Module, String> {
    const USAGE: &str = "usage: rhizo module load <file> [--unsigned] [--deadline <time>], module list, module check, \
                         module unload <name>[@<version>] [--kill], module resign <file> \
                         [--key <id>], module build <lock> --name <n> --version <v> \
                         [--twice] [--import <m,...>] [--out <dir>] [--offline] \
                         [--proxy-can-change-my-files], \
                         module review <file> [--files [--deadline <time>]], module approve <file> [--key <id>], \
                         or module request";
    if let Some(command @ ("load" | "review")) = args.first().map(String::as_str) {
        let option = if command == "load" {
            "--unsigned"
        } else {
            "--files"
        };
        let (rest, deadline) = valued(&args[1..], "--deadline")?;
        let (given, files): (Vec<_>, Vec<_>) = rest.iter().partition(|a| *a == option);
        let ([file], 0..=1) = (files.as_slice(), given.len()) else {
            return Err(USAGE.into());
        };
        if file.starts_with("--") {
            return Err(format!("unknown option `{file}`; {USAGE}"));
        }
        let given = !given.is_empty();
        if command == "review" && deadline.is_some() && !given {
            return Err(format!("--deadline needs --files; {USAGE}"));
        }
        let deadline = deadline.as_deref().map(crate::tree::time).transpose()?;
        let deadline = deadline.map_or(LOAD_TIME, Duration::from_nanos);
        let file = PathBuf::from(file);
        return Ok(match command {
            "load" => Module::Load {
                file,
                unsigned: given,
                deadline,
            },
            _ => Module::Review {
                file,
                files: given,
                deadline,
            },
        });
    }
    let words: Vec<&str> = args.iter().map(String::as_str).collect();
    Ok(match words.as_slice() {
        ["list"] => Module::List,
        ["check"] => Module::Check,
        ["request"] => Module::Request,
        ["unload", rest @ ..] => {
            let kill = rest.contains(&"--kill");
            let names: Vec<&&str> = rest.iter().filter(|w| **w != "--kill").collect();
            let [name] = names.as_slice() else {
                return Err(USAGE.into());
            };
            if name.starts_with("--") {
                return Err(format!("unknown option `{name}`; {USAGE}"));
            }
            let (name, version) = match name.split_once('@') {
                Some((n, v)) => (n, Some(v.to_string())),
                None => (**name, None),
            };
            Module::Unload {
                name: name.into(),
                version,
                kill,
            }
        }
        ["resign", file] => Module::Resign {
            file: PathBuf::from(file),
            key: None,
        },
        ["resign", file, "--key", key] => Module::Resign {
            file: PathBuf::from(file),
            key: Some(key.to_string()),
        },
        ["approve", file] => Module::Approve {
            file: PathBuf::from(file),
            key: None,
        },
        ["approve", file, "--key", key] => Module::Approve {
            file: PathBuf::from(file),
            key: Some(key.to_string()),
        },
        ["build", lock, rest @ ..] if !lock.starts_with("--") => {
            let mut o = crate::build::Options {
                lock: PathBuf::from(lock),
                name: String::new(),
                version: String::new(),
                twice: false,
                imports: Vec::new(),
                out: PathBuf::from("."),
                proxy: crate::proxy::Terms::default(),
            };
            let mut it = rest.iter();
            while let Some(&flag) = it.next() {
                match flag {
                    "--twice" => o.twice = true,
                    "--offline" => o.proxy.offline = true,
                    crate::proxy::OPEN_FILES => o.proxy.open_files = true,
                    "--name" | "--version" | "--import" | "--out" => {
                        let value = *it
                            .next()
                            .ok_or_else(|| format!("{flag} needs a value; {USAGE}"))?;
                        match flag {
                            "--name" => o.name = value.into(),
                            "--version" => o.version = value.into(),
                            "--import" => {
                                o.imports = value.split(',').map(String::from).collect();
                            }
                            _ => o.out = PathBuf::from(value),
                        }
                    }
                    _ => return Err(format!("unknown option `{flag}`; {USAGE}")),
                }
            }
            if o.name.is_empty() || o.version.is_empty() {
                return Err(format!("module build needs --name and --version; {USAGE}"));
            }
            Module::Build(o)
        }
        _ => return Err(USAGE.into()),
    })
}

fn parse_proxy(args: &[String]) -> Result<Command, String> {
    const USAGE: &str = "usage: rhizo proxy --lock <file> [--listen <addr:port>] [--build <id>] [--offline] \
         [--proxy-can-change-my-files]";
    let (mut lock, mut listen, mut build) = (None, "127.0.0.1:0".to_string(), "build".to_string());
    let mut terms = crate::proxy::Terms::default();
    let mut it = args.iter();
    while let Some(flag) = it.next() {
        let switch = match flag.as_str() {
            "--offline" => Some(&mut terms.offline),
            crate::proxy::OPEN_FILES => Some(&mut terms.open_files),
            _ => None,
        };
        if let Some(switch) = switch {
            *switch = true;
            continue;
        }
        let value = it
            .next()
            .ok_or_else(|| format!("{flag} needs a value; {USAGE}"))?;
        match flag.as_str() {
            "--lock" => lock = Some(PathBuf::from(value)),
            "--listen" => listen.clone_from(value),
            "--build" => build.clone_from(value),
            _ => return Err(format!("unknown option `{flag}`; {USAGE}")),
        }
    }
    Ok(Command::Proxy {
        lock: lock.ok_or(USAGE)?,
        listen: listen
            .parse()
            .map_err(|_| format!("--listen: `{listen}` is not an address and port"))?,
        build,
        terms,
    })
}

fn parse_accel(args: &[String]) -> Result<Command, String> {
    const USAGE: &str = "usage: rhizo accel serve --key-file <file> [--listen <addr>] \
                         [--engine fake|llama|api [--mem <size>] [--server <url> \
                         --model <file|name>] [--api-key-env <var>] \
                         [--lifetime short|long]]...";
    let rest = match args.split_first().map(|(sub, rest)| (sub.as_str(), rest)) {
        Some(("serve", rest)) => rest,
        Some(("ls", [])) => return Ok(Command::AccelLs),
        _ => return Err(USAGE.into()),
    };
    // Each `--engine` starts the options of an engine of its own; options
    // before the first are the first engine's.
    let mut listen = "127.0.0.1:7070".to_string();
    let mut key_file = None;
    let mut groups: Vec<(String, Vec<(String, String)>)> = vec![("fake".into(), Vec::new())];
    let mut named = false;
    let mut it = rest.iter();
    while let Some(flag) = it.next() {
        let value = it.next().ok_or_else(|| format!("{flag} needs a value"))?;
        match flag.as_str() {
            "--listen" => listen.clone_from(value),
            "--key-file" => key_file = Some(PathBuf::from(value)),
            "--engine" if named => groups.push((value.clone(), Vec::new())),
            "--engine" => {
                groups[0].0.clone_from(value);
                named = true;
            }
            _ => groups
                .last_mut()
                .expect("one engine at least")
                .1
                .push((flag.clone(), value.clone())),
        }
    }
    let engines = groups
        .into_iter()
        .map(|(name, options)| engine(&name, &options).map_err(|e| format!("{e}; {USAGE}")))
        .collect::<Result<_, _>>()?;
    Ok(Command::AccelServe(AccelServe {
        listen,
        key_file: key_file.ok_or(USAGE)?,
        engines,
    }))
}

/// Engine `name` with its `options`.
fn engine(name: &str, options: &[(String, String)]) -> Result<Engine, String> {
    let (mut mem, mut server, mut model) = (1u64 << 30, None, None);
    let (mut key_env, mut long) = (None, None);
    for (flag, value) in options {
        match flag.as_str() {
            "--mem" => mem = crate::tree::size(value)?,
            "--server" => server = Some(value.clone()),
            "--model" => model = Some(value.clone()),
            "--api-key-env" => key_env = Some(value.clone()),
            "--lifetime" => {
                long = Some(match value.as_str() {
                    "short" => false,
                    "long" => true,
                    _ => return Err("--lifetime short or long".into()),
                });
            }
            other => return Err(format!("unknown option `{other}`")),
        }
    }
    Ok(match (name, server, model, key_env, long) {
        ("fake", None, None, None, None) => Engine::Fake { mem },
        ("llama", Some(server), Some(model), None, None) => Engine::Llama {
            server,
            model: PathBuf::from(model),
        },
        ("api", Some(server), Some(model), Some(key_env), long) => Engine::Api {
            server,
            model,
            key_env,
            long: long.unwrap_or(false),
        },
        _ => return Err(format!("engine `{name}` with these options")),
    })
}

fn parse_up(args: &[String]) -> Result<Up, String> {
    let mut up = Up {
        vmm: None,
        arch: host_arch(),
        memory_mib: 256,
        cpus: 1,
        accel: Accel::Auto,
        kernel: None,
        pin: false,
        production: false,
        clear_buffers: false,
        unlimited: false,
        floor: crate::floor::Options::default(),
        accelerator: None,
        store: None,
        store_size: None,
    };
    let mut it = args.iter();
    while let Some(flag) = it.next() {
        if flag == "--pin" {
            up.pin = true;
            continue;
        }
        if flag == "--production" {
            up.production = true;
            continue;
        }
        if flag == "--clear-buffers" {
            up.clear_buffers = true;
            continue;
        }
        if flag == "--unlimited" {
            up.unlimited = true;
            continue;
        }
        let value = it.next().ok_or_else(|| format!("{flag} needs a value"))?;
        match flag.as_str() {
            "--vmm" => up.vmm = Some(value.clone()),
            "--arch" => up.arch = Arch::parse(value)?,
            "--memory" => up.memory_mib = number("--memory", value)?,
            "--cpus" => up.cpus = number("--cpus", value)?,
            "--accel" => up.accel = Accel::parse(value)?,
            "--kernel" => up.kernel = Some(PathBuf::from(value)),
            "--store" => up.store = Some(PathBuf::from(value)),
            "--store-size" => up.store_size = Some(size("--store-size", value)?),
            "--accelerator" if value == "fake" => up.accelerator = Some(value.clone()),
            "--accelerator" => {
                return Err(format!(
                    "--accelerator {value}: only `fake` for now (the other engines through \
                     `rhizo accel serve`, phase B)"
                ));
            }
            other if up.floor.take(other, value)? => {}
            other => return Err(format!("unknown option `{other}` for `up`")),
        }
    }
    if up.memory_mib < 64 || up.cpus == 0 {
        return Err("the VM needs at least 64 MiB and one CPU".into());
    }
    if up.store_size.is_some() && up.store.is_none() {
        return Err("--store-size goes with --store".into());
    }
    Ok(up)
}

fn parse_web(args: &[String]) -> Result<Web, String> {
    let mut args = args.to_vec();
    let mut taken = |flag: &str| {
        let Some(at) = args.iter().position(|a| a == flag) else {
            return Ok(None);
        };
        let value = args.get(at + 1).cloned();
        let value = value.ok_or_else(|| format!("{flag} needs a value"))?;
        args.drain(at..at + 2);
        Ok::<_, String>(Some(value))
    };
    let port = match taken("--port")? {
        None => 7446,
        Some(value) => match value.parse() {
            Ok(port) if port > 0 => port,
            _ => return Err(format!("--port: `{value}` is no port")),
        },
    };
    let lan = match taken("--lan")? {
        None => None,
        Some(value) => match value.parse() {
            Ok(address) => Some(address),
            Err(_) => return Err(format!("--lan: `{value}` is no IPv4 address")),
        },
    };
    let chat = parse_chat(&args).map_err(|e| e.replace("rhizo chat", "rhizo web"))?;
    Ok(Web { chat, port, lan })
}

/// What `--steps` takes.
const STEPS: std::ops::RangeInclusive<u32> = 4..=200;

const WRITE: &str = "usage: rhizo write <sheet> <checks> --llm http://HOST:PORT --model NAME";

fn parse_chat(args: &[String]) -> Result<Chat, String> {
    const USAGE: &str = "usage: rhizo chat --llm http://HOST:PORT --model NAME \
                         [--tools none|bun|python] [--tools-memory SIZE] [--tools-cpus N] [--yes] \
                         [--steps N] [--agent static|python], or rhizo chat <id>";
    let (mut llm, mut model, mut python, mut tools) = (None, None, false, None);
    let (mut size, mut yes, mut apart) = (tools::SIZE, false, None);
    let mut steps = None;
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        let mut value = |flag: &str| {
            it.next()
                .cloned()
                .ok_or_else(|| format!("{flag} needs a value"))
        };
        match arg.as_str() {
            "--llm" => llm = Some(value("--llm")?),
            "--model" => model = Some(value("--model")?),
            "--tools" => match value("--tools")?.as_str() {
                "none" => tools = Some(Agent::Bare),
                word => {
                    let language = tools::Language::called(word);
                    let language = language
                        .ok_or_else(|| format!("--tools: none, bun or python, not `{word}`"))?;
                    tools = Some(Agent::Apart {
                        language,
                        size,
                        yes,
                    });
                }
            },
            "--tools-memory" => {
                apart = Some("--tools-memory");
                size.memory = self::size("--tools-memory", &value("--tools-memory")?)?;
            }
            "--tools-cpus" => {
                apart = Some("--tools-cpus");
                let cpus = value("--tools-cpus")?;
                size.cpus = cpu_max(&cpus)
                    .map_err(|_| format!("--tools-cpus {cpus}: a number of CPUs, such as 1.5"))?;
            }
            "--steps" => match value("--steps")?.parse() {
                Ok(n) if STEPS.contains(&n) => steps = Some(n),
                _ => {
                    let (least, most) = (STEPS.start(), STEPS.end());
                    return Err(format!("--steps: a number from {least} to {most}"));
                }
            },
            "--yes" => (apart, yes) = (Some("--yes"), true),
            "--agent" => {
                python = match value("--agent")?.as_str() {
                    "static" => false,
                    "python" => true,
                    other => return Err(format!("--agent: static or python, not `{other}`")),
                }
            }
            id if args.len() == 1 => return Ok(Chat::Cell(number("cell", id)?)),
            other => return Err(format!("unexpected `{other}`; {USAGE}")),
        }
    }
    match (llm, model) {
        (Some(llm), Some(model)) if !model.is_empty() && !model.contains(char::is_whitespace) => {
            let agent = match (python, tools) {
                (true, Some(_)) => {
                    return Err("--tools is for the static agent, not --agent python".into());
                }
                (true, None) => Agent::Python,
                (false, Some(Agent::Apart { language, .. })) => Agent::Apart {
                    language,
                    size,
                    yes,
                },
                (false, tools) => tools.unwrap_or(Agent::Static),
            };
            if let (Some(option), false) = (apart, matches!(agent, Agent::Apart { .. })) {
                return Err(format!("{option} needs --tools bun or python"));
            }
            if steps.is_some() && agent == Agent::Python {
                return Err("--steps is for the static agent, not --agent python".into());
            }
            Ok(Chat::New {
                llm,
                model,
                agent,
                steps,
            })
        }
        (Some(_), Some(_)) => Err("the model's name cannot be empty or hold spaces".into()),
        _ => Err(USAGE.into()),
    }
}

/// `value` of option `flag`: `256M`, `2G`, `64K` or bytes.
pub fn size(flag: &str, value: &str) -> Result<u64, String> {
    crate::tree::size(value).map_err(|_| format!("{flag} {value}: a size such as 256M or 2G"))
}

/// What an accelerator handle reserves unless told otherwise.
fn default_accel_budget() -> rhizo_control::AccelBudget {
    rhizo_control::AccelBudget {
        mem: 256 << 20,
        kv_host: 0,
        time: 1000,
        sessions: 4,
    }
}

/// Sets the part of `budget` that `--accel-mem`, `--accel-time`,
/// `--accel-sessions` or `--accel-kv` (`flag`) names to `value`.
fn accel_budget_flag(
    budget: &mut rhizo_control::AccelBudget,
    flag: &str,
    value: &str,
) -> Result<(), String> {
    match flag {
        "--accel-mem" => budget.mem = crate::tree::size(value)?,
        "--accel-kv" => budget.kv_host = crate::tree::size(value)?,
        "--accel-sessions" => budget.sessions = number(flag, value)?,
        "--accel-time" => {
            let pct: u32 = number(flag, value.trim_end_matches('%'))?;
            if pct == 0 || pct > 100 {
                return Err(format!("--accel-time {value}: a share from 1% to 100%"));
            }
            budget.time = pct * 10;
        }
        _ => return Err(format!("unknown option `{flag}`")),
    }
    Ok(())
}

fn parse_run(args: &[String]) -> Result<Run, String> {
    let mut run = Run {
        turns: 3,
        ..Run::default()
    };
    let (mut accel, mut label) = (None, String::from("chat"));
    let mut budget = default_accel_budget();
    let mut image = crate::image::run::Image::default();
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        if run.publish.option(arg, &mut it)? {
            continue;
        }
        let mut value = |flag: &str| {
            it.next()
                .cloned()
                .ok_or_else(|| format!("{flag} needs a value"))
        };
        match arg.as_str() {
            "--" => {
                run.args.extend(it.by_ref().cloned());
                break;
            }
            "--accel" => {
                let spec = value("--accel")?;
                let (name, r) = spec
                    .split_once(':')
                    .filter(|(name, _)| !name.is_empty())
                    .ok_or_else(|| format!("--accel {spec}: expected NAME:RIGHTS"))?;
                accel = Some((name.to_string(), rights("--accel", "accelerator", r)?));
            }
            "--accel-label" => label = value("--accel-label")?,
            flag @ ("--accel-mem" | "--accel-sessions" | "--accel-time" | "--accel-kv") => {
                accel_budget_flag(&mut budget, flag, &value(flag)?)?;
            }
            "--volume" => run.volumes.push(crate::volume::given(&value("--volume")?)?),
            "--modules" => run.modules = Some(PathBuf::from(value("--modules")?)),
            "--image" => image.file = PathBuf::from(value("--image")?),
            "--entrypoint" => image.entrypoint = Some(value("--entrypoint")?),
            "--yes" => image.yes = true,
            "--dns" => {
                let server = value("--dns")?;
                let bad = |_| format!("--dns {server}: expected an address, A.B.C.D");
                image.dns.push(server.parse().map_err(bad)?);
            }
            "--detach" | "-d" => run.detach = true,
            "--builder" => run.builder = true,
            "--cpu-profile" => {
                run.cpu_profile = match value("--cpu-profile")?.as_str() {
                    "host" => rhizo_control::CpuProfile::Host,
                    "baseline" => rhizo_control::CpuProfile::Baseline,
                    other => {
                        return Err(format!("--cpu-profile {other}: expected host or baseline"));
                    }
                }
            }
            "--transcript" => run.transcript = true,
            "--llm" => run.llm = Some(value("--llm")?),
            "--model" => run.model = Some(value("--model")?),
            "--turns" => run.turns = number("--turns", &value("--turns")?)?,
            "--env" => {
                let env = value("--env")?;
                if !env.contains('=') {
                    return Err(format!("--env {env}: expected NAME=VALUE"));
                }
                run.env.push(env);
            }
            "--file" => {
                let file = value("--file")?;
                let (path, contents) = file
                    .split_once('=')
                    .ok_or_else(|| format!("--file {file}: expected PATH=VALUE"))?;
                if !path.starts_with('/') {
                    return Err(format!("--file {file}: the path must be absolute"));
                }
                let contents = match contents.strip_prefix('@') {
                    Some(host) => FileValue::Host(PathBuf::from(host)),
                    None => FileValue::Text(contents.into()),
                };
                run.files.push((path.into(), contents));
            }
            flag if flag.starts_with("--") => {
                let value = value(flag)?;
                if !run.place.option(flag, &value)? {
                    return Err(format!("unknown option `{flag}` for `run`"));
                }
            }
            word if run.template.is_empty() => run.template = word.into(),
            word => run.args.push(word.into()),
        }
    }
    let of_a_file = !image.file.as_os_str().is_empty();
    if !of_a_file && image != Default::default() {
        return Err("--entrypoint, --dns and --yes are for `run --image`".into());
    }
    if !of_a_file && run.template.is_empty() {
        return Err("usage: rhizo run <template> [options] [-- args...]".into());
    }
    run.publish.check()?;
    run.accel = accel.map(|(name, rights)| RunAccel {
        name,
        rights,
        label,
        budget,
    });
    if of_a_file {
        of_image(&mut run)?;
        run.image = Some(image);
        return Ok(run);
    }
    if run.template == "python-agent" {
        if run.llm.is_none() || run.model.is_none() {
            return Err("python-agent needs --llm http://HOST:PORT and --model NAME".into());
        }
        let model = run.model.as_deref().unwrap_or_default();
        if model.is_empty() || model.contains(char::is_whitespace) {
            return Err("the model's name cannot be empty or hold spaces".into());
        }
        if run.turns == 0 {
            return Err("--turns must be at least 1".into());
        }
        if !run.publish.ports.is_empty() {
            return Err("python-agent serves nothing: --publish is for other templates".into());
        }
        if !run.volumes.is_empty() {
            return Err("--volume is for other templates than python-agent".into());
        }
    } else if run.model.is_some() || run.transcript {
        return Err("--model and --transcript are for python-agent".into());
    } else if run.llm.is_some() && !run.place.egress.as_ref().is_some_and(|e| e.model) {
        return Err("--llm is for python-agent, or names the endpoint of --egress model".into());
    }
    Ok(run)
}

/// Checks `run`, of a saved image: no word before `--` is a template's name,
/// and a builder's files are not an image's.
fn of_image(run: &mut Run) -> Result<(), String> {
    let none = |given: bool, what: &str| match given {
        true => Err(format!("{what} does not go with --image")),
        false => Ok(()),
    };
    none(run.builder, "--builder")?;
    none(
        run.model.is_some() || run.transcript,
        "python-agent's --model or --transcript",
    )?;
    if run.llm.is_some() && !run.place.egress.as_ref().is_some_and(|e| e.model) {
        return Err("--llm names the endpoint of --egress model".into());
    }
    if !run.template.is_empty() {
        run.args.insert(0, std::mem::take(&mut run.template));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse_words(words: &str) -> Result<Args, String> {
        let args: Vec<String> = words.split_whitespace().map(String::from).collect();
        parse(&args)
    }

    fn command(words: &str) -> Command {
        parse_words(words).expect("parses").command
    }

    #[test]
    fn a_program_is_written_with_a_model() {
        let written = command("write a.toml b.toml --llm http://h:1 --model m");
        let (llm, model) = ("http://h:1".to_string(), "m".to_string());
        let (sheet, checks) = ("a.toml".into(), "b.toml".into());
        let expected = Command::Write {
            sheet,
            checks,
            llm,
            model,
        };
        assert_eq!(written, expected);
        for words in [
            "",
            "a b",
            "a b --llm http://h:1",
            "a b 3",
            "a b --llm http://h:1 --model m --tools none",
        ] {
            assert!(parse_words(&format!("write {words}")).is_err(), "{words}");
        }
    }

    /// `rhizo run --image` (design D1 of `add-images`).
    #[test]
    fn an_image_takes_the_words_of_a_run() {
        let run = |words: &str| match command(&format!("run --image a.tar {words}")) {
            Command::Run(run) => run,
            other => panic!("{other:?}"),
        };
        let r = run("--entrypoint node --dns 1.1.1.1 --dns 9.9.9.9 --env A=1 app -- -v");
        let image = r.image.unwrap();
        assert_eq!(image.file, PathBuf::from("a.tar"));
        assert_eq!(image.entrypoint.as_deref(), Some("node"));
        let servers: Vec<String> = image.dns.iter().map(|a| a.to_string()).collect();
        assert_eq!(servers, ["1.1.1.1", "9.9.9.9"]);
        assert_eq!(
            (r.args, r.template),
            (vec!["app".into(), "-v".into()], String::new())
        );
        let refused = |words: &str, error: &str| {
            assert_eq!(parse_words(&format!("run {words}")).unwrap_err(), error);
        };
        let all = "--accel fake:infer --volume data:/data --modules m.toml --cpu-profile baseline";
        let r = run(all);
        assert!(r.accel.is_some() && r.volumes.len() == 1 && r.modules.is_some());
        assert_eq!(r.cpu_profile, rhizo_control::CpuProfile::Baseline);
        let builder = "--builder does not go with --image";
        refused("--image a.tar --builder", builder);
        let name = "--dns one.one: expected an address, A.B.C.D";
        refused("--image a.tar --dns one.one", name);
        let only = "--entrypoint, --dns and --yes are for `run --image`";
        refused("hello --entrypoint x", only);
        refused("hello --dns 1.1.1.1", only);
        refused("hello --yes", only);
        assert!(!image.yes && run("--yes").image.unwrap().yes);
    }

    #[test]
    fn up_takes_the_vm_options() {
        let Command::Up(up) = command(
            "up --vmm firecracker --arch x86_64 --memory 512 --cpus 2 --accel tcg --kernel /k",
        ) else {
            panic!("not up");
        };
        assert_eq!(up.vmm.as_deref(), Some("firecracker"));
        assert_eq!(up.arch, Arch::X86_64);
        assert_eq!((up.memory_mib, up.cpus), (512, 2));
        assert_eq!(up.accel, Accel::Tcg);
        assert_eq!(up.kernel, Some(PathBuf::from("/k")));
        assert!(!up.pin);
        let Command::Up(pinned) = command("up --pin --cpus 4") else {
            panic!("not up");
        };
        assert!(pinned.pin && pinned.cpus == 4 && !pinned.production);
        let Command::Up(strict) = command("up --production") else {
            panic!("not up");
        };
        assert!(strict.production && !strict.clear_buffers);
        let Command::Up(clears) = command("up --clear-buffers --cpus 2") else {
            panic!("not up");
        };
        assert!(clears.clear_buffers && clears.cpus == 2 && !clears.unlimited);
        let Command::Up(all) = command("up --unlimited --cpus 2") else {
            panic!("not up");
        };
        assert!(all.unlimited && all.cpus == 2);
        let Command::Up(defaults) = command("up") else {
            panic!("not up");
        };
        assert_eq!((defaults.vmm, defaults.arch), (None, host_arch()));
        assert_eq!((defaults.memory_mib, defaults.cpus), (256, 1));
        assert!(parse_words("up --cpus 0").is_err());
        assert!(parse_words("up --memory lots").is_err());
        assert!(parse_words("up --vmm").is_err());
        assert!(parse_words("up --frobnicate 1").is_err());
    }

    #[test]
    fn module_commands_parse() {
        let m = |words: &str| match command(words) {
            Command::Module(m) => m,
            other => panic!("{other:?}"),
        };
        assert_eq!(
            m("module load np.rzmod --unsigned"),
            Module::Load {
                file: "np.rzmod".into(),
                unsigned: true,
                deadline: Duration::from_secs(60)
            }
        );
        assert_eq!(
            m("module load --deadline 2m np.rzmod"),
            Module::Load {
                file: "np.rzmod".into(),
                unsigned: false,
                deadline: Duration::from_secs(120)
            }
        );
        for bad in [
            "a b",
            "a --unsigned --unsigned",
            "a --deadline",
            "a --twice",
        ] {
            assert!(parse_words(&format!("module load {bad}")).is_err(), "{bad}");
        }
        for bad in ["a b", "a --deadline 2m", "a --unsigned"] {
            assert!(
                parse_words(&format!("module review {bad}")).is_err(),
                "{bad}"
            );
        }
        assert_eq!(
            m("module load np.rzmod"),
            Module::Load {
                file: "np.rzmod".into(),
                unsigned: false,
                deadline: Duration::from_secs(60)
            }
        );
        assert_eq!(m("module list"), Module::List);
        assert_eq!(m("module request"), Module::Request);
        assert_eq!(
            m(
                "module build lock.txt --name demo --version 1.0 --twice --import demo,json \
               --out mods --offline --proxy-can-change-my-files"
            ),
            Module::Build(crate::build::Options {
                lock: "lock.txt".into(),
                name: "demo".into(),
                version: "1.0".into(),
                twice: true,
                imports: vec!["demo".into(), "json".into()],
                out: "mods".into(),
                proxy: crate::proxy::Terms {
                    offline: true,
                    open_files: true,
                },
            })
        );
        assert!(parse_words("module build lock.txt --name demo").is_err());
        assert!(parse_words("module build lock.txt --name demo --version 1 --sdist").is_err());
        assert_eq!(m("module check"), Module::Check);
        assert_eq!(
            m("module unload net@1 --kill"),
            Module::Unload {
                name: "net".into(),
                version: Some("1".into()),
                kill: true
            }
        );
        assert_eq!(
            m("module unload net"),
            Module::Unload {
                name: "net".into(),
                version: None,
                kill: false
            }
        );
        assert_eq!(
            m("module resign np.rzmod --key 1122334455667788"),
            Module::Resign {
                file: "np.rzmod".into(),
                key: Some("1122334455667788".into())
            }
        );
        assert_eq!(
            m("module review demo-1.0.rzmod"),
            Module::Review {
                file: "demo-1.0.rzmod".into(),
                files: false,
                deadline: LOAD_TIME
            }
        );
        assert_eq!(
            m("module review demo-1.0.rzmod --files"),
            Module::Review {
                file: "demo-1.0.rzmod".into(),
                files: true,
                deadline: LOAD_TIME
            }
        );
        assert_eq!(
            m("module review --files --deadline 2m demo-1.0.rzmod"),
            Module::Review {
                file: "demo-1.0.rzmod".into(),
                files: true,
                deadline: Duration::from_secs(120)
            }
        );
        assert_eq!(
            m("module approve demo-1.0.rzmod"),
            Module::Approve {
                file: "demo-1.0.rzmod".into(),
                key: None
            }
        );
        assert_eq!(
            m("module approve demo-1.0.rzmod --key 1122334455667788"),
            Module::Approve {
                file: "demo-1.0.rzmod".into(),
                key: Some("1122334455667788".into())
            }
        );
        for bad in [
            "module",
            "module review",
            "module approve",
            "module request x",
            "module approve a.rzmod --key",
            "module unload",
            "module unload a b",
            "module unload --force",
            "module resign",
            "module what",
        ] {
            assert!(parse_words(bad).is_err(), "{bad}");
        }
        let Command::Run(run) = command("run asker --modules agent.toml -- root") else {
            panic!("not run");
        };
        assert_eq!(run.modules, Some(PathBuf::from("agent.toml")));
        assert_eq!(run.args, ["root"]);
    }

    #[test]
    fn keys_commands_parse() {
        use crate::module::Purpose;
        assert_eq!(
            command("keys generate --purpose revocation --owner ops --days 90"),
            Command::Keys(Keys::Generate {
                purpose: Purpose::Revocation,
                owner: Some("ops".into()),
                days: Some(90),
            })
        );
        assert_eq!(
            command("keys rotate 1122334455667788"),
            Command::Keys(Keys::Rotate {
                key: "1122334455667788".into(),
                grace: 30 * 86_400,
            })
        );
        assert_eq!(
            command("keys rotate 1122334455667788 --grace 7"),
            Command::Keys(Keys::Rotate {
                key: "1122334455667788".into(),
                grace: 7 * 86_400,
            })
        );
        assert_eq!(
            command("keys revoke --key a --digest b --key c --reason stolen --by d"),
            Command::Keys(Keys::Revoke {
                keys: vec!["a".into(), "c".into()],
                digests: vec!["b".into()],
                reason: "stolen".into(),
                by: Some("d".into()),
            })
        );
        for bad in [
            "keys",
            "keys generate",
            "keys generate --purpose other",
            "keys rotate",
            "keys rotate a --days 3",
            "keys revoke --key a",
            "keys sign f",
        ] {
            assert!(parse_words(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn audit_takes_its_filters() {
        assert_eq!(command("audit verify"), Command::AuditVerify);
        assert_eq!(
            command("audit tail --cell 3 --kind scope-denied -f"),
            Command::AuditTail {
                filter: crate::audit::Filter {
                    cell: Some(3),
                    domain: None,
                    kind: Some(rhizo_control::audit::Kind::Scope),
                },
                follow: true,
            }
        );
        assert!(parse_words("audit tail --kind nothing").is_err());
        assert!(parse_words("audit tail --cell").is_err());
        assert!(parse_words("audit verify now").is_err());
        assert!(parse_words("audit").is_err());
    }

    #[test]
    fn the_state_comes_first() {
        let args = parse_words("--state /tmp/r ps").unwrap();
        assert_eq!(args.state, Some(PathBuf::from("/tmp/r")));
        assert_eq!(args.command, Command::Ps);
        assert_eq!(command(""), Command::Help(USAGE.into()));
    }

    #[test]
    fn a_command_prints_its_own_help() {
        let help = |words: &str| match command(words) {
            Command::Help(text) => text,
            other => panic!("`{words}` is {other:?}"),
        };
        assert_eq!(help("--help"), USAGE);

        let up = help("--state /tmp/r up --cpus 2 --help");
        assert!(up.contains("\n  up [options] "), "{up}");
        assert!(up.contains("--clear-buffers"), "{up}");
        assert!(up.contains("--index <host:port>"), "past the blank line");
        assert!(!up.contains("\n  run "), "{up}");

        let module = help("module -h");
        assert!(module.contains("\n  module load "), "{module}");
        assert!(module.contains("\n  module build "), "{module}");
        let load = help("module load --help");
        assert!(load.contains("--unsigned"), "{load}");
        assert!(!load.contains("module build"), "{load}");

        let down = help("down --help");
        assert!(down.ends_with("\n  down                       Power the VM off\n"));

        // After `--` the words are the cell's.
        let Command::Run(run) = command("run python -- --help") else {
            panic!("a cell to run");
        };
        assert_eq!(run.args, ["--help"]);
        assert!(parse_words("nothing --help").is_err());
    }

    #[test]
    fn cell_commands_take_identifiers() {
        let fork = |id, n| Command::Fork {
            id,
            n,
            place: Place::default(),
        };
        assert_eq!(command("fork 3"), fork(3, 1));
        assert_eq!(command("fork 3 4"), fork(3, 4));
        assert_eq!(command("suspend 7"), Command::Suspend(7));
        assert_eq!(command("resume 7"), Command::Resume(7));
        assert_eq!(command("attach 7"), Command::Attach(7));
        assert_eq!(command("freeze 7"), Command::Freeze(7));
        assert_eq!(
            command("save 7 agent.rhz"),
            Command::Save {
                id: 7,
                file: "agent.rhz".into(),
                tree: false,
                views: false,
                track: false,
                since: None,
            }
        );
        for words in ["save 7 agent.rhz --tree", "save --tree 7 agent.rhz"] {
            assert_eq!(
                command(words),
                Command::Save {
                    id: 7,
                    file: "agent.rhz".into(),
                    tree: true,
                    views: false,
                    track: false,
                    since: None,
                }
            );
        }
        for words in [
            "save 7 agent.rhz --tree --with-views",
            "save 7 agent.rhz --with-views --with-views",
            "save 7",
        ] {
            assert!(parse_words(words).is_err(), "{words}");
        }
        for words in [
            "save 7 agent.rhz --with-views",
            "save --with-views 7 agent.rhz",
        ] {
            assert_eq!(
                command(words),
                Command::Save {
                    id: 7,
                    file: "agent.rhz".into(),
                    tree: false,
                    views: true,
                    track: false,
                    since: None,
                }
            );
        }
        // Tracked and diff saves (change `diff-save`): --since tracks too.
        let saved = |track, since: Option<&str>| Command::Save {
            id: 7,
            file: "agent.rhz".into(),
            tree: false,
            views: false,
            track,
            since: since.map(PathBuf::from),
        };
        assert_eq!(command("save 7 agent.rhz --track"), saved(true, None));
        for words in [
            "save 7 agent.rhz --since base.rhz",
            "save --since base.rhz 7 agent.rhz --track",
        ] {
            assert_eq!(command(words), saved(true, Some("base.rhz")));
        }
        for words in [
            "save 7 agent.rhz --track --track",
            "save 7 agent.rhz --since",
            "save 7 agent.rhz --since a --since b",
            "save 7 agent.rhz --track --tree",
            "save 7 agent.rhz --since base.rhz --with-views",
        ] {
            assert!(parse_words(words).is_err(), "{words}");
        }
        let Command::Load { base, .. } = command("load agent.rhz --base saves") else {
            panic!("not a load");
        };
        assert_eq!(base, Some(PathBuf::from("saves")));
        assert!(parse_words("load agent.rhz --base").is_err());
        for words in ["load agent.rhz --template", "load --template agent.rhz"] {
            assert_eq!(
                command(words),
                Command::Load {
                    file: "agent.rhz".into(),
                    template: true,
                    base: None,
                    place: Place::default(),
                    bind: Vec::new(),
                    bind_accel: Vec::new(),
                    bind_volume: Vec::new(),
                    publish: Default::default(),
                }
            );
        }
        assert_eq!(
            command("load agent.rhz"),
            Command::Load {
                file: "agent.rhz".into(),
                template: false,
                base: None,
                place: Place::default(),
                bind: Vec::new(),
                bind_accel: Vec::new(),
                bind_volume: Vec::new(),
                publish: Default::default(),
            }
        );
        let Command::Load { publish, place, .. } =
            command("load agent.rhz --publish 8080:80 --label web --publish 9090:90")
        else {
            panic!("not a load");
        };
        assert_eq!(publish.ports.len(), 2);
        assert_eq!(place.label.as_deref(), Some("web"));
        for words in [
            "load agent.rhz --template --publish 8080:80",
            "load agent.rhz --publish-beyond-this-host",
            "run hello --publish-beyond-this-host",
            "run python-agent --llm http://h:1 --model m --publish 8080:80",
        ] {
            assert!(parse_words(words).is_err(), "{words}");
        }
        let Command::Run(run) = command("run server --publish 8080:80 -- 80 --publish 1:1") else {
            panic!("not a run");
        };
        assert_eq!(run.publish.ports.len(), 1);
        assert_eq!(run.args, ["80", "--publish", "1:1"], "the cell's own");
        // Accelerator handles for its model sessions (protocol 6), each
        // reserving what the `--accel-*` options say.
        let Command::Load {
            bind, bind_accel, ..
        } = command(
            "load agent.rhz --bind tools=3 --bind-accel chat=fake --accel-mem 1G --accel-kv 64M \
             --bind-accel draft=gpu",
        )
        else {
            panic!("not a load");
        };
        assert_eq!(bind, [bound("tools", 3, OBSERVE)]);
        let budget = rhizo_control::AccelBudget {
            mem: 1 << 30,
            kv_host: 64 << 20,
            ..default_accel_budget()
        };
        let handle = |label: &str, accel: &str| rhizo_control::AccelGrant {
            accel: accel.into(),
            rights: rhizo_control::rights::INFER,
            label: label.into(),
            budget,
        };
        assert_eq!(bind_accel, [handle("chat", "fake"), handle("draft", "gpu")]);
        for refused in [
            "load agent.rhz --bind-accel chat",
            "load agent.rhz --bind-accel =fake",
            "load agent.rhz --bind-accel chat=",
            "load agent.rhz --bind-accel",
            "load agent.rhz --accel-mem 1G",
            "load agent.rhz --template --bind-accel chat=fake",
            "load agent.rhz --bind-accel chat=fake --accel-time 0%",
            "load agent.rhz --bind-accel chat=fake --accel-kv 20000000000G",
            "load agent.rhz --bind-accel chat=fake --accel-kv lots",
        ] {
            assert!(parse_words(refused).is_err(), "{refused}");
        }
        assert!(parse_words("save 7").is_err());
        assert!(parse_words("save x f").is_err());
        assert!(parse_words("save 7 f --tree --tree").is_err());
        assert!(parse_words("save 7 --tree").is_err());
        assert!(parse_words("load").is_err());
        assert!(parse_words("load a b").is_err());
        assert_eq!(command("kill 7"), Command::Kill(7));
        assert_eq!(command("down"), Command::Down);
        assert_eq!(
            command("snapshot upgrade old.rhz new.rhz"),
            Command::SnapshotUpgrade {
                input: "old.rhz".into(),
                output: "new.rhz".into()
            }
        );
        assert!(parse_words("snapshot upgrade old.rhz").is_err());
        assert!(parse_words("snapshot downgrade a b").is_err());
        assert_eq!(command("list"), Command::Ps);
        assert!(parse_words("kill").is_err());
        assert!(parse_words("kill x").is_err());
        assert!(parse_words("fork 1 2 3").is_err());
        assert!(parse_words("teleport 1").is_err());
    }

    /// The options about volumes, protocol 16: read-only unless told.
    #[test]
    fn volume_options_parse() {
        use rhizo_control::{Grantable, rights};
        let Command::Up(up) = command("up --store /s.img --store-size 2G") else {
            panic!("not up");
        };
        assert_eq!(up.store, Some(PathBuf::from("/s.img")));
        assert_eq!(up.store_size, Some(2 << 30));
        assert!(parse_words("up --store-size 2G").is_err());
        let Command::Run(run) = command("run hello --volume a:/a --volume b:/b:rw -- --volume")
        else {
            panic!("not run");
        };
        let writes: Vec<bool> = run.volumes.iter().map(|v| v.write).collect();
        assert_eq!((writes, run.args.len()), (vec![false, true], 1));
        let agent = "run python-agent --llm http://h:1 --model m --volume a:/a";
        assert!(parse_words(agent).is_err());
        let Command::Load { bind_volume, .. } = command("load f --bind-volume l=data:rw") else {
            panic!("not load");
        };
        assert_eq!((bind_volume.len(), bind_volume[0].write), (1, true));
        assert!(parse_words("load f --template --bind-volume l=data").is_err());
        for (words, given, named) in [
            ("", rights::READ, "data"),
            (" --rights read,write --label l", rights::VOLUME, "l"),
        ] {
            assert_eq!(
                command(&format!("grant volume data --to 3 --at /v{words}")),
                Command::Grant {
                    to: 3,
                    object: Grantable::Volume {
                        name: b"data".to_vec(),
                        at: b"/v".to_vec(),
                    },
                    rights: given,
                    label: named.into(),
                }
            );
        }
        for bad in [
            "grant volume data --to 3",
            "grant volume data --to 3 --at v",
            "grant volume data --at /v",
            "grant volume data --to 3 --at /v --rights observe",
            "grant cell 2 --to 3 --at /v --rights observe --label l",
        ] {
            assert!(parse_words(bad).is_err(), "{bad}");
        }
    }

    /// `up --accelerator` and `run --accel` (protocol 6): the handle's
    /// rights by name, its label, and its budget with defaults.
    #[test]
    fn accelerators_take_their_options() {
        let Command::Up(up) = command("up --accelerator fake") else {
            panic!("not up");
        };
        assert_eq!(up.accelerator.as_deref(), Some("fake"));
        assert!(parse_words("up --accelerator gpu0").is_err());
        let Command::Run(run) = command(
            "run accel --accel fake:infer,stats --accel-mem 1G --accel-time 50% \
             --accel-sessions 2 -- chat",
        ) else {
            panic!("not run");
        };
        let accel = run.accel.expect("a handle");
        assert_eq!(accel.name, "fake");
        assert_eq!(
            accel.rights,
            rhizo_control::rights::INFER | rhizo_control::rights::STATS
        );
        assert_eq!(accel.label, "chat");
        assert_eq!(
            accel.budget,
            rhizo_control::AccelBudget {
                mem: 1 << 30,
                kv_host: 0,
                time: 500,
                sessions: 2,
            }
        );
        assert_eq!(run.args, ["chat"]);
        let Command::Run(run) = command("run accel --accel fake:infer --accel-label a") else {
            panic!("not run");
        };
        let accel = run.accel.expect("a handle");
        assert_eq!((accel.label.as_str(), accel.budget.mem), ("a", 256 << 20));
        assert_eq!(
            accel.budget.kv_host, 0,
            "no KV kept in snapshots unless asked"
        );
        let Command::Run(run) = command("run accel --accel fake:infer --accel-kv 64M") else {
            panic!("not run");
        };
        assert_eq!(run.accel.expect("a handle").budget.kv_host, 64 << 20);
        assert!(parse_words("run accel --accel fake:infer --accel-kv 20000000000G").is_err());
        let Command::Grant {
            object: rhizo_control::Grantable::Accel { budget, .. },
            ..
        } = command("grant accel 1 --to 7 --rights infer --label chat --accel-kv 1G")
        else {
            panic!("not a grant");
        };
        assert_eq!(budget.kv_host, 1 << 30);
        let Command::Run(run) = command("run hello") else {
            panic!("not run");
        };
        assert_eq!(run.accel, None, "no handle unless asked");
        for bad in [
            "run accel --accel fake",
            "run accel --accel :infer",
            "run accel --accel fake:observe",
            "run accel --accel fake:infer --accel-time 0%",
            "run accel --accel fake:infer --accel-time 150%",
        ] {
            assert!(parse_words(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn accel_serve_parses_its_engines() {
        assert_eq!(
            command("accel serve --key-file k"),
            Command::AccelServe(AccelServe {
                listen: "127.0.0.1:7070".into(),
                key_file: "k".into(),
                engines: vec![Engine::Fake { mem: 1 << 30 }],
            })
        );
        assert_eq!(
            command("accel serve --key-file k --engine fake --mem 64M --listen 0.0.0.0:9"),
            Command::AccelServe(AccelServe {
                listen: "0.0.0.0:9".into(),
                key_file: "k".into(),
                engines: vec![Engine::Fake { mem: 64 << 20 }],
            })
        );
        assert_eq!(
            command("accel serve --key-file k --engine llama --server http://h:8 --model m.gguf"),
            Command::AccelServe(AccelServe {
                listen: "127.0.0.1:7070".into(),
                key_file: "k".into(),
                engines: vec![Engine::Llama {
                    server: "http://h:8".into(),
                    model: "m.gguf".into(),
                }],
            })
        );
        assert!(parse_words("accel serve --key-file k --engine llama --model m.gguf").is_err());
        assert!(parse_words("accel serve --key-file k --engine fake --server http://h:8").is_err());
        assert!(parse_words("accel serve --key-file k --engine gpu").is_err());
        assert_eq!(
            command(
                "accel serve --key-file k --engine api --server http://h:8 --model m --api-key-env K"
            ),
            Command::AccelServe(AccelServe {
                listen: "127.0.0.1:7070".into(),
                key_file: "k".into(),
                engines: vec![Engine::Api {
                    server: "http://h:8".into(),
                    model: "m".into(),
                    key_env: "K".into(),
                    long: false,
                }],
            })
        );
        assert!(matches!(
            command(
                "accel serve --key-file k --engine api --server s --model m --api-key-env K --lifetime long"
            ),
            Command::AccelServe(AccelServe {
                ref engines,
                ..
            }) if matches!(engines[..], [Engine::Api { long: true, .. }])
        ));
        // Several engines, each with the options after its `--engine`.
        assert_eq!(
            command(
                "accel serve --key-file k --engine fake --mem 1M --engine api --server s --model m \
                     --api-key-env K --listen 0.0.0.0:9"
            ),
            Command::AccelServe(AccelServe {
                listen: "0.0.0.0:9".into(),
                key_file: "k".into(),
                engines: vec![
                    Engine::Fake { mem: 1 << 20 },
                    Engine::Api {
                        server: "s".into(),
                        model: "m".into(),
                        key_env: "K".into(),
                        long: false,
                    },
                ],
            })
        );
        assert!(
            parse_words(
                "accel serve --key-file k --engine api --server s --model m --engine fake \
                             --api-key-env K"
            )
            .is_err(),
            "options belong to their engine"
        );
        assert!(parse_words("accel serve --key-file k --engine api --server s --model m").is_err());
        assert!(
            parse_words(
                "accel serve --key-file k --engine llama --server s --model m --lifetime long"
            )
            .is_err()
        );
        assert!(
            parse_words(
                "accel serve --key-file k --engine api --server s --model m --api-key-env K --lifetime 1h"
            )
            .is_err()
        );
        assert!(parse_words("accel serve --key-file k --mem").is_err());
        assert_eq!(command("accel ls"), Command::AccelLs);
        assert!(parse_words("accel ls -l").is_err());
        // Whose VM it serves is never left out.
        assert!(parse_words("accel serve --engine fake").is_err());
    }

    /// `publish` and `withdraw` name a template; only `--attest` follows.
    #[test]
    fn publication_takes_a_template() {
        assert_eq!(
            command("publish 7"),
            Command::Publish {
                id: 7,
                attest: false
            }
        );
        assert_eq!(
            command("publish 7 --attest"),
            Command::Publish {
                id: 7,
                attest: true
            }
        );
        assert_eq!(command("withdraw 7"), Command::Withdraw(7));
        for bad in [
            "publish",
            "publish x",
            "publish 7 --attest-no-secrets",
            "publish 7 --attest more",
            "withdraw",
            "withdraw 7 8",
        ] {
            assert!(parse_words(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn run_takes_files_environment_and_arguments() {
        let Command::Run(run) = command(
            "run python --file /app/x.py=print(1) --file /data=@notes.txt --env A=1 -d -- -c x",
        ) else {
            panic!("not run");
        };
        assert_eq!(run.template, "python");
        assert_eq!(run.args, ["-c", "x"]);
        assert_eq!(
            run.files,
            [
                ("/app/x.py".into(), FileValue::Text("print(1)".into())),
                ("/data".into(), FileValue::Host("notes.txt".into())),
            ]
        );
        assert_eq!(run.env, ["A=1"]);
        assert!(run.detach);
        let Command::Run(hello) = command("run hello world") else {
            panic!("not run");
        };
        assert_eq!(
            (hello.template.as_str(), hello.args.as_slice()),
            ("hello", &["world".to_string()][..])
        );
        let Command::Run(builder) = command("run python --builder -- /app/rhizo_build.py") else {
            panic!("not run");
        };
        assert!(builder.builder && !hello.builder);
        let Command::Run(portable) = command("run hello --cpu-profile baseline") else {
            panic!("not run");
        };
        assert_eq!(portable.cpu_profile, rhizo_control::CpuProfile::Baseline);
        assert_eq!(hello.cpu_profile, rhizo_control::CpuProfile::Host);
        assert!(parse_words("run x --cpu-profile fast").is_err());
        assert!(parse_words("run x --cpu-profile").is_err());
        assert!(parse_words("run").is_err());
        assert!(parse_words("run x --file relative=1").is_err());
        assert!(parse_words("run x --file /nothing").is_err());
        assert!(parse_words("run x --env NOVALUE").is_err());
        assert!(parse_words("run x --bogus").is_err());
    }

    #[test]
    fn chat_starts_an_agent_or_talks_to_one() {
        assert_eq!(
            command("chat --llm http://127.0.0.1:8080 --model qwen2.5"),
            Command::Chat(Chat::New {
                llm: "http://127.0.0.1:8080".into(),
                model: "qwen2.5".into(),
                agent: Agent::Static,
                steps: None,
            })
        );
        assert_eq!(
            command("chat --llm http://h:1 --model m --agent python"),
            Command::Chat(Chat::New {
                llm: "http://h:1".into(),
                model: "m".into(),
                agent: Agent::Python,
                steps: None,
            })
        );
        assert_eq!(
            command("chat --tools none --llm http://h:1 --model m"),
            Command::Chat(Chat::New {
                llm: "http://h:1".into(),
                model: "m".into(),
                agent: Agent::Bare,
                steps: None,
            })
        );
        let chat = |words: &str| match command(&format!("chat --llm http://h:1 --model m {words}"))
        {
            Command::Chat(Chat::New { agent, .. }) => agent,
            other => panic!("{other:?}"),
        };
        let (size, yes) = (tools::SIZE, false);
        let (bun, python) = (tools::Language::Bun, tools::Language::Python);
        for (word, language) in [("bun", bun), ("python", python)] {
            let agent = Agent::Apart {
                language,
                size,
                yes,
            };
            assert_eq!(chat(&format!("--tools {word}")), agent);
        }
        let (memory, cpus, yes) = (64 << 20, 500, true);
        let size = tools::Size { memory, cpus };
        assert_eq!(
            chat("--tools-memory 64M --yes --tools python --tools-cpus 0.5"),
            Agent::Apart {
                language: python,
                size,
                yes
            }
        );
        for words in [
            "--tools",
            "--tools ruby",
            "--tools none --agent python",
            "--tools bun --agent python",
            "--tools python --agent python",
            "--tools none --yes",
            "--tools-memory 64M",
            "--tools bun --tools-cpus 0",
            "--steps",
            "--steps 3",
            "--steps 201",
            "--steps many",
            "--steps 8 --agent python",
        ] {
            assert!(parse_words(&format!("chat --llm http://h:1 --model m {words}")).is_err());
        }
        for n in [4, 200] {
            let words = format!("chat --llm http://h:1 --model m --steps {n}");
            let Command::Chat(Chat::New { steps, .. }) = command(&words) else {
                panic!("not a new chat");
            };
            assert_eq!(steps, Some(n));
        }
        assert!(parse_words("write s c --llm http://h:1 --model m --steps 8").is_err());
        assert!(parse_words("chat --llm http://h:1 --model m --agent static").is_ok());
        assert!(parse_words("chat --llm http://h:1 --model m --agent perl").is_err());
        assert!(parse_words("chat --llm http://h:1 --model m --agent").is_err());
        assert_eq!(command("chat 12"), Command::Chat(Chat::Cell(12)));
        assert!(parse_words("chat").is_err());
        assert!(parse_words("chat x").is_err());
        assert!(parse_words("chat 1 2").is_err());
        assert!(parse_words("chat --llm http://h:1").is_err());
        assert!(parse_words("chat --model m").is_err());
        assert!(parse_words("chat --llm http://h:1 --model").is_err());
        assert!(parse_words("chat --llm http://h:1 --model m 3").is_err());
    }

    #[test]
    fn web_takes_what_chat_takes_and_a_port() {
        let at = |port, lan| {
            Command::Web(Web {
                chat: Chat::Cell(12),
                port,
                lan,
            })
        };
        let web = |port| at(port, None);
        let lan = Some(std::net::Ipv4Addr::new(192, 168, 1, 5));
        assert_eq!(command("web --lan 192.168.1.5 12"), at(7446, lan));
        assert_eq!(command("web 12 --port 80 --lan 192.168.1.5"), at(80, lan));
        assert_eq!(command("web 12"), web(7446));
        assert_eq!(command("web --port 80 12"), web(80));
        assert_eq!(command("web 12 --port 80"), web(80));
        assert!(matches!(
            command("web --llm http://h:1 --port 9 --model m"),
            Command::Web(Web {
                chat: Chat::New { .. },
                port: 9,
                lan: None,
            })
        ));
        for words in [
            "web",
            "web --port 80",
            "web 12 --port",
            "web 12 --port 0",
            "web 12 --lan",
            "web 12 --lan all",
            "web 12 --lan ::1",
        ] {
            assert!(parse_words(words).is_err(), "{words}");
        }
        assert!(parse_words("web x --port 1 --port 2").is_err());
    }

    #[test]
    fn the_agent_needs_a_model_and_its_address() {
        let Command::Run(run) =
            command("run python-agent --llm http://127.0.0.1:11434 --model qwen2.5:1.5b --turns 5")
        else {
            panic!("not run");
        };
        assert_eq!(run.llm.as_deref(), Some("http://127.0.0.1:11434"));
        assert_eq!(run.model.as_deref(), Some("qwen2.5:1.5b"));
        assert_eq!((run.turns, run.transcript), (5, false));
        assert!(parse_words("run python-agent --model m").is_err());
        assert!(parse_words("run python-agent --llm http://h:1").is_err());
        assert!(parse_words("run python-agent --llm http://h:1 --model m --turns 0").is_err());
        assert!(parse_words("run hello --llm http://h:1").is_err());
    }

    /// The tree commands of protocol 4 (spec `control-plane`, tree under
    /// control and tree operations from the host).
    #[test]
    fn tree_commands_parse() {
        assert_eq!(command("ps --tree"), Command::PsTree);
        assert!(parse_words("ps --forest").is_err());
        let stats = |id, json| Command::Stats { id, json };
        assert_eq!(command("stats"), stats(None, false));
        assert_eq!(command("stats 5 --json"), stats(Some(5), true));
        assert_eq!(command("stats --json"), stats(None, true));
        for words in ["stats --all", "stats 5 6", "stats x"] {
            assert!(parse_words(words).is_err(), "{words}");
        }
        assert_eq!(command("kill 3 --tree"), Command::KillTree(3));
        let signal = |id, sig, tree| Command::Signal { id, sig, tree };
        assert_eq!(command("kill --signal TERM 3"), signal(3, 15, false));
        assert_eq!(command("kill 3 --signal sigint --tree"), signal(3, 2, true));
        assert_eq!(command("kill --tree --signal 64 3"), signal(3, 64, true));
        assert_eq!(command("kill --signal KILL 3"), signal(3, 9, false));
        for bad in [
            "kill --signal 0 3",
            "kill --signal 65 3",
            "kill --signal TEA 3",
        ] {
            assert!(parse_words(bad).is_err(), "{bad}");
        }
        assert!(parse_words("kill 3 --signal").is_err());
        assert!(parse_words("kill --signal TERM").is_err());
        assert_eq!(command("suspend --tree 3"), Command::SuspendTree(3));
        assert_eq!(command("resume 3 --tree"), Command::ResumeTree(3));
        assert!(parse_words("kill 3 --all").is_err());
        assert_eq!(
            command("reparent 7 --to 3"),
            Command::Reparent {
                id: 7,
                to: 3,
                cpus: 0
            }
        );
        assert_eq!(
            command("reparent 7 --to root"),
            Command::Reparent {
                id: 7,
                to: 0,
                cpus: 0
            }
        );
        assert!(parse_words("reparent 7 3").is_err());
        assert_eq!(
            command("reparent 7 --to root --cpus 2-3"),
            Command::Reparent {
                id: 7,
                to: 0,
                cpus: 0b1100
            }
        );
        assert!(parse_words("reparent 7 --to 3 --cpus 2-3").is_err());
        assert!(parse_words("reparent 7 --to root --cpus 64").is_err());
        assert!(parse_words("reparent 7 --to root --cpus").is_err());
        assert_eq!(command("approvals"), Command::Approvals);
        assert_eq!(command("approve 4"), Command::Approve { id: 4, code: None });
        assert_eq!(
            command("approve 4 0a1b"),
            Command::Approve {
                id: 4,
                code: Some("0a1b".into())
            }
        );
        assert_eq!(command("deny 5"), Command::Deny(5));
        assert!(parse_words("approve 4 0a1b 2").is_err());
        assert!(parse_words("deny 5 0a1b").is_err());
        assert!(parse_words("approve").is_err());
        assert!(parse_words("deny x").is_err());
        assert!(parse_words("approvals 1").is_err());
        assert_eq!(
            command("scope 3 --socket ./agent3.sock"),
            Command::Scope {
                id: 3,
                socket: "./agent3.sock".into(),
                save: false,
            }
        );
        for words in [
            "scope 3 --socket a.sock --save",
            "scope --save 3 --socket a.sock",
        ] {
            assert_eq!(
                command(words),
                Command::Scope {
                    id: 3,
                    socket: "a.sock".into(),
                    save: true,
                }
            );
        }
        assert!(parse_words("scope 3").is_err());
        assert!(parse_words("scope 3 --save").is_err());
        assert!(parse_words("scope 3 --socket a.sock --saves").is_err());
        let Command::Policy { id: 7, place } =
            command("policy 7 --egress allow:tcp:140.82.112.0/20:443 --mem 128M")
        else {
            panic!("not a policy");
        };
        assert_eq!(place.memory, Some(128 << 20));
        assert_eq!(place.egress.map(|e| e.rules.len()), Some(1));
        // Nothing to set, a placement option, or a ceiling alone.
        assert!(parse_words("policy 7").is_err());
        assert!(parse_words("policy 7 --parent 3").is_err());
        assert!(parse_words("policy 7 --ceiling none").is_err());
        // A network budget or a deadline alone (design D7 of
        // `add-budgets-v2`); copies keep their source's.
        let Command::Policy { id: 7, place } = command("policy 7 --net-rate 1M --deadline 90s")
        else {
            panic!("not a policy");
        };
        assert_eq!(place.net_rate, Some(Some(1 << 20)));
        assert!(parse_words("policy 7 --on-deadline kill").is_err());
        assert!(parse_words("fork 7 --net-conns 2").is_err());
    }

    #[test]
    fn placement_options_go_with_run_fork_and_load() {
        let Command::Run(run) = command(
            "run python --parent 3 --label tools --egress model --llm http://127.0.0.1:8080 \
             --mem 256M --cells 4 --on-parent-end cascade -- -c pass",
        ) else {
            panic!("not a run");
        };
        assert_eq!(run.place.parent, Some(3));
        assert_eq!(run.place.label.as_deref(), Some("tools"));
        assert_eq!(run.place.cells, Some(4));
        assert_eq!(run.args, ["-c", "pass"]);
        // `--llm` names the endpoint of `--egress model`, else it is the
        // agent's.
        assert!(parse_words("run python --llm http://h:1").is_err());
        let Command::Fork { id: 5, n: 2, place } = command("fork 5 2 --parent 3 --mem 64M") else {
            panic!("not a fork");
        };
        assert_eq!((place.parent, place.memory), (Some(3), Some(64 << 20)));
        let Command::Load {
            template: true,
            place,
            ..
        } = command("load agent.rhz --template --egress none --cpu-weight 50")
        else {
            panic!("not a load");
        };
        assert_eq!(place.cpu_weight, Some(50));
        assert!(parse_words("run idle --cpus 64").is_err());
        assert!(parse_words("fork 5 --mem").is_err());
    }

    #[test]
    fn grants_parse() {
        use rhizo_control::{Grantable, rights};
        assert_eq!(
            command("grant cell 4 --to 7 --rights observe,message --label server"),
            Command::Grant {
                to: 7,
                object: Grantable::Cell(4),
                rights: rights::OBSERVE | rights::MESSAGE,
                label: "server".into(),
            }
        );
        // A channel's ends hold send and receive unless told otherwise.
        assert_eq!(
            command("grant channel 2 3 --label link"),
            Command::Grant {
                to: 2,
                object: Grantable::Channel(3),
                rights: rights::SEND | rights::RECEIVE,
                label: "link".into(),
            }
        );
        let Command::Grant { rights: r, .. } =
            command("grant channel 2 3 --label link --rights send,carry")
        else {
            panic!("not a grant");
        };
        assert_eq!(r, rights::SEND | rights::CARRY);
        let Command::Grant { rights: r, .. } =
            command("grant cell 4 --to 7 --rights signal --label peer")
        else {
            panic!("not a grant");
        };
        assert_eq!(r, rights::SIGNAL, "change `add-signals`");
        // An accelerator's reserves what `run --accel` would unless told.
        assert_eq!(
            command("grant accel 1 --to 7 --rights infer,stats --label chat"),
            Command::Grant {
                to: 7,
                object: Grantable::Accel {
                    accel: 1,
                    budget: rhizo_control::AccelBudget {
                        mem: 256 << 20,
                        kv_host: 0,
                        time: 1000,
                        sessions: 4,
                    },
                },
                rights: rights::INFER | rights::STATS,
                label: "chat".into(),
            }
        );
        let Command::Grant {
            object: Grantable::Accel { budget, .. },
            ..
        } = command(
            "grant accel 2 --to 7 --rights infer --label big --accel-mem 1G --accel-time 25% \
             --accel-sessions 2",
        )
        else {
            panic!("not an accelerator grant");
        };
        assert_eq!(
            (budget.mem, budget.time, budget.sessions),
            (1 << 30, 250, 2)
        );
        for bad in [
            "grant accel 1 --to 7 --label chat",
            "grant accel 1 --to 7 --rights message --label chat",
            "grant accel 1 --rights infer --label chat",
            "grant accel x --to 7 --rights infer --label chat",
            "grant accel 1 --to 7 --rights infer --label chat --accel-time 0%",
            "grant accel 1 --to 7 --rights infer --label chat --accel-mem",
            "grant accel 1 --to 7 --rights infer --label chat --accel-label x",
            "grant cell 4 --to 7 --rights observe --label a --accel-mem 1G",
            "grant cell 4 --to 7 --label server",
            "grant cell 4 --to 7 --rights send --label server",
            "grant channel 2 3 --rights control --label link",
            "grant cell 4 --rights observe --label server",
            "grant channel 2 --label link",
            "grant channel 2 3 --to 4 --label link",
            "grant cell 4 --to 7 --rights observe",
            "grant cell 4 --to 7 --rights observe --label",
            "grant cell x --to 7 --rights observe --label a",
            "grant cell 4 --to 7 --rights observe --label a --force",
        ] {
            assert!(parse_words(bad).is_err(), "{bad}");
        }
        assert_eq!(command("revoke 12"), Command::Revoke(12));
        assert_eq!(command("grants"), Command::Grants(0));
        assert_eq!(command("grants 5"), Command::Grants(5));
        assert!(parse_words("revoke").is_err());
        assert!(parse_words("grants 1 2").is_err());
    }

    use rhizo_control::rights::{MESSAGE, OBSERVE, SIGNAL};

    fn bound(label: &str, cell: u32, rights: u16) -> rhizo_control::Bind {
        rhizo_control::Bind {
            label: label.into(),
            cell,
            rights,
        }
    }

    #[test]
    fn load_binds_labels() {
        let Command::Load { bind, place, .. } =
            command("load a.rhz --bind server=4:message,signal --parent 2 --bind db=9")
        else {
            panic!("not a load");
        };
        // `observe` unless rights are given.
        assert_eq!(
            bind,
            [
                bound("server", 4, MESSAGE | SIGNAL),
                bound("db", 9, OBSERVE)
            ]
        );
        assert_eq!(place.parent, Some(2));
        for bad in [
            "load a.rhz --bind server",
            "load a.rhz --bind =4",
            "load a.rhz --bind server=x",
            "load a.rhz --bind server=4:",
            "load a.rhz --bind server=4:everything",
            "load a.rhz --bind server=4:observe,send",
            "load a.rhz --bind server=:observe",
            "load a.rhz --bind",
            "load a.rhz --template --bind server=4",
        ] {
            assert!(parse_words(bad).is_err(), "{bad}");
        }
    }
}
