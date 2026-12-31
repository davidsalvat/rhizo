# Tasks

Section 1 is begun, as nothing in it depends on what the owner may still change
after reading the design. Each task is a pull request. After each section, what
there is works.

## 1. The sheet and the skills

- [x] 1.1 The sheet: reading, what is left out, resolving, its fixed form and digest (D2). Verify: host tests of each bound, of an unknown key and of each closed default; a property test that no bytes make it panic and that reading its fixed form gives the same digest; one file changed after resolving is refused.
- [x] 1.2 Skills: the format, the digest, the bounds and the four of ours (D6). Verify: host tests of a link, of a name that leaves the folder, of a permission the sheet does not give, and that one changed letter gives another digest.
- [x] 1.3 `rhizo create FILE`: shows the sheet, asks, and makes the cell (D3). Verify: the `control` step makes one and `rhizo ps --tree` and `stats` agree with each line of the sheet; without a terminal it needs the code; a sheet with `children` is refused, saying why.
- [x] 1.4 `read_skill` in the chat agent. Verify: host tests with the fake model; the size of the first message with four skills, in the pull request.

## 2. The card and the form

- [x] 2.1 The card and the form (D7), for the sessions there are: all of this computer. That a network session gets 403 is checked with the task that brings them (5.x of `add-web-chat`). Verify: a host test that an answer with another digest makes nothing; the browser test with a hostile cell puts marks, markup and characters that reorder text in the purpose and in the agent's words, and the card's figures stay those of the sheet.
- [ ] 2.2 Files over 1 MiB, in parts, before the program starts (D2). A protocol version of the coordinator's, after that of `add-cell-processes`, which changes `run` too. Verify: decoding tests; an in-kernel test of a cell that ends between parts and of no memory for one.
- [x] 2.3 `[model]`: an agent to talk to, with its model and its skills, by `rhizo create`, on the page and within the rules of a group (D2, D5). Verify: host tests of what is refused beside it, of a server on another computer and of a group without models; a browser test; the `control` step makes one in a group, which answers with its model, reaches the gate alone and is given another model.

## 3. By talking

- [x] 3.1 The designer (D8). Verify: the `control` step with the fake model: a good sheet, one corrected, one that never is, which opens the form; its cell reaches nothing but its model.
- [ ] 3.2 Tried by the owner: 20 requests on their model, and each skill with and without. Verify: the table is in the pull request, and D8's rule is followed.

## 4. Groups and their rules

- [x] 4.1 The group's cell and its rules, by `rhizo group` and `rhizo create --group` (D4, D5). Verify: a property test that a sheet made without asking is within the rules line by line; host tests of files, of files with network and of rules for what is always asked; the `control` step has two cells that together ask for more than the total, and one is refused, also with the owner's yes, and stopping ends all.
- [x] 4.2 Groups on the page: their button, the cards that wait and the answers (D5). Verify: host tests of a no that is remembered, of the ninth card and that work goes on while a card waits; the total holds after `rhizo web` is killed.
- [x] 4.3 Unused cells, the end and the summary (D10). Verify: host tests with the time passed in; the `control` step has an unused cell suspended, one that polls ended by its deadline, and the summary equal to the audit log.
- [ ] 4.4 Children: the `spawn` right from the host, in a protocol version of the coordinator's. Verify: decoding and in-kernel tests; a child past its mother's limits or network is refused.

## 5. Builder and tester

- [x] 5.1 The checks, run and compared by `rhizo` (D9): how a cell ends and what it prints. Verify: host tests of a wrong code, a wrong text and made-up data; the `control` step has a program that says that it works and a check that fails, one that does not end, and the result is a failure.
- [ ] 5.1b A file that a check expects (D9). After `add-cell-processes`: the host reads the files of a cell that runs, and a program ends as it has written its own. Verify: a host test of a wrong file; the `control` step has one right and one wrong.
- [x] 5.2a The two agents, `rhizo write SHEET CHECKS`: one writes the checks and another the program, which is kept once it passes them. Verify: the `control` step goes from a sheet to a tested program with the fake model, by way of one that fails, and keeps none that never passes; a known word in the name and the data of the owner's file is in no request to the model.
- [x] 5.2b On the page: a cell that its designer proposed and that needs a program gets one so, and a group's summary has the checks passed and failed. Verify: the `control` step goes from a message to a tested cell, with and without a group, and to one whose program never passes; host tests of what is refused before anything is tried, and that a file of the owner's is never taken for one of these programs.

## 6. Keeping one

- [x] 6.1 Keeping a cell that works (D11), from the page. Verify: a host test that a known word of the conversation and of the data is not in what is kept, and that a program agents wrote outlives `rhizo down`; a browser test; the `control` step keeps one, uses it and forgets it.
- [x] 6.2 `docs/security.md` with the whole of it. Verify: read by the coordinator against the code.
- [ ] 6.3 One kept as a skill of the owner, once an agent from a sheet has tools. Verify: an agent runs its program.

## 7. Skills of third parties

- [ ] 7.1 Their design: who signs, who reviews and how one is withdrawn. Verify: read by the coordinator and shown to the owner.
