# What needs you, in one list

## Why

With several tasks at work in `rhizo web`, what waits for its user is spread
over them: an answer in one, a cell outside the rules of its group in another,
a task that could not start in a third. A module that a cell asks for is not on
the page at all: `rhizo approvals` lists it in a terminal. So one opens task
after task to find out where one is missed, and an agent may wait for hours for
a yes that takes a second.

## What Changes

- **One list, "Needs you"**, over all tasks, above them. What holds work up
  comes first, and among equals what has waited longest. Each row has the name
  of the task, one reason and how long it has waited.
- **A row opens where it is dealt with**: the task, at the line it is about.
- **What is in it**: modules and cells that wait for a yes, tasks that did not
  start, tasks whose agent ended, and answers not seen.
- **Modules approved from the page**, with all that `rhizo approvals` shows of
  each, by who may administer, confirmed and recorded.

### Out of scope

- Questions of an agent with answers to choose from: the agents have no way to
  ask one yet.
- Goals, loops, tests and pull requests. A row takes any one reason, so a task
  that stops by itself has a place later.
- Notices outside the page: sound, mail, the system's notifications.

## Capabilities

### New Capabilities

- `web-needs-you`: what waits for the user of `rhizo web`, in one list, and the
  answers given from it.

## Impact

- `cli`: `src/web/` and the page. No change to the kernel, the control protocol
  or the agents, and no new dependency.
- It needs `add-web-models` for who may administer, the confirmation and the
  records, which are there.
- No benchmarked path changes.
