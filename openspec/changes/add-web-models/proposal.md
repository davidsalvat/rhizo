# The model chosen from the page

## Why

`rhizo web` takes one model when it starts, and every task uses it. The owner
wants to choose from the page: see what the model server has and what is loaded,
use another model, or two at once when the graphics card has room. And to use
hosted models too: a provider's by key, or a ChatGPT plan.

This is the first thing the page *administers*. So the change also says who may
administer, how the server checks it, and what is written down.

## What Changes

- **A gate** in `rhizo web` between each task's agent and its model. The agent
  reaches the model of its own task and nothing else of the model server. The
  gate puts in the model's name and, for a hosted one, the key.
- **The models**, listed: which are there, which are loaded, their size, how
  much of each is on the graphics card, and whether another should fit.
- **Choosing** for a new task, and changing within a conversation. Two tasks can
  use two models.
- **Unloading** a model, with a warning if a task uses it.
- **Hosted models by key**, from any provider with an OpenAI-compatible API. The
  key stays on the host. The page says before the first message that the
  conversation leaves the computer and may cost money, and each task has a limit
  of tokens.
- **A ChatGPT plan**, by OpenAI's sign-in for open-source projects.
- **Administration**: only from this computer, checked at the server, confirmed
  twice where it takes something away, and recorded in the audit log.

### Out of scope

- Downloading or deleting models (design D7 says what it would take).
- Choosing the address of the local model server from the page: it stays
  `--llm`.
- Administration from the local network. Design D2 says what opening it takes.
- Approving modules and ending cells from the page: a later change, on the
  rights, the confirmation and the records of this one.
- A Claude subscription: Anthropic does not let other programs offer its sign-in
  or use a plan's credentials. A key works. Claude Code itself in a cell is
  another change.
- GitHub Copilot (design D11 says why).
- Limits in money, and answers shown word by word.
- `rhizo chat`, which goes on as it is.

## Capabilities

### New Capabilities

- `web-models`: the models of the page, who may choose them, and what a hosted
  one may take out of the computer.

## Impact

- `cli`: new parts under `src/web/` (the gate, the models, the rights), and the
  page. `chat/session.rs` keeps the path of the model's address, which it cuts
  today. The agents do not change.
- No change to the kernel, the control protocol or the snapshot format.
- Dependencies: none for sections 1 and 2. Section 3 names `ring` directly
  (Apache-2.0 AND ISC), which is already built beneath `rustls`.
- Hotspot: `docs/security.md`.
- No benchmarked path changes. What the gate adds to a request is measured and
  said in its pull request.
