# Tasks

Section 1 is begun, as nothing in it depends on what the owner may still change
after reading the design. Each task is a pull request. After each section, what
there is works.

## 1. The sheet and the skills

- [ ] 1.1 The sheet: reading, what is left out, resolving, its fixed form and digest (D2). Verify: host tests of each bound, of an unknown key and of each closed default; a property test that no bytes make it panic and that reading its fixed form gives the same digest; one file changed after resolving is refused.
- [ ] 1.2 Skills: the format, the digest, the bounds and the four of ours (D6). Verify: host tests of a link, of a name that leaves the folder, of a permission the sheet does not give, and that one changed letter gives another digest.
- [ ] 1.3 `rhizo create FILE`: shows the sheet, asks, and makes the cell (D3). Verify: the `control` step makes one and `rhizo ps --tree` and `stats` agree with each line of the sheet; without a terminal it needs the code; a sheet with `children` is refused, saying why.
- [ ] 1.4 `read_skill` in the chat agent. Verify: host tests with the fake model; the size of the first message with four skills, in the pull request.

## 2. The card and the form

- [ ] 2.1 The card and the form (D7). Verify: host tests that a network session gets 403 and that an answer with another digest makes nothing; the browser test with a hostile cell puts marks, markup and characters that reorder text in the purpose and in the agent's words, and the card's figures stay those of the sheet.
- [ ] 2.2 Files over 1 MiB, in parts. Tell the coordinator before starting: a protocol version. Verify: decoding tests; an in-kernel test of a cell that ends between parts and of no memory for one.

## 3. By talking

- [ ] 3.1 The designer (D8). Verify: the `control` step with the fake model: a good sheet, one corrected, one that never is, which opens the form; its cell reaches nothing but its model.
- [ ] 3.2 Tried by the owner: 20 requests on their model, and each skill with and without. Verify: the table is in the pull request, and D8's rule is followed.

## 4. Groups and their rules

<<<<<<< 034c3060311c79314903d5538241a1848ddc55a6
- [x] 4.1 The group's cell and its rules, by `rhizo group` and `rhizo create --group` (D4, D5). Verify: a property test that a sheet made without asking is within the rules line by line; host tests of files, of files with network and of rules for what is always asked; the `control` step has two cells that together ask for more than the total, and one is refused, also with the owner's yes, and stopping ends all.
- [x] 4.2 Groups on the page: their button, the cards that wait and the answers (D5). Verify: host tests of a no that is remembered, of the ninth card and that work goes on while a card waits; the total holds after `rhizo web` is killed.
=======
- [ ] 4.1 The group's cell and its button (D4). Verify: the `control` step has two cells that together ask for more than the total, and one is refused; stopping ends all; the total holds after `rhizo web` is killed.
- [ ] 4.2 The rules and the exceptions (D5). Verify: a property test that a sheet made without asking is within the rules line by line; host tests of each thing that is always asked, of files and network together, of a no that is remembered, and that work goes on while a card waits.
>>>>>>> f97d5e3fcb00200863ee94085a0ce7e1904f987d
- [ ] 4.3 Unused cells, the end and the summary (D10). Verify: host tests with the time passed in; the `control` step has an unused cell suspended, one that polls ended by its deadline, and the summary equal to the audit log.
- [ ] 4.4 Children: the `spawn` right from the host, in a protocol version of the coordinator's. Verify: decoding and in-kernel tests; a child past its mother's limits or network is refused.

## 5. Builder and tester

- [ ] 5.1 The checks, run and compared by `rhizo` (D9). Verify: host tests of a wrong code, text and file, and of a check without end; the `control` step has a tester's opinion that says yes and a check that fails, and the result is a failure.
- [ ] 5.2 The two agents. Verify: the `control` step goes from a request to a tested cell with the fake model; a known word in the owner's file is found in no message, file or memory of the builder or the tester.

## 6. Keeping one

- [ ] 6.1 Keeping a cell that works as a skill (D11), and `docs/security.md` with the whole of it. Verify: a known word of the conversation and of the data is not in what is kept.

## 7. Skills of third parties

- [ ] 7.1 Their design: who signs, who reviews and how one is withdrawn. Verify: read by the coordinator and shown to the owner.
