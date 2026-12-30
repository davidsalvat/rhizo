# Tasks

No code before the owner has approved the design. Each section is one pull
request on top of the one before.

## 1. One session

- [ ] 1.1 Move the conversation out of the terminal code (D1). Verify: the tests of `chat.rs` and the recorded conversation of the `control` step pass unchanged; `chat.turn_us` stays level; host tests of the session alone for forks, waiting messages, tool calls read and a branch that ends in a turn.

## 2. The page, on this computer

- [ ] 2.1 The HTTP server with its bounds (D3). Verify: host tests for each bound, and a property test that no bytes sent make it panic or pass a request without a session.
- [ ] 2.2 The way in (D4). Verify: host tests that a link works once; that the cookie without the token, the token without the cookie, another `Host`, another `Origin` and a `GET` of a command are refused; and that a port cells reach is refused.
- [ ] 2.3 `rhizo web` and the page with the conversation (D2, D7). Verify: the `control` step talks to the fake model through HTTP, tool call included.
- [ ] 2.4 The browser test (D7), run in CI. Verify: it fails when the script writes a cell's line as markup and the policy is off, each tried once by hand and said in the pull request.

## 3. The tree

- [ ] 3.1 Fork, switch, suspend, resume, end and new (D2). Verify: the `control` step does each through HTTP and `rhizo ps` agrees; a cell of no branch is refused; a branch ended or suspended from another terminal shows so.
- [ ] 3.2 The page at the width of a phone, in light and dark, by keyboard. Verify: images of each in the pull request.

## 4. The local network

- [ ] 4.1 `--lan`, the certificate, the password, the limits of tries, names and sessions (D5, D6). Verify: host tests that public and wildcard addresses and a port cells reach are refused, a public peer gets nothing, plain HTTP gets nothing, the sixth try in a minute is refused even if right, an ended session is refused at its next request and its open stream closed, and that the certificate is the one whose fingerprint was printed, also after a restart.
- [ ] 4.2 `docs/security.md`, whole review of sections 2 to 4 before this one merges.

## 5. The files

- [ ] 5.1 The two requests (D8), protocol version 21. Tell the coordinator before starting: `rhizo-fs` is getting a lock for cells of several processes, and the reads go through what is there then. Verify: decoding tests; in-kernel tests with links, a pipe, a device, a file that shrinks between parts, 16,384 names, names made and removed between parts, and memory short for a part; a scope without `--save` is refused, and one with it reads nothing through a view of a cell outside it, a volume or `/run/rhizo`; the audit log has them.
- [ ] 5.2 The files on the page, and what changed since the fork (D8). Verify: the `control` step writes a file, forks, changes it in the copy and sees it changed there and not in the origin; a copy answers while the origin's files are read, and the origin's next message waits for them; the time that takes, for a usual conversation and at the bounds, in the pull request; host tests of the bounds; the browser test with hostile names and contents.

## 6. The guide

- [ ] 6.1 `docs/web.md`: starting it, entering, checking the certificate in each browser, what it does not protect from, WSL 2 (D9); a line in the README. Verify: the owner follows it on their computer and from another device; what they could not try stays marked as not verified.
