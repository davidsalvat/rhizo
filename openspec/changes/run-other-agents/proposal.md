# Another maker's agent in a cell

## Why

The owner pays for Claude and for GitHub Copilot, and wants to use both from
`rhizo web` with those plans. Neither plan is a key that Rhizo could send for
them: each is used through its maker's own program (`add-web-models` D11). On
the host, such a program runs commands as the person. In a cell it does not:
that is what Rhizo is for.

## What Changes

- **A task can run another agent**: Claude Code or GitHub Copilot CLI,
  unmodified, installed by the person, in a cell of its own.
- **The person signs in to the program itself, once for all its tasks**, from a
  terminal. Rhizo's page never shows, asks for or passes on anything of the
  sign-in, and no sign-in is taken from another program's files.
- **The sign-in is kept in a volume that the tasks of that program share**, so it
  is in no snapshot and no template, and a copy does not sign in again.
- **The cell reaches the names its program needs**, on port 443, and nothing
  else, through a door on the host that sees names and no content.
- **The page shows it as any other task**: answers as they come, thinking,
  tools, files.

This change is a design. No code begins before its open questions are answered
and the changes it waits for are in.

### Out of scope

- Shipping, downloading or modifying either program.
- Keys of a provider's API: `add-web-models` section 2.
- A terminal inside a cell, and the programs' own full-screen interfaces.
- A plan shared by several people.
- Other makers' agents, until somebody asks.

## Capabilities

### New Capabilities

- `other-agents`: another maker's agent in a cell, its sign-in, what it reaches,
  and what copies and snapshots do with it.

## Impact

- `cells`: a small program that starts the agent once per message.
- `cli`: starting such a task, the door in the gate, and the page's choice.
- `docs`: how to install each program, and `docs/security.md`.
- Dependencies: none.
- Waits for `add-cell-processes` (6 to 8) and for a program larger than a cell's
  files (design D3).
