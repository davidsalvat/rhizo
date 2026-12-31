// What each test cell prints and how it ends. Shared by the in-kernel tests
// (`kernel/src/tests.rs`) and the differential check on a Linux host
// (`xtask`), so both compare against the same expectations.

/// How a test cell ends.
#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ending {
    /// `exit_group(status)`.
    Exit(i32),
    /// Killed by a fault (on Linux: `SIGSEGV`).
    Fault,
}

/// `(program, standard output, ending)` for every test cell.
#[allow(dead_code)]
pub const PROGRAMS: &[(&str, &str, Ending)] = &[
    ("hello", "hello from a cell\n", Ending::Exit(0)),
    ("exit3", "", Ending::Exit(3)),
    (
        "abi",
        "brk ok\nmmap ok\nefault ok\nenosys ok\nmisc ok\n",
        Ending::Exit(0),
    ),
    ("fault_null", "", Ending::Fault),
    ("fault_kernel", "", Ending::Fault),
    ("chatter", "x\nx\nx\n", Ending::Exit(0)),
    ("flags", "flags ok\n", Ending::Exit(0)),
    ("registers", "registers clean\n", Ending::Exit(0)),
    ("ticks", "ticks ok\n", Ending::Exit(0)),
    ("sleeper", "slept ok\n", Ending::Exit(0)),
    ("same_addr", "own value ok\n", Ending::Exit(0)),
    ("peek", "", Ending::Fault),
    ("yielder", "", Ending::Exit(0)),
    ("ballast", "filled\nchecked\n", Ending::Exit(0)),
    ("keeper", "ready\ndone\n", Ending::Exit(0)),
    ("parts", "filled\nmarked\nheld\n", Ending::Exit(0)),
    ("forkme", "ready\nown ok\n", Ending::Exit(0)),
    ("deep", "deep\ndeep ok\n", Ending::Exit(0)),
    ("diary", "ready\nown ok\n", Ending::Exit(0)),
    ("filer", "files ok\n", Ending::Exit(0)),
    (
        "libc_hello",
        "hello from libc, 1 argument, first libc_hello\n\
         sorted: min 0 max 1008 weighted sum 336699270\n\
         strtod 3.141593, scaled 3.142e+10, 0.448799\n\
         0314.159|rhizo |beef (20 chars)\n",
        Ending::Exit(0),
    ),
    ("libc_alloc", "allocator checksum 154285459\n", Ending::Exit(0)),
    ("libc_float", "fp ok: 20100.0\n", Ending::Exit(0)),
    ("fp_regs", "fp regs ok\n", Ending::Exit(0)),
    ("fp_peek", "fp clean\n", Ending::Exit(0)),
    ("libc_hwcap", "cpu features ok\n", Ending::Exit(0)),
    (
        "libc_files",
        "cwd ends in /work\n\
         notes: 100 lines, 2200 bytes, digest 716f37cd630517f4, regular 1\n\
         pread: f2 XYZ 0e\n\
         hole: 0 0 !, size 30001\n\
         dup offset: 2\n\
         truncated to 10\n\
         appended to 14\n\
         exclusive: -1 errno 17\n\
         missing: -1 errno 2\n\
         not a dir: -1 errno 20\n\
         access: 0, x -1 errno 13\n\
         .: data.bin sub\n\
         sub: moved.txt\n\
         rmdir non-empty: -1 errno 39\n\
         after unlink: \"line 000\", stat -1 errno 2\n\
         .:\n\
         files ok\n",
        Ending::Exit(0),
    ),
    (
        "libc_warm",
        "warm\nprimes below 2000000: 148933, below 1000: 168\n",
        Ending::Exit(0),
    ),
    // The comparison's agent at end of file: ready, no request.
    ("agent_state", "agent-ready 1\n", Ending::Exit(0)),
    ("loopback", "loopback ok\n", Ending::Exit(0)),
    ("piper", "pipes ok\n", Ending::Exit(0)),
    (
        "netstate",
        "ready\npipe kept\nconnection open\nlistener ok\n",
        Ending::Exit(0),
    ),
    (
        "libc_net",
        "pipe poll: 1 ready, read end empty, write end writable\n\
         empty read: -1 errno 11\n\
         pipe: through a pipe\n\
         closed pipe: revents 0x10, read 0\n\
         eventfd: 7\n\
         drained: -1 errno 11\n\
         poll timeout: 0\n\
         edges: empty 00, written 10, again 10, by a dup 10, changed 10, added 10, \
         not written out 10, once 10, off 00, on 10, pipe 10, closed 10, \n\
         edge for two threads, a closed pipe listed: 1\n\
         edge of another, a closed pipe listed: one more each at most\n\
         edge for two threads: 1\n\
         edge of another: one more at most\n\
         edges of a socket: idle 10, a byte 10, another 10, the other end 10, room 10, \n\
         listening on 127.0.0.1: a port\n\
         connect: started\n\
         epoll: 1 ready, data 42\n\
         connected: writable 1, SO_ERROR 0\n\
         nothing yet: -1 errno 11\n\
         epoll: 1 ready, data 7, events 0x1\n\
         echo: HELLO, SERVER\n\
         peer is 127.0.0.1: 1, ports match: 1\n\
         after shutdown: 1 ready, events 0x2001, read 0\n\
         nobody listens: -1 errno 111\n\
         select: 1, readable 1\n\
         udp: datagram (cut), from 127.0.0.1: 1\n\
         udp recvmsg: 12 bytes, datag|ram two, flags 0\n\
         unix: socket file 1\n\
         unix: over unix\n\
         unix again: -1 errno 98\n\
         socketpair: pair\n\
         net ok\n",
        Ending::Exit(0),
    ),
    (
        "threads",
        "tids ok\nfutex ok\nmutex ok\nping-pong ok\nregs ok\n",
        Ending::Exit(0),
    ),
    ("libc_deep_stack", "deep 130560\nbuffer ok\n", Ending::Exit(0)),
    (
        "signals",
        "raise ok\n\
         siginfo ok\n\
         mask ok\n\
         fp kept: 26.907477 0.170814\n\
         altstack ok\n\
         nested ok\n\
         resethand ok\n\
         ignored ok\n\
         thread ok\n\
         pthread_kill ok\n\
         timer ok\n",
        Ending::Exit(0),
    ),
    (
        "faults",
        "segv ok\n\
         accerr ok\n\
         ill ok\n\
         bus ok\n\
         trap ok\n\
         fpe ok\n\
         step ok\n\
         thread segv ok\n\
         sigpipe ok\n",
        Ending::Exit(0),
    ),
    (
        "waits",
        "restart ok\n\
         nanosleep ok\n\
         futex and poll ok\n\
         suspend ok\n\
         timedwait ok\n\
         requeue 4, left 0, woken 3\n\
         broadcast woke 3\n",
        Ending::Exit(0),
    ),
    (
        "exec",
        "marked: 3 4 5* 6* 7* 8* 9 10 11 12\n\
         closed: 3 8* 9 10 11 12\n\
         end of the pipe: 0\n\
         all:\n\
         backwards: -1, errno 22\n",
        Ending::Exit(0),
    ),
    (
        "replace",
        "no file: -1, errno 2\n\
         a directory: -1, errno 13\n\
         no path: -1, errno 14\n\
         no arguments there: -1, errno 14\n\
         still here: 9 9 1, open 1\n\
         arguments: 8, last \"last one\", then \"\", environment A=1\n\
         data 5, 0\n\
         same process: 1 1\n\
         open: 1 0\n\
         end of the pipe: 0\n\
         old memory: -1, errno 14\n\
         actions: 1 1, stack 1\n\
         blocked 1, pending 1\n\
         the last one\n",
        Ending::Exit(7),
    ),
    ("big", "big 0\n", Ending::Exit(0)),
    (
        "devices",
        "null: char 1,3 mode 666 size 0, read 0, wrote 1048576 errno 0, poll 1, seek 0\n\
         zero: char 1,5 mode 666 size 0, read 1048576 zeros, wrote 1048576 errno 0, poll 1, seek 0\n\
         full: char 1,7 mode 666 size 0, read 1048576 zeros, wrote -1 errno 28, poll 1, seek 0\n\
         random: char 1,8 mode 666 size 0, read 1048576, wrote 1048576 errno 0, poll 1, seek 0\n\
         urandom: char 1,9 mode 666 size 0, read 1048576, wrote 1048576 errno 0, poll 1, seek 0\n\
         urandom twice: 2000, differ\n\
         mmap zero: 0 7\n\
         listed: 2\n\
         fchdir: 0 /tmp/dir\n\
         fchdir to a file: -1 errno 20\n\
         touch: 0 0 -1 errno 2\n\
         bad time: -1 errno 22\n\
         devices ok\n",
        Ending::Exit(0),
    ),
    (
        "links",
        "make: ok ok ok ok ok ok EEXIST EEXIST ENOENT ENOENT ENOENT ENAMETOOLONG ok ok\n\
         file: file, itself link link, target d/f, size 3, mode 777\n\
         dir: directory, itself link link, target d, size 1, mode 777\n\
         dir/: directory, itself directory directory, target EINVAL\n\
         dir/up: file, itself link link, target ../d/f, size 6, mode 777\n\
         dangling: ENOENT, itself link link, target none, size 4, mode 777\n\
         absolute: ENOENT, itself link link, target /none/such, size 10, mode 777\n\
         loop: ELOOP, itself link link, target loop, size 4, mode 777\n\
         d: directory, itself directory directory, target EINVAL\n\
         file/: ENOTDIR, itself ENOTDIR, target ENOTDIR\n\
         none: ENOENT, itself ENOENT, target ENOENT\n\
         listed: ./ ../ absolute@ d/ dangling@ dir@ file@ loop@\n\
         read: 2 d/ EINVAL EFAULT ENOENT\n\
         lstat: link, stat: file\n\
         open file, to read: file\n\
         open file, O_NOFOLLOW: ELOOP\n\
         open d/f, O_NOFOLLOW: file\n\
         open dir/f, O_NOFOLLOW: file\n\
         open dir/, O_NOFOLLOW: directory\n\
         open dir, O_NOFOLLOW | O_DIRECTORY: ENOTDIR\n\
         open file, O_PATH: file\n\
         open file, O_PATH | O_NOFOLLOW: link\n\
         open dir, O_PATH | O_NOFOLLOW | O_DIRECTORY: ENOTDIR\n\
         open dangling, O_CREAT | O_EXCL: EEXIST\n\
         open dangling, O_CREAT | O_NOFOLLOW: ELOOP\n\
         open loop, O_CREAT: ELOOP\n\
         dangling: ENOENT, itself link link, target none, size 4, mode 777\n\
         open dangling, O_CREAT: file\n\
         dangling: file, itself link link, target none, size 4, mode 777\n\
         none: file, itself file file, target EINVAL\n\
         the link itself: 3 d/f EBADF ENOTDIR ENOTDIR ok 3 ok\n\
         from a descriptor: 6 ENOENT EBADF\n\
         access: ELOOP ok 0\n\
         run: ELOOP ok\n\
         mkdir: EEXIST ok\n\
         rename: ok ok ok ENOTDIR\n\
         loop: file, itself file file, target EINVAL\n\
         dir: ENOENT, itself link link, target /none/such, size 10, mode 777\n\
         file: ENOENT, itself link link, target d/f, size 3, mode 777\n\
         remove: ENOTDIR ENOTDIR ok ok\n\
         listed: ./ ../ d/ file@ loop none\n",
        Ending::Exit(0),
    ),
    (
        "locks",
        "flock: ok ok EAGAIN ok EAGAIN ok ok EINVAL\n\
         ranges: ok ok ok ok EAGAIN\n\
         held: 0: write 0+20 own 20: read 20+10 own 40: write 50+100 own 150: free\n\
         errors: EBADF EINVAL EINVAL EINVAL EOVERFLOW EBADF\n\
         after a close: 0: free\n\
         from the offset and the end: ok ok 0: read 6+0 description ok ok\n\
         waited: ok, freed 1\n\
         waited: ok, freed 1\n\
         interrupted: EINTR EINTR\n\
         after the last close: ok ok\n",
        Ending::Exit(0),
    ),
    (
        "writes",
        "pipe write: wrote 1048576, read 1048576 in order\n\
         pipe writev: wrote 1048576, read 1048576 in order\n\
         unix write: wrote 1048576, read 1048576 in order\n\
         unix writev: wrote 1048576, read 1048576 in order\n\
         tcp write: wrote 1048576, read 1048576 in order\n\
         tcp writev: wrote 1048576, read 1048576 in order\n\
         two writers: 200 whole blocks\n\
         handler: a part\n\
         timeout: a part\n\
         timeout again: Resource temporarily unavailable\n\
         no reader: a part\n\
         no reader again: Broken pipe\n",
        Ending::Exit(0),
    ),
    (
        "libc_threads",
        "ready\n\
         pool: 500500 2001000 4501500\n\
         queue: 400 items, sum 240200\n\
         mutex: 400 increments\n\
         fp: 210.0 20190.0\n\
         threads: 13, distinct ids yes\n",
        Ending::Exit(0),
    ),
    (
        "counter",
        "step 07 digest 6b4e24cdafe14e6b\nstep 15 digest c93f1c055e5410cf\nstep 23 digest 65632246df41d107\nstep 31 digest a7c1ff878b0627df\nstep 39 digest 9a1ea881edd8f792\n",
        Ending::Exit(0),
    ),
    // Threads on several CPUs at once (spec `threads`, `multi-core`).
    ("parsum", "sum 15df5a63211010ed\n", Ending::Exit(0)),
    ("shootdown", "", Ending::Fault),
    ("changed_parts", "counts ok\n", Ending::Fault),
    ("advice", "filled\nadvice ok\n", Ending::Exit(0)),
    // Hostile cells (spec `isolation`) whose answers Linux gives too.
    (
        "hostile_ptrs",
        "efault ok\nkernel ranges ok\nhuge ranges ok\nthread pointer ok\n",
        Ending::Exit(0),
    ),
    ("poke_kernel", "", Ending::Fault),
    ("scrub", "ready\nzero ok\n", Ending::Exit(0)),
    ("rewrite", "ready\nown ok\n", Ending::Exit(0)),
    // Code written at run time (spec `workloads`, change `node-jit`).
    (
        "libc_jit",
        "first 7\nreserved 8\nrewritten 11\nready\nown code ok\nzero page ok\n\
         syscall into code ok\nturns 200 ok\nbounce ok\njit ok\n",
        Ending::Exit(0),
    ),
    // A WebAssembly tool run by `wasmi` (change `add-wasm-cell`): the
    // answer for its built-in request, standard input being empty.
    (
        "wasm",
        "words 24 lines 3 longest 9 digest 9fc784c172fce5b4\n",
        Ending::Exit(0),
    ),
];

/// Hostile test cells run only in the kernel (spec `isolation`): random
/// system calls, or taking all memory, are not for the host that runs the
/// differential check.
#[allow(dead_code)]
pub const KERNEL_ONLY: &[(&str, &str, Ending)] = &[
    ("fuzz", "fuzz ok\n", Ending::Exit(0)),
    ("hog", "exhausted\n", Ending::Exit(0)),
    ("namer", "names full\n", Ending::Exit(0)),
    ("sharer", "shares ok\n", Ending::Exit(0)),
];

/// Test cells that never end on their own (they are killed by the tests):
/// not run by the differential check.
#[allow(dead_code)]
pub const ENDLESS: &[&str] = &["spin", "mapper", "idle", "storm"];

/// MicroPython (`cells/python`, built only when its source is given): the
/// command it runs, with `rhizo_demo.py` in `lib/` relative to the working
/// directory, and what it prints. The module pauses after `warm`, where a
/// host may freeze it as a template.
#[allow(dead_code)]
pub const PYTHON_COMMAND: &str =
    "import sys; sys.path.insert(0, 'lib'); import rhizo_demo; rhizo_demo.main()";
#[allow(dead_code)]
pub const PYTHON_STDOUT: &str = "warm\n\
     primes below 10000: 1229, last 9973; top words: agent=70, kernel=69, fork=67\n\
     python ok\n";

/// CPython (`cells/python/agent_demo.py`, built only when its source is
/// given): its command line, in a cell holding the files `xtask` packs
/// (`/usr/lib/python3.13`, `/app`) and on Linux in a directory laid out the same
/// way, and what it prints. The script pauses after `warm`, where a host may
/// freeze it as a template.
#[allow(dead_code)]
pub const CPYTHON_ARGV: [&str; 2] = ["/usr/bin/python3", "/app/agent_demo.py"];
#[allow(dead_code)]
pub const CPYTHON_STDOUT: &str = "warm\n\
     {\"contacts\": 24, \"counts\": [82, 71, 71], \"dates_since\": 24, \
     \"digest\": \"fa17d1e499110000\", \"first_contact\": \"Agent@Team0\", \
     \"gap_spread\": 7.62, \"last_date\": \"22 Dec 2026\", \"mean_gap_days\": 8.6087, \
     \"tool\": \"summarize\", \"top_words\": [\"KERNEL\", \"FORK\", \"PAGE\"]}\n\
     cpython ok\n";

/// Node.js (`cells/node/demo.js`, packed only with `RHIZO_NODE`; change
/// `add-node-workload`), with its JIT (change `node-jit`): its command
/// line, in a cell holding the files
/// `xtask` packs and on Linux in a directory laid out the same way, without
/// and with the URL of the host's fake model, and what it prints. The
/// script pauses after `warm`, where a host may freeze it as a template.
#[allow(dead_code)]
pub const NODE_ARGV: [&str; 2] = ["/usr/bin/node", "/app/demo.js"];
#[allow(dead_code)]
pub const NODE_STDOUT: &str = "warm\n\
     {\"tool\":\"summarize\",\"top_words\":[\"RESUME\",\"SNAPSHOT\",\"AGENT\"],\
     \"counts\":[74,69,65],\"contacts\":24,\"first_contact\":\"agent@team0\",\
     \"dates_since\":25,\"last_date\":\"2026-12-15\",\"folded\":1636986}\n";
/// What it prints after [`NODE_STDOUT`] given the model's URL: the model's
/// tool call, received with `node:http`.
#[allow(dead_code)]
pub const NODE_MODEL_LINE: &str = "model: 200 compute {\"n\": 705, \"seed\": 225}\n";

/// Bun on the same script (packed only with `RHIZO_BUN`; change
/// `add-bun-workload`), which prints what it prints on Node.js: compiled
/// ahead of time, and with its JIT; and `cells/bun/serve.js`, with what it
/// prints. The environment asks for less memory at start (design D4).
#[allow(dead_code)]
pub const BUN_ARGV: [&str; 1] = ["/app/demo"];
#[allow(dead_code)]
pub const BUN_JIT_ARGV: [&str; 2] = ["/usr/bin/bun", "/app/demo.js"];
#[allow(dead_code)]
pub const BUN_SERVE_ARGV: [&str; 2] = ["/usr/bin/bun", "/app/serve.js"];
#[allow(dead_code)]
pub const BUN_SERVE_STDOUT: &str = "served: 200 {\"path\":\"/tool\",\"twice\":42}\n";
#[allow(dead_code)]
pub const BUN_ENVP: [&str; 3] = [
    "MIMALLOC_ARENA_EAGER_COMMIT=0",
    "BUN_JSC_structureHeapSizeInKB=8192",
    "BUN_JSC_markedBlockCageSizeInMB=64",
];

/// The CPython agent (`cells/python/agent_loop.py`, change
/// `add-agent-workload`) after [`AGENT_TURNS`] turns with the host's fake
/// model: its transcript, the same as a Linux process (`linux` mode) and as
/// a cell suspended after every turn and forked at its decision point
/// (`cell` mode). `conn_requests` counts the requests on the agent's
/// connection: it keeps counting across suspends, and each branch has a
/// connection of its own.
#[allow(dead_code)]
pub const AGENT_TURNS: usize = 3;
#[allow(dead_code)]
pub const AGENT_TRANSCRIPT: &str = "\
turn 1 call_37dd1708 n=804 seed=565 value=209594 notes=1 sha=8834d66e conn_requests=1
turn 2 call_87b7d3a8 n=624 seed=963 value=305024 notes=2 sha=9fd0492f conn_requests=2
turn 3 call_4801f3f6 n=898 seed=808 value=334680 notes=3 sha=2e6a15fb conn_requests=3
fork
branch 0
branch 0 value=334680
branch 0 turn call_6094ead6 n=942 seed=305 value=121891 notes=5 sha=2374c347 conn_requests=1
branch 1
branch 1 value=320113
branch 1 turn call_49db5b55 n=797 seed=645 value=254942 notes=5 sha=ba5adce1 conn_requests=1
branch 2
branch 2 value=360156
branch 2 turn call_9848ba8f n=635 seed=988 value=305130 notes=5 sha=fb723766 conn_requests=1
";
/// [`AGENT_TRANSCRIPT`] when the agent goes through the model gate (change
/// `add-web-models`): the fake model answers by the bytes of each request,
/// which the gate writes anew, and does not say how many it had. A Linux
/// process prints the same through it.
#[allow(dead_code)]
pub const AGENT_GATE_TRANSCRIPT: &str = "\
turn 1 call_a3540483 n=639 seed=965 value=286563 notes=1 sha=6e76675f conn_requests=0
turn 2 call_6aa6c9b2 n=598 seed=898 value=272060 notes=2 sha=b01d40d7 conn_requests=0
turn 3 call_ad69f68a n=718 seed=30 value=12892 notes=3 sha=5fd72ec9 conn_requests=0
fork
branch 0
branch 0 value=12892
branch 0 turn call_0293bdc8 n=996 seed=129 value=57286 notes=5 sha=604a62cd conn_requests=0
branch 1
branch 1 value=12605
branch 1 turn call_36ee0a73 n=755 seed=126 value=48509 notes=5 sha=d2589dc4 conn_requests=0
branch 2
branch 2 value=10522
branch 2 turn call_db892fc6 n=982 seed=328 value=146091 notes=5 sha=54cf12c5 conn_requests=0
";
/// What the `control` test step types into `rhizo chat` (change
/// `add-interactive-chat`): two messages, a fork into two branches and a
/// switch to the first, a message there, a suspend, and after `rhizo chat`
/// resumed that branch, a message, then two typed at once, the second
/// while the first's turn runs (change `fix-chat-tools`): one the fake
/// model answers with a snippet ending in an expression, one with a tool
/// call written as text.
#[allow(dead_code)]
pub const CHAT_MESSAGES: [&str; 6] = [
    "What is the sum of the squares below some number?",
    "And with another number?",
    "On a branch now: once more?",
    "After the resume: one more time?",
    "What is the square root of 18 times 8?",
    "Now write your call as text: what is 6 times 7?",
];
/// What the chat agent prints for [`CHAT_MESSAGES`] against the host's fake
/// model, with each message as `rhizo chat` echoes it.
#[allow(dead_code)]
pub const CHAT_TRANSCRIPT: &str = "\
> What is the sum of the squares below some number?
  [tool] run_python
      print(sum(i * i for i in range(950)))
  [tool] ->
      285340575
The snippet printed 285340575.
> And with another number?
  [tool] run_python
      print(sum(i * i for i in range(487)))
  [tool] ->
      38381931
The snippet printed 38381931.
> On a branch now: once more?
  [tool] run_python
      print(sum(i * i for i in range(816)))
  [tool] ->
      180780040
The snippet printed 180780040.
> After the resume: one more time?
  [tool] run_python
      print(sum(i * i for i in range(361)))
  [tool] ->
      15616860
The snippet printed 15616860.
> What is the square root of 18 times 8?
  [tool] run_python
      import math
      result = 18 * 8
      sqrt_result = math.sqrt(result)
      sqrt_result
  [tool] ->
      12.0
The snippet printed 12.0.
> Now write your call as text: what is 6 times 7?
  [tool] run_python
      6 * 7
  [tool] ->
      42
The snippet printed 42.
";
/// Dynamically linked programs (change `add-dynamic-linking`) in the files
/// `xtask` packs: the executable's path in them, its `argv` and what it
/// prints; each exits with 0. They run from the top of those files (`/` in
/// a cell; on Linux, a directory laid out the same way). The dynamic
/// `hello` is always packed (`dynamic-files`); the distribution's `ls`,
/// `sort` and `python3` only where the cells' architecture is the host's
/// (`distro-files`).
#[allow(dead_code)]
pub const DYNAMIC: &[(&str, &[&str], &str)] = &[
    (
        "usr/bin/hello",
        &["hello"],
        "hello from a dynamically linked cell: 1 argument(s), interpreter found\n",
    ),
    (
        "usr/bin/hello",
        &["hello", "wait"],
        "ready\nhello from a dynamically linked cell: 2 argument(s), interpreter found\n",
    ),
    (
        "usr/bin/self",
        &["self"],
        "executable found, stack known\n",
    ),
    ("usr/bin/ls", &["ls", "data"], "fruit\nnumbers\n"),
    (
        "usr/bin/sort",
        &["sort", "data/fruit"],
        "apple\nbanana\ncherry\nfig\npear\n",
    ),
    (
        "usr/bin/python3",
        &["/usr/bin/python3", "-S", "app/demo.py"],
        "{\"dynamic\": true, \"sum\": 45}\n",
    ),
];

/// Packages from PyPI in a dynamically linked CPython (change
/// `add-pip-packages`, files `packages-files`), run from the top of its
/// files as the [`DYNAMIC`] programs are: numpy's computation, which prints
/// `ready` first and pauses when given `wait` (a template that imported
/// numpy), and what the requests script prints of its GET to the host's
/// fake model (whose URL it is given last). `-s`: packages come from the
/// interpreter's own `site-packages`, never a user's (on Linux, the home
/// directory's).
#[allow(dead_code)]
pub const NUMPY_ARGV: [&str; 3] = ["usr/bin/python3", "-s", "app/numpy_demo.py"];
#[allow(dead_code)]
pub const NUMPY_STDOUT: &str = "numpy 2.5.4\n\
     sum 78 columns [15, 18, 21, 24] trace 650\n\
     solve [1.0, -2.0, 3.0] det 70.0\n\
     hypot [5.0, 13.0, 17.0]\n\
     matmul 131072.0\n";
#[allow(dead_code)]
pub const REQUESTS_ARGV: [&str; 3] = ["usr/bin/python3", "-s", "app/requests_demo.py"];
#[allow(dead_code)]
pub const REQUESTS_STDOUT: &str = "requests 2.34.2 status 200\n\
     type application/json encoding ascii\n\
     call compute {\"n\": 537, \"seed\": 618}\n";

/// The `wasm` cell's tool (`cells/wasm/tool.wat`, change `add-wasm-cell`)
/// given [`WASM_REQUEST`] on its standard input, and what it prints.
#[allow(dead_code)]
pub const WASM_REQUEST: &str = "Summarize: fork the cell, SUSPEND it,\nresume it elsewhere.\n";
#[allow(dead_code)]
pub const WASM_REQUEST_STDOUT: &str = "words 9 lines 2 longest 10 digest a5e47278a136b402\n";
/// What `wasm session` prints: the module's state after 1000 steps, a
/// pause after `ready` (where a host forks or suspends it), 1000 steps
/// more, then its own id kept across three yields. A copy made at the pause
/// prints only what follows `ready`.
#[allow(dead_code)]
pub const WASM_SESSION_STDOUT: &str = "ready\nstate 2000 digest 6bdb8518f1271835\nown ok\n";
