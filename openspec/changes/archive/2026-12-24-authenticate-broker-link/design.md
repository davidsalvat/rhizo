# Design: a link both sides have proved

## D1. The proof

- **One challenge for each connection**, before any other frame:

  | Frame | From | Carries |
  |---|---|---|
  | `Hello` | kernel | its boot's number, a fresh number |
  | `Challenge` | broker | a fresh number, the broker's proof |
  | `Prove` | kernel | the kernel's proof |

  Each number is 16 random bytes, each proof 32 bytes.
- **The kernel checks the broker first.** It sends `Prove`, and its
  requests right behind it, only if the broker's proof is right. The
  broker answers nothing until the kernel's is. A connection costs one
  round trip more, once.
- **A proof is a keyed function of what both sides said**: the kernel's
  boot and fresh numbers, the broker's fresh number, which side proves,
  and the port. A proof of another connection is wrong, as the other
  side's fresh number changed. One side's proof is never the other's.
- **The port** is the one the kernel dials and the broker listens on. A
  program that holds the kernel's port could otherwise pass the challenge
  on to the true broker, on another port, and then read everything.
- **The function** is the ChaCha20 block of `rhizo-core` chained: the key
  of each step is the first 32 bytes of the block of the last key over the
  next 16 bytes of input. The block is a pseudorandom function of its
  counter and nonce, and the chain keeps that for inputs of one fixed
  length, as this one is. No new dependency, and no code in the kernel
  that was not there.
  - *Rejected: BLAKE2b or HMAC-SHA-256.* The host has them, the kernel does
    not.
  - *Rejected: sending the key*, as the vsock channel does with its secret:
    a false broker would receive it.
- Proofs are compared in constant time.
- **Each side gives the other 10 s.** The broker reads only the two short
  frames meanwhile. The kernel counts from the start of the connection.
  Past it, the connection ends and the turns waiting fail with `EIO`.
- **At most 64 connections prove themselves at once**, each a thread of
  the broker. One more is closed. Those that did are not counted, so an
  agent that is connected goes on. A local program that keeps opening
  connections can still delay a new one.
- **The kernel says it when the keys differ**, on its console, once until
  a broker proves itself: "the accelerator broker does not hold this VM's
  key". A broker started with the file of an earlier `rhizo up` is the
  usual cause. Nothing from the wire is in the text.

## D2. The key

- `rhizo up` makes 32 random bytes for each VM whose accelerator it
  registers, and writes them to `broker.key` in the state directory, for
  its user alone (`0600`, as every private file of `rhizo`). It goes with the VM's other files.
- **The broker reads the file**: `rhizo accel serve --key-file FILE`,
  required. It refuses a file others can read.
- **The kernel gets it in `accel`**, the control request that registers
  the accelerator (protocol 11). It is never on a command line, in the
  VMM's environment, in a log or in an error: its type prints no bytes.
- **One key, one VM, one broker.** A broker serves the VM whose key it
  read. `rhizo up` again makes a new key, so a broker started by hand is
  started again too. Two VMs take two brokers, on two ports.
- Version 10 cannot register an accelerator any more: such a kernel could
  not prove itself.
- The kernel's own tests and benchmarks have no control channel. They and
  the broker `xtask` starts for them use a key that is public, written in
  the source, and compiled only into those kernels.
- **No hardware random source, no accelerator:** a number that can be
  guessed lets a false broker replay an old proof. `accel` is refused
  then, as the vsock channel is.

## D3. Sessions belong to their connection

- A session is reached only from the connection that opened it, and from
  its domain as before. Any other gets `NoSession`.
- When a connection ends, however it ends, the broker closes its sessions
  at their engines.
- **A kernel that connects again gets nothing back from the broker.** It
  already treats a lost connection as the loss of every session, and opens
  new ones. Their context comes back with task 1.5 of
  `broker-provider-calls`, from the token ids the kernel keeps. Until
  then such a session starts empty, as today.

## D4. Whose cache

- The kernel makes a number at boot and says it in `Hello`, under the
  proof. The owner of a session is that number and its domain.
- **Hosted models:** the cache key is a hash of the broker's secret, the
  boot's number and the domain.
- **`llama-server`:** the broker gives each request a slot of the server
  (`id_slot`), and remembers whose tokens each holds. A domain keeps its
  slot while it can. When a slot changes hands, that request is sent with
  `cache_prompt` false. This costs a prefill when more domains take turns
  than the server has slots.

A `llama-server` can reuse what one slot computed in another, and that is
the operator's choice, not the broker's. So **the broker checks what the
server does**, and refuses it if a slot reuses more than its own tokens:

- It computes a prompt in a slot, then another one there, then asks for
  the first again with more behind it, in that slot and in a second one.
  All of it must be computed. This finds the cache in RAM, which is on by
  default and which naming a slot does not avoid (`--cache-ram 0` turns it
  off). `/props` does not show it.
- Each answer names the way the server drafts tokens. Only `none` is
  accepted. `/props` always says `none`, so it is not used.

This runs when the broker starts, so the server must be up by then, and
costs five requests of 224 tokens in all. The broker opens a connection
for each request, so it cannot see a restart as such. It checks again
before the next request when one failed, when a slot that should have
held tokens held none, when a server computed less than its slot lacked,
or when an answer names a way to draft. A server that then fails the check
is refused, and the broker says why on its standard error.

*What is left:* the server restarts with its cache in RAM on, between two
requests and with none failing, another domain sends a prompt, and a
domain that had a slot asks next. That one request may be answered from
RAM. It also shows the restart, so there is no second one.

Nothing bounds the slots one domain holds. One whose forks share less than
half of their contexts can take every slot, the one used longest ago each
time, and the other domains then compute their whole context at each turn.
That is a cost, and tells nobody what another domain sent (issue #607).

What else a server shares, read in its source at the pinned version
(b13000):

| Shared | Why it tells no domain what another sent |
|---|---|
| Prompt similarity in the choice of a slot | It only looks at the slot the request names, and each request names one |
| Prompt cache in RAM (`--cache-ram`, `--cache-idle-slots`) | It would: the check refuses it |
| Drafts (`--spec-type`, `--spec-default`) | They would: `ngram-mod` keeps one table for all slots, and the others keep state for each slot that a new prompt may not clear. Refused |
| One KV buffer for all slots (`--kv-unified`) | Each token in it belongs to one slot. A full buffer empties idle slots, which tells that others are active, not what they sent. The check tries a second slot |
| Reused chunks (`--cache-reuse`) and context shift | Both move tokens inside one slot. The broker asks for no reused chunks (`n_cache_reuse` 0) |
| Context checkpoints | Kept for each slot, and dropped when a prompt does not start with their tokens |
| `/slots`, and slots saved to files | The broker calls neither. Any program that reaches the server's port can, so that port must be closed to all but the broker |
| Copies between slots | Only for requests with several answers, which the broker does not send |
| Time in the queue | It tells that others are active, as any shared device does |

**What it costs**, in tokens computed for each turn of 20 (contexts from
400 tokens, four slots, the tiny model):

| | before | now |
|---|---|---|
| 1 or 4 domains in turns | 21 | 21 |
| 5 or 8 domains in turns | 21 | 460, the whole context |
| 2, 4 or 10 forks in turns, rounds 1 to 4 | 20, 44, 68, 92 | the same |

So a server needs a slot (`-np`) for each domain that works at the same
time. Forks lose nothing while they share at least half of their context
with the slot, which does what the cache in RAM did. Past that, and with
more forks than slots, each turn computes its whole context, where the
cache in RAM would have kept it.

## What this does not do

- **The bytes after the proof are neither encrypted nor signed.** Whoever
  can read or alter a TCP connection between the two still can. On one
  host that takes root. A broker on another machine needs a tunnel. Doing
  it here would cost every request.
- **A false broker on the same port of another address** of the host can
  still pass the challenge on. The kernel must have been given that
  address.
- Anyone who can read the operator's files has the key, as before with
  the control socket.
