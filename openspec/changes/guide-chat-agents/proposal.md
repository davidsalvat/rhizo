# Guiding the agents of a chat

## Why

In its first day with a local model the static chat agent showed three faults. It gave a message 8 requests whatever it asked for, so that a long task ended unfinished. It let the model try the same thing again and again. And its instructions are a few lines of our own, never compared with any others.

OpenCode (MIT) has worked on the same for longer: it keeps instructions per model, has no limit of steps by default, and at a limit it asks for an answer in text.

## What Changes

- **Instructions taken from OpenCode**, in a directory that says which commit of its git they are from, with what we change of them written as rules. One command brings the newest; a weekly job says when there is something new.
- **Repeated calls are noticed.** The model is told, and a third equal one does not run.
- **Two limits in place of one.** At the soft one, which depends on the task and on how it goes, a review challenges the way the model has taken, without giving the answer. At the hard one the agent answers with what it has, as in OpenCode.

Formulas on the page are drawn with KaTeX: that is `add-web-chat`'s.

## Impact

- Specs: `workloads` (the static chat agent), `developer-feedback` (the command and the weekly job).
- Code: `cells/chat`, `cli/src/args.rs` (`--steps`), `cli/page` (the review, folded), `xtask`, `.github/workflows/weekly.yml`.
- New files under the MIT licence of OpenCode, with its notice. No new dependency and no kernel change.
