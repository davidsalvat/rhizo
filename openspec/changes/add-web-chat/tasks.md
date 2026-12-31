# Tasks

The owner approved the design. Each section is one pull request, or a few, on
top of the one before.

## 1. One session

- [x] 1.1 Move the conversation out of the terminal code (D1). Verify: the tests of `chat.rs` and the recorded conversation of the `control` step pass unchanged; Rhizo's part of a turn, as `rhizo chat` prints it, stays level with the program from before on the same VM (`chat.turn_us` does not go through this code), with the figures in the pull request; host tests of the session alone for branches that answer at once, a turn that ends once and a branch that ends in a turn. What only the page uses comes with it, in 3.2: messages that wait on a branch, tool calls told apart, and what was said, each with its host tests.

## 2. The server, on this computer

- [x] 2.1 The HTTP server with its bounds (D3). Verify: host tests for each bound, and a property test that no bytes sent make it panic or pass a request without a session.
- [x] 2.2 The way in (D4). Verify: host tests that a link works once; that the cookie without the token, the token without the cookie, another `Host`, another `Origin` and a `GET` of a command are refused, with no more of the request read than the refusal needs; and that a port cells reach is refused.

## 3. The page

- [x] 3.1 The page's tools, its colours and measures, the pretend server, and the CI job (D10). Verify: the job fails with a byte of `dist/` changed, with a type error and with a colour that is not one of the ten; `cargo build` works with no Bun on the machine; the pull request states each package and its licence.
- [x] 3.2 `rhizo web`: the tasks and their conversations, through HTTP (D1, D2, D3). Verify: the `control` step talks to the fake model so, tool call included; a host test holds the recordings against the server's events. A line of a cell, the output held for a client while it waits for a reply, the messages that wait and what was said have a bound, each with a host test. A model's answer that holds a marker line ends no turn, nor do the names it gives a tool and its arguments, tried on both agents. Quiet streams of pages that went give their places back: a test opens and drops more than 64 with no event and still gets in. A session ends after 12 hours with no request open, and one more than 64 ends the one unused for longest. No lock is held while a stream waits: a test has a stuck browser beside another that goes on.
- [x] 3.3 The page with its tasks and conversation, in both modes (D2, D7). Verify: Playwright tests against the pretend server for a slow answer, a message that does not arrive, a draft kept and the shortcuts, which do nothing while one types; more open pages than a browser has connections for one server (6) still send messages.
- [x] 3.4 The browser test with a hostile cell (D7), run in CI. Verify: it fails when the page writes a cell's line as markup and the policy is off, each tried once by hand and said in the pull request. The page keeps at most 256 KiB of a task, and says so with the server's words; with a cell that prints as fast as it can, the browser test sees the page within that bound and its box still takes a message, which shows and arrives.
- [x] 3.5 The width of a phone, light and dark, keyboard only. Verify: images of each in the pull request; contrast of 4.5 for all text. What is sent while a task begins shows at once too. Verify: a Playwright test of each, and of another task opened while one begins.
- [x] 3.6 The page says when an agent has no tools (`add-chat-tools`). Verify: a Playwright test, and the `control` step with `--tools none` and for a kernel without Python.
- [x] 3.7 An answer's marks are shown, the compact mode can be read, and what is sent comes into view (D2, D7). Verify: host tests of the reader, one with 256 KiB of each kind of nested or repeated mark; the browser test with a hostile cell gets links, images, tags in marks and characters that reorder an address, and fails when a link can be pressed, tried once by hand; Playwright tests that no text is under 13 pixels in either mode and lines keep their measure on a wide screen, and that an answer moves nobody who reads above.
- [x] 3.8 A full VM is said as such, a message waits for its agent, and a task can be deleted (D2). Verify: the `control` step fills a VM, sees the words on the page and in `rhizo chat`, deletes a task and gets the kept message answered; it fails before the change; host tests that what waits is given in order once an agent starts, that a deleted task leaves nothing and its number is not used again, also while its agent starts, and that 256 deleted ones leave room for 256 more; Playwright tests of both, the question by keyboard too.
- [x] 3.9 Thoughts and steps in one line, and notices (D2). Verify: Playwright tests with a recording of eight rounds, one failed, of the words while it works and of an answer cut; the hostile test opens the line; images in light, dark and on a phone.
- [x] 3.10 Formulas (D7), with KaTeX. Verify: tests of each pair of marks, of money, of a text in pieces, of hostile and very large formulas, and of the time of the longest text; the hostile test on the real server, which also sees that a page without formulas asks for no font; images in light, dark and on a phone.

## 4. Ideas and Stop

- [x] 4.1 Several ideas, use and bring back (D2). Verify: the `control` step does each through HTTP and `rhizo ps` agrees; a cell of no task is refused; a task ended or suspended from a terminal shows so, and a message wakes the second; the seventeenth set aside ends the first; a task deleted ends those set aside from it.
- [x] 4.2 Stop (D2). First the time and memory of the copy before a message, for a branch with a module child and for one with 40 MiB touched, to the coordinator: past some tens of milliseconds, whether every message gets a copy is decided again. Verify: the `control` step stops a turn whose model never answers, and the task goes on with the files and the conversation from before it; no copy is left after a turn ends; those figures in the pull request; with no room for it the message is sent and the page says so.

## 5. The local network

- [ ] 5.1 `--lan`, the certificate, the password, the limits of tries, names and sessions (D5, D6). Verify: host tests that a guest's session is refused every command of the table that is not for it, and the end of a session that is here; that the cookie, the token and the name of each address open nothing on the other; that public and wildcard addresses and a port cells reach are refused, a public peer gets nothing, plain HTTP gets nothing, the sixth try in a minute is refused even if right, an ended session is refused at its next request and its open stream closed, and that the certificate is the one whose fingerprint was printed, also after a restart.
- [ ] 5.2 `docs/security.md`, whole review of sections 2 to 5 before this one merges.

## 6. The files

- [x] 6.1 The two requests (D8), protocol version 20. Verify: decoding tests; in-kernel tests with links, a pipe, a device, a file that shrinks between parts, 16,384 names, names made and removed between parts, and memory short for a part; a scope without `--save` is refused, and one with it reads nothing through a view of a cell outside it, a volume or `/run/rhizo`; the audit log has them.
- [x] 6.2 The files on the page, and what changed since the fork (D8). Verify: the `control` step writes a file, forks, changes it in the copy and sees it changed there and not in the origin; a copy answers while the origin's files are read, and the origin's next message waits for them; the time that takes, for a usual conversation and at the bounds, in the pull request; host tests of the bounds; the browser test with hostile names and contents.
- [x] 6.3 Notes on lines, sent as one message (D8). Verify: a Playwright test with notes in two files; the message the agent gets has each path, line and note.

## 7. The guide

- [ ] 7.1 `docs/web.md`: starting it, entering, checking the certificate in each browser, what it does not protect from, WSL 2 (D9); how to work on the page; that older Safari has no scroll anchoring, among what was not tried; a line in the README. Verify: the owner follows it on their computer and from another device; what they could not try stays marked as not verified.
