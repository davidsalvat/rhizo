# Cells made by asking for them

## Why

The owner wants to say to a chat what they need ("a cell that analyses my CSV
with Python, without internet") and have it prepared, seeing on the page what it
can do. They want to approve rules once, and after that only the exceptions.

Most of what this needs is in the kernel. What is missing is on the host: one
description of a cell, one place that checks it against the owner's rules, and
a card drawn from it.

## What Changes

- **The sheet**: a file that says all a cell gets: program or image, memory, CPU,
  network, files, model, skills, whether it may have children, and when it ends.
  What it does not say is closed.
- **Skills**: a folder with instructions, optional tools and the permissions it
  asks for, used by its digest. It asks and never gives. The first ones are ours.
- **The card and the form** on the page, both drawn by `rhizo` from the sheet.
- **Groups with rules**: totals the kernel holds, and rules `rhizo` checks. Inside
  them cells are made, tried, corrected and ended without asking. Outside, a card
  with only what is different.
- **Three agents, one after another**: a designer that fills in the sheet, later a
  builder and a tester. None of them can make a cell: `rhizo` does.
- **A summary**, a button that stops a group, and an end for cells nobody uses.

### Out of scope

- Skills of third parties: the last step, with a design of its own (D12).
- Rules, keys or approvals from the local network (`add-web-models`, D2).
- Network rules by name, such as `api.example.com`: the kernel filters
  addresses. Until a change brings them, no skill of ours needs the network.
- Several agents working on the same sheet at once.

## Capabilities

### New Capabilities

- `cell-creator`: the sheet, skills, the card, groups and their rules, and what
  the agents that prepare cells may do.

## Impact

- `cli`: the sheet, the rules, the skills and `rhizo create`; parts of `web/` and
  of the page.
- `cells/chat`: two tools, `propose` and `read_skill`.
- The kernel: nothing for steps 1 to 3. The control protocol gets two small
  additions, for files over 1 MiB and for children (D2), each with a version the
  coordinator gives.
- Needs: the rights and the confirmation of `add-web-models` (1.2) for the card,
  the tools' cell of `add-chat-tools` for skills with code.
- Hotspot: `docs/security.md`. Dependencies: none new.
- No benchmarked path changes.
