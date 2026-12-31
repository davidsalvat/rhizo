# Tasks

This is a design. Section 1 waits for the answers to the open questions of
`design.md` and for the changes of its D8. Each task is a pull request.

## 1. Whether it runs

- [ ] 1.1 Claude Code in a cell with several processes, from a volume, without a sign-in: the calls and files it does not do without, the time to the first line, the memory; and with a made-up sign-in, the two points of D5. Verify: it prints its version and its "not signed in" in a cell of a control kernel; the table of D8 corrected; the pull request says what was found and whether to go on.

## 2. Claude Code

- [ ] 2.1 The door for names in the gate (D6). Verify: host tests of a name outside the list, another port, another task's secret, an address, a name that resolves to each kind of address that is not public and to another one the second time, a request without end, too many connections, and a side that goes away; a property test that no bytes make it panic or open a connection.
- [ ] 2.2 `courier` (D2) against a pretend program that writes Claude Code's lines as documented. Verify: host tests of its words, thinking, tools and end, of a line without end, an unknown kind and a program that dies; an in-kernel test of two messages in one conversation.
- [ ] 2.3 The volume of the sign-in, `rhizo agent sign-in` and `sign-out`, and the task's copy, sleep, save and removal (D4, D5). Verify: the `control` step signs in once to the pretend program, whose token is known, has two tasks and a copy answer without signing in again, does each row of D5's table, and finds the token only in the volume.
- [ ] 2.4 The page (D7). Verify: Playwright tests of a task without the program, signed out, not accepted, and answering; a host test of a session from the local network.
- [ ] 2.5 The guide (installing, signing in, signing out at the maker) and `docs/security.md` (D5's last part, D6's). Verify: `cargo xtask check` and the links.
- [ ] 2.6 Tried by the owner with their own plan. Verify: a conversation with a command, a file and a search; a copy; a night asleep; what the program used beside what its maker shows.

## 3. Copilot CLI

- [ ] 3.1 Whether it runs, its lines, names and sign-in. Verify: 1.1, 2.2, 2.3 and 2.6 for it.
