//! Parts of the `control` step: a chat and what cells print.

use super::*;

/// How long a chat step may take (CPython under emulation starts in
/// seconds).
pub(super) const CHAT_STEP: Duration = Duration::from_secs(120);

/// `rhizo chat` driven through pipes, as someone typing would; every line
/// it prints goes to `log` as `chat| LINE`.
pub(super) struct Chat<'a> {
    pub(super) child: Child,
    pub(super) stdin: Option<ChildStdin>,
    pub(super) lines: Receiver<String>,
    pub(super) log: &'a std::cell::RefCell<String>,
}

impl<'a> Chat<'a> {
    pub(super) fn start(
        rhizo: &Path,
        state: &Path,
        words: &[&str],
        log: &'a std::cell::RefCell<String>,
    ) -> Result<Self> {
        log.borrow_mut()
            .push_str(&format!("$ rhizo {}\n", words.join(" ")));
        let mut child = Command::new(rhizo)
            .arg("--state")
            .arg(state)
            .args(words)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .map_err(|e| format!("cannot run {}: {e}", rhizo.display()))?;
        let stdin = child.stdin.take();
        let stdout = child.stdout.take().expect("stdout is piped");
        let (tx, lines) = mpsc::channel();
        thread::spawn(move || {
            for line in std::io::BufRead::lines(std::io::BufReader::new(stdout))
                .map_while(std::result::Result::ok)
            {
                let _ = tx.send(line);
            }
        });
        Ok(Chat {
            child,
            stdin,
            lines,
            log,
        })
    }

    /// The lines printed up to the first that starts with `end`, that one
    /// included.
    pub(super) fn until(&mut self, end: &str) -> Result<String> {
        let mut seen = String::new();
        loop {
            let line = self
                .lines
                .recv_timeout(CHAT_STEP)
                .map_err(|_| format!("`rhizo chat` printed no `{end}`"))?;
            self.log.borrow_mut().push_str(&format!("chat| {line}\n"));
            seen.push_str(&line);
            seen.push('\n');
            if line.starts_with("[rhizo] error") {
                return Err(format!("`rhizo chat` said: {line}"));
            }
            if line.starts_with(end) {
                return Ok(seen);
            }
        }
    }

    /// Types `line`, then reads up to `end`.
    pub(super) fn send(&mut self, line: &str, end: &str) -> Result<String> {
        let stdin = self.stdin.as_mut().ok_or("the chat's input is closed")?;
        stdin
            .write_all(format!("{line}\n").as_bytes())
            .map_err(|e| format!("cannot type into `rhizo chat`: {e}"))?;
        self.until(end)
    }

    /// Closes its input (Ctrl-D) and waits for it to end: whether it
    /// succeeded, and what it printed last.
    pub(super) fn finish(mut self) -> Result<(bool, String)> {
        drop(self.stdin.take());
        let deadline = Instant::now() + CHAT_STEP;
        let status = loop {
            match self.child.try_wait() {
                Ok(Some(status)) => break status,
                Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(10)),
                _ => return Err("`rhizo chat` did not end after its input closed".into()),
            }
        };
        let rest: String = self.lines.iter().map(|l| format!("{l}\n")).collect();
        for line in rest.lines() {
            self.log.borrow_mut().push_str(&format!("chat| {line}\n"));
        }
        Ok((status.success(), rest))
    }
}

impl Drop for Chat<'_> {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Spec `streamed-answers`, "A slow model": `rhizo chat` writes the first words
/// while the model's server still holds the last one, and of the thinking only
/// that there is some.
pub(super) fn words_come_as_they_are_sent(rhizo: &Path, state: &Path, llm: &str) -> Result {
    let mut child = Command::new(rhizo)
        .arg("--state")
        .arg(state)
        .args(["chat", "--llm", llm, "--model", "fake", "--tools", "none"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .map_err(|e| format!("cannot run `rhizo chat`: {e}"))?;
    let mut stdin = child.stdin.take().ok_or("stdin is piped")?;
    let mut stdout = child.stdout.take().ok_or("stdout is piped")?;
    let (tx, pieces) = mpsc::channel();
    thread::spawn(move || {
        let mut buf = [0; 4096];
        while let Ok(n @ 1..) = stdout.read(&mut buf) {
            let _ = tx.send(buf[..n].to_vec());
        }
    });
    let until = |end: &str| -> Result<String> {
        let mut seen = String::new();
        while !seen.contains(end) {
            let piece = pieces.recv_timeout(CHAT_STEP);
            let piece = piece.map_err(|_| format!("`rhizo chat` wrote no `{end}`: {seen}"))?;
            seen += &String::from_utf8_lossy(&piece);
        }
        Ok(seen)
    };
    until("[rhizo] ready")?;
    writeln!(stdin, "{}", crate::hostnet::SLOWLY).map_err(|e| e.to_string())?;
    let first = until("[thinking]\nOne two")?;
    crate::hostnet::go_on();
    let rest = until("[rhizo] model ")?;
    drop(stdin);
    until(" exited 0")?;
    let _ = child.wait();
    match !first.contains("three") && !first.contains("I think") && rest.contains("three.\n") {
        true => Ok(()),
        false => Err(format!("wrote {first}, then {rest}")),
    }
}

/// Spec `workloads`, "Another limit": of 8 requests one is a review, which the
/// terminal only tells of, and the last an answer.
pub(super) fn as_many_steps_as_told(
    rhizo: &Path,
    state: &Path,
    llm: &str,
    log: &std::cell::RefCell<String>,
    ok: &dyn Fn(&[&str]) -> Result<String>,
) -> Result {
    let words = ["chat", "--llm", llm, "--model", "fake", "--steps", "8"];
    let mut talk = Chat::start(rhizo, state, &words, log)?;
    let started = talk.until("[rhizo] ready")?;
    let cell = between(&started, "[rhizo] chat cell ", ":")?;
    let said = talk.send(crate::hostnet::CALLING, "[rhizo] model ")?;
    // Spec `fitted-answers`: a level typed goes with the next message.
    let wrong = format!("/level quick\n{}", crate::hostnet::WRONG);
    let right = talk.send(&wrong, "[rhizo] model ")?;
    drop(talk);
    if !right.contains("Correction: 4 -> 5\nIt is 5.\n") {
        return Err(format!("no correction at the quick level: {right}"));
    }
    ok(&["kill", &cell])?;
    let told = [
        ("[tool] run_python\n", 6),
        ("[reviewing its work]\n", 1),
        (crate::hostnet::REVIEWED, 0),
        ("No tools: message ", 1),
    ];
    match told
        .iter()
        .all(|(text, n)| said.matches(text).count() == *n)
    {
        true => Ok(()),
        false => Err(format!("not {told:?}: {said}")),
    }
}

/// Asks the gate for each path it is given: how many answers there are, and
/// the first line of one.
const ASKS: &str = "import socket, sys
body = b'{\"messages\": []}'
said = set()
for path in sys.argv[3:]:
    s = socket.create_connection((sys.argv[1], int(sys.argv[2])))
    head = 'POST /%s/v1/chat/completions HTTP/1.1\\r\\nHost: a\\r\\n' % path
    head += 'Content-Type: application/json\\r\\nContent-Length: %d\\r\\n\\r\\n' % len(body)
    s.sendall(head.encode() + body)
    got = b''
    while more := s.recv(4096):
        got += more
    said.add(got)
print(len(said), 'answer:', said.pop().split(b'\\r\\n')[0].decode())
";

/// Spec `web-models`, "Another task's path": a cell that reaches the gate
/// gets the same for a path that is nobody's and for all that the host's
/// files say of the paths there are.
pub(super) fn others_paths_say_nothing(
    state: &Path,
    host: &str,
    ok: &dyn Fn(&[&str]) -> Result<String>,
) -> Result {
    let read = |name: &str| {
        let file = state.join(name);
        std::fs::read_to_string(&file).map_err(|e| format!("cannot read {}: {e}", file.display()))
    };
    let port = read("gate.port")?;
    let port = port.trim();
    let paths: serde_json::Value =
        serde_json::from_str(&read("gate/gate.json")?).map_err(|e| format!("gate.json: {e}"))?;
    let kept = paths[0]["path"].as_str().ok_or("no path is kept")?;
    let gate = format!("http://{host}:{port}");
    let file = format!("/app/asks.py={ASKS}");
    let nobody = "0".repeat(32);
    let out = ok(&[
        "run",
        "python",
        "--egress",
        "model",
        "--llm",
        &gate,
        "--file",
        &file,
        "--",
        "/app/asks.py",
        host,
        port,
        &nobody,
        kept,
        &kept[..32],
        &kept[..1],
        "",
    ])?;
    match out.contains("1 answer: HTTP/1.1 404 ") {
        true => Ok(()),
        false => Err(format!("a path is told from another: {out}")),
    }
}

/// `rhizo chat --tools none`, which needs no CPython in the kernel: the
/// conversation goes on over a fork, the agent may add nothing, and no
/// module is loaded for it. With no CPython, a chat with no `--tools` is
/// the same and says so.
pub(super) fn without_tools(
    rhizo: &Path,
    state: &Path,
    llm: &str,
    log: &std::cell::RefCell<String>,
    ok: &dyn Fn(&[&str]) -> Result<String>,
) -> Result {
    let told = |seen: &str, n: u32| match seen.contains(&format!("No tools: message {n}.\n")) {
        true => Ok(()),
        false => Err(format!("not told of message {n}, without tools: {seen}")),
    };
    let modules = ok(&["module", "list"])?;
    let words = ["chat", "--llm", llm, "--model", "fake", "--tools", "none"];
    let mut talk = Chat::start(rhizo, state, &words, log)?;
    let started = talk.until("[rhizo] ready")?;
    let cell = started
        .split_once("[rhizo] chat cell ")
        .and_then(|(_, rest)| rest.split_once(": the static agent without tools, "))
        .map(|(id, _)| id.to_string())
        .ok_or_else(|| format!("no agent without tools: {started}"))?;
    if !started.contains(&format!("(`rhizo kill {cell}` ends it)")) {
        return Err(format!("not told how to end its cell: {started}"));
    }
    told(&talk.send("One", "[rhizo] model ")?, 1)?;
    let forked = talk.send("/fork 1", "[rhizo] forked")?;
    let copy = forked
        .split_once("into [")
        .and_then(|(_, rest)| rest.split(']').next())
        .ok_or_else(|| format!("no branch: {forked}"))?;
    told(&talk.send("Two", "[rhizo] model ")?, 2)?;
    talk.send(&format!("/switch {copy}"), "[rhizo] now talking")?;
    told(&talk.send("Two", "[rhizo] model ")?, 2)?;
    let tree = ok(&["ps", "--tree"])?;
    let row = |id: &str| tree.lines().find(|l| l.split(' ').next() == Some(id));
    for id in [&cell[..], copy] {
        if !row(id).is_some_and(|l| l.contains(" 0 cells")) {
            return Err(format!("cell {id} may have children: {tree}"));
        }
    }
    if ok(&["module", "list"])? != modules {
        return Err("a module was loaded for an agent without tools".into());
    }
    drop(talk);
    for id in [&cell[..], copy] {
        ok(&["kill", id])?;
    }
    if crate::cpython::root().join("usr/bin/python3").exists() {
        return Ok(());
    }
    let mut talk = Chat::start(rhizo, state, &words[..5], log)?;
    let started = talk.until("[rhizo] ready")?;
    if !started.contains("[rhizo] no Python in this kernel: the agent has no tools") {
        return Err(format!("not told that it has no tools: {started}"));
    }
    told(&talk.send("One", "[rhizo] model ")?, 1)?;
    match talk.finish()?.0 {
        true => Ok(()),
        false => Err("the agent did not end with its input".into()),
    }
}

/// What `said` has between `before` and `after`, a cell's number for one.
fn between(said: &str, before: &str, after: &str) -> Result<String> {
    (said
        .split_once(before)
        .and_then(|(_, rest)| rest.split_once(after)))
    .map(|(id, _)| id.to_string())
    .ok_or_else(|| format!("no `{before}`: {said}"))
}

/// The answer to a snippet in `language`, `js` or `py`, as the model read it,
/// without the quotes a string is shown in.
fn snippet(talk: &mut Chat, language: &str, code: &str) -> Result<String> {
    let seen = talk.send(&format!("{language}: {code}"), "[rhizo] model ")?;
    let (_, printed) = (seen.split_once("The snippet printed "))
        .ok_or_else(|| format!("no answer after `{code}`: {seen}"))?;
    let end = printed.rfind(".\n[rhizo]").unwrap_or(printed.len());
    Ok(printed[..end].trim_matches('\'').to_string())
}

fn gives(talk: &mut Chat, language: &str, code: &str, expected: &str) -> Result {
    match snippet(talk, language, code)? {
        got if got == expected => Ok(()),
        got => Err(format!("`{code}` gave `{got}`, not `{expected}`")),
    }
}

/// The row of `agent` in `rhizo ps --tree`, and its tools' cell, the next one.
fn rows(ok: &dyn Fn(&[&str]) -> Result<String>, agent: &str) -> Result<(String, String)> {
    let tree = ok(&["ps", "--tree"])?;
    let id = |l: &str| l.split(' ').next().unwrap_or_default().to_string();
    let mut rows = tree.lines().map(str::trim_start);
    let row = (rows.find(|l| id(l) == agent)).ok_or_else(|| format!("no cell {agent}: {tree}"))?;
    Ok((row.into(), rows.next().map(id).unwrap_or_default()))
}

/// Where the agent of `row` gets its model, the one address it may reach.
fn model_of(row: &str) -> Result<(String, String)> {
    Ok((between(row, "tcp:", "/32:")?, between(row, "/32:", " ")?))
}

/// `rhizo chat --tools bun` in a VM without room for it: refused before
/// anything is fetched, with the line that starts one large enough.
pub(super) fn no_room_for_bun(state: &Path, rhizo: super::sheets::Run) -> Result {
    let bun = ["chat", "--llm", "http://127.0.0.1:9", "--model", "fake"];
    let (began, said) = rhizo(&[&bun[..], &["--tools", "bun", "--yes"]].concat())?;
    let fetched = state.join("images/pins.json").exists();
    match !began && said.contains("`rhizo up --memory 1024") && !fetched {
        true => Ok(()),
        false => Err(format!("a VM too small (fetched: {fetched}): {said}")),
    }
}

/// `rhizo chat --tools bun`, whose image is fetched here: variables and files
/// last from one message to the next, over a fork, each branch with its own,
/// and over a suspend; nothing is in reach of a snippet; and a tools' cell
/// that ends is replaced.
pub(super) fn with_bun(
    rhizo: &Path,
    state: &Path,
    llm: &str,
    log: &std::cell::RefCell<String>,
    ok: &dyn Fn(&[&str]) -> Result<String>,
) -> Result {
    let js = |talk: &mut Chat, code: &str| snippet(talk, "js", code);
    let is = |talk: &mut Chat, code: &str, expected: &str| gives(talk, "js", code, expected);
    let new = ["chat", "--llm", llm, "--model", "fake", "--tools", "bun"];
    let first = [&new[..], &["--yes"]].concat();
    let mut talk = Chat::start(rhizo, state, &first, log)?;
    let started = talk.until("[rhizo] ready")?;
    for step in [
        "fetching Bun",
        "loading Bun",
        "starting Bun",
        "Bun is ready",
    ] {
        if !started.contains(step) {
            return Err(format!("not told of `{step}`: {started}"));
        }
    }
    let agent = between(
        &started,
        "[rhizo] chat cell ",
        ": the static agent, its tools",
    )?;
    is(
        &mut talk,
        "let n = 40; await Bun.write('/tmp/f', 'one'); n + 1",
        "41",
    )?;
    // The program is mapped without its file, and starts a thread again.
    is(&mut talk, "n + 2", "42")?;
    let (ip, port) = model_of(&rows(ok, &agent)?.0)?;
    let host = format!("http://{ip}:{port}");
    let out = js(
        &mut talk,
        &format!("fetch('{host}').then(() => 'out', e => 'no way')"),
    )?;
    if out != "no way" {
        return Err(format!("a snippet that connects gave `{out}`"));
    }
    let both = "n += 1; [n, await Bun.file('/tmp/f').text()].join()";
    let draw = "[crypto.randomUUID(), Math.random()].join()";
    let forked = talk.send("/fork 1", "[rhizo] forked")?;
    let branch = between(&forked, "into [", "]")?;
    is(&mut talk, both, "41,one")?;
    is(&mut talk, "await Bun.write('/tmp/f', 'two'); 0", "0")?;
    let mut drawn = vec![js(&mut talk, draw)?];
    talk.send(&format!("/switch {branch}"), "[rhizo] now talking")?;
    is(&mut talk, both, "41,one")?;
    is(&mut talk, both, "42,one")?;
    drawn.push(js(&mut talk, draw)?);
    // A chat of its own, from the same warm Bun.
    let mut other = Chat::start(rhizo, state, &new, log)?;
    let started = other.until("[rhizo] ready")?;
    if started.contains("Bun is ready") {
        return Err(format!("the second chat makes Bun again: {started}"));
    }
    let third = between(
        &started,
        "[rhizo] chat cell ",
        ": the static agent, its tools",
    )?;
    drawn.push(js(&mut other, draw)?);
    let parts: Vec<_> = drawn.iter().flat_map(|d| d.split(',')).collect();
    let unlike: std::collections::HashSet<_> = parts.iter().collect();
    if (parts.len(), unlike.len()) != (6, 6) {
        return Err(format!("copies draw the same: {drawn:?}"));
    }
    drop(other);
    ok(&["kill", &third])?;
    // Suspended, and talked to again by another `rhizo`.
    let words = |id: &str| ["chat".to_string(), id.to_string()];
    talk.send("/suspend", "[rhizo] suspended cell")?;
    let again = words(&branch);
    let again: Vec<_> = again.iter().map(String::as_str).collect();
    let mut talk = Chat::start(rhizo, state, &again, log)?;
    talk.until("[rhizo] talking to cell")?;
    is(&mut talk, both, "43,one")?;
    // Its tools' cell ends: the next has nothing of it, and is told.
    ok(&["kill", &rows(ok, &branch)?.1])?;
    let lost = js(&mut talk, "n")?;
    let next = js(&mut talk, "typeof n")?;
    if !lost.contains("no tools' cell") || !next.contains("earlier variables and files are gone") {
        return Err(format!("a lost cell gave `{lost}`, then `{next}`"));
    }
    is(&mut talk, "6 * 7", "42")?;
    drop(talk);
    // More of them than the agent may have sockets, each a channel's end; and
    // a branch that `rhizo fork` made has none until a chat joins it.
    let forked = ok(&["fork", &branch, "1"])?;
    let alone = between(&forked, "into [", "]")?;
    let again = words(&alone);
    let again: Vec<_> = again.iter().map(String::as_str).collect();
    for _ in 0..9 {
        let mut talk = Chat::start(rhizo, state, &again, log)?;
        talk.until("[rhizo] talking to cell")?;
        let got = js(&mut talk, "typeof n")?;
        if !got.contains("earlier variables and files are gone") {
            return Err(format!("a chat that gave new tools: `{got}`"));
        }
        drop(talk);
        ok(&["kill", &rows(ok, &alone)?.1])?;
    }
    ok(&["kill", &alone])?;
    for id in [&agent, &branch] {
        ok(&["kill", id])?;
    }
    Ok(())
}

/// `rhizo chat --tools python`, in the VM of [`with_bun`] and with nothing of
/// the kernel's CPython: what that one shows of Bun, that the modules answer
/// whose files its server removed, that a snippet without end is stopped, and
/// that a chat in each language gets back tools of its own.
pub(super) fn with_python(
    rhizo: &Path,
    state: &Path,
    llm: &str,
    log: &std::cell::RefCell<String>,
    ok: &dyn Fn(&[&str]) -> Result<String>,
) -> Result {
    let py = |talk: &mut Chat, code: &str| snippet(talk, "py", code);
    let is = |talk: &mut Chat, code: &str, expected: &str| gives(talk, "py", code, expected);
    let new = |tools| ["chat", "--llm", llm, "--model", "fake", "--tools", tools];
    let cell = |said: &str| between(said, "[rhizo] chat cell ", ": the static agent, its tools");
    let first = [&new("python")[..], &["--yes"]].concat();
    let mut talk = Chat::start(rhizo, state, &first, log)?;
    let started = talk.until("[rhizo] ready")?;
    for step in ["fetching", "loading", "starting"].map(|s| format!("{s} Python")) {
        if !started.contains(&step) {
            return Err(format!("not told of `{step}`: {started}"));
        }
    }
    let agent = cell(&started)?;
    is(
        &mut talk,
        "n = 40; open('/tmp/f', 'w').write('one'); n + 1",
        "41",
    )?;
    is(
        &mut talk,
        "import ctypes, sqlite3, ssl, zoneinfo; \
         sql = sqlite3.connect(':memory:').execute('select 6 * 7'); \
         [ctypes.CDLL(None).abs(-3), *sql.fetchone(), len(ssl.RAND_bytes(4)), \
         zoneinfo.ZoneInfo('Europe/Madrid').key]",
        "[3, 42, 4, 'Europe/Madrid']",
    )?;
    let (ip, port) = model_of(&rows(ok, &agent)?.0)?;
    let connects = format!(
        "import socket; s = socket.socket(); s.settimeout(5); s.connect_ex(('{ip}', {port})) == 0"
    );
    is(&mut talk, &connects, "False")?;
    let both = "n += 1; f\"{n},{open('/tmp/f').read()}\"";
    let draw = "import random, ssl, uuid; \
                f'{random.random()},{uuid.uuid4()},{ssl.RAND_bytes(8).hex()}'";
    let mut drawn = vec![py(&mut talk, draw)?];
    let forked = talk.send("/fork 1", "[rhizo] forked")?;
    let branch = between(&forked, "into [", "]")?;
    is(&mut talk, both, "41,one")?;
    is(&mut talk, "return open('/tmp/f', 'w').write('two')", "3")?;
    drawn.push(py(&mut talk, draw)?);
    talk.send(&format!("/switch {branch}"), "[rhizo] now talking")?;
    is(&mut talk, both, "41,one")?;
    drawn.push(py(&mut talk, draw)?);
    let parts: Vec<_> = drawn.iter().flat_map(|d| d.split(',')).collect();
    let unlike: std::collections::HashSet<_> = parts.iter().collect();
    if (parts.len(), unlike.len()) != (9, 9) {
        return Err(format!("copies draw the same: {drawn:?}"));
    }
    is(
        &mut talk,
        "while True: pass",
        "[stopped after 10 seconds; variables and files are kept]",
    )?;
    is(&mut talk, both, "42,one")?;
    // Suspended, and talked to again by another `rhizo`.
    talk.send("/suspend", "[rhizo] suspended cell")?;
    let mut talk = Chat::start(rhizo, state, &["chat", &branch], log)?;
    talk.until("[rhizo] talking to cell")?;
    is(&mut talk, both, "43,one")?;
    // One that its server cannot stop costs the cell.
    let gone = "earlier variables and files are gone";
    let lost = py(
        &mut talk,
        "import signal; signal.setitimer(signal.ITIMER_REAL, 0); exec('while True: pass')",
    )?;
    let next = py(&mut talk, "'n' in globals()")?;
    if !lost.contains("did not answer in 20 seconds") || !next.contains(gone) {
        return Err(format!(
            "a snippet without end gave `{lost}`, then `{next}`"
        ));
    }
    // Each language's cell is replaced by one of its own.
    let mut other = Chat::start(rhizo, state, &new("bun"), log)?;
    let bun = cell(&other.until("[rhizo] ready")?)?;
    gives(&mut other, "js", "typeof Bun", "object")?;
    for agent in [&branch, &bun] {
        ok(&["kill", &rows(ok, agent)?.1])?;
    }
    for (talk, language, code, expected) in [
        (&mut talk, "py", "import sys; sys.version_info.major", "3"),
        (&mut other, "js", "typeof Bun", "object"),
    ] {
        let lost = snippet(talk, language, code)?;
        let next = snippet(talk, language, code)?;
        if !lost.contains("no tools' cell") || !next.contains(gone) {
            return Err(format!("a lost cell gave `{lost}`, then `{next}`"));
        }
        gives(talk, language, code, expected)?;
    }
    drop((talk, other));
    for id in [&agent, &branch, &bun] {
        ok(&["kill", id])?;
    }
    Ok(())
}

/// Reads frames from `stream` until the reply to request `id`.
pub(super) fn read_reply(stream: &mut UnixStream, id: u32) -> Result<Message> {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(30)));
    let mut decoder = Decoder::any_version();
    let mut buf = [0u8; 4096];
    loop {
        let n = stream
            .read(&mut buf)
            .map_err(|e| format!("no reply to {id}: {e}"))?;
        if n == 0 {
            return Err(format!("no reply to {id}: the socket closed"));
        }
        for &byte in &buf[..n] {
            if let Some(Item::Frame(f)) = decoder.push(byte)
                && f.id == id
            {
                return Message::decode(&f).map_err(|e| e.as_str().to_string());
            }
        }
    }
}

/// A cell that printed `file` `times` times, unwatched, and ended.
pub(super) fn spilled(vm: &mut Vm, file: &[u8], times: usize) -> Result<u32> {
    let (body, _) = done(
        vm,
        &Request::Run(Run {
            image: b"spill".to_vec(),
            argv: vec![b"spill".to_vec(), times.to_string().into_bytes()],
            files: vec![(b"/spill".to_vec(), file.to_vec())],
            ..Run::default()
        }),
    )?;
    let Body::Cell(cell) = body else {
        return Err(format!("`run` returned {body:?}"));
    };
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        let (body, _) = done(vm, &Request::List)?;
        let Body::List(cells) = body else {
            return Err(format!("`list` returned {body:?}"));
        };
        if cells
            .iter()
            .any(|c| c.id == cell && c.state == State::Exited(0))
        {
            return Ok(cell);
        }
        if Instant::now() > deadline {
            return Err(format!("`spill` did not end: {cells:?}"));
        }
        thread::sleep(Duration::from_millis(20));
    }
}

/// What a cell printed before anyone watched it comes back whole and in
/// output frames only, as much as the kernel keeps (spec `control-plane`,
/// "Control channel on every VMM"): `spill` prints over 1 MiB of audit
/// records, and none of them reaches the host as one.
pub(super) fn output_stays_in_its_frames(
    vmm: Vmm,
    accel: Accel,
    kernel: &Path,
    reproduce: &str,
) -> Result {
    let opts = run_options(accel, 1, vmm::DEFAULT_MEMORY_MIB);
    let mut vm = Vm::start(vmm, kernel, opts, Stdio::null())?;
    let forged = Message::Audit(rhizo_control::audit::Record {
        seq: 1,
        ns: 0,
        kind: rhizo_control::audit::Kind::Attested,
        cell: 1,
        domain: 1,
        count: 1,
        dropped: 0,
        detail: b"forged by a cell".to_vec(),
    })
    .encode(0);
    let file = forged.repeat((64 << 10) / forged.len());
    let times = (1 << 20) / file.len() + 1;
    let cell = spilled(&mut vm, &file, times)?;
    let watch = vm.submit(&Request::Output(cell))?;
    let mut got = Vec::new();
    let why = loop {
        match vm.next(Duration::from_secs(60)) {
            Some(Event::Frame(f)) => match Message::decode(&f) {
                Ok(Message::Output { data, .. }) if f.id == watch => got.extend(data),
                Ok(Message::Ended { .. }) if f.id == watch => {
                    let mut all = file.repeat(times);
                    let lost = all.split_off(1 << 20).len();
                    all.extend(
                        format!(
                            "\n[rhizo: {lost} bytes of output lost, as the kernel had no room \
                             for them]\n"
                        )
                        .bytes(),
                    );
                    if got == all {
                        a_forgotten_cell_tells_its_end(&mut vm, &file, reproduce)?;
                        vm.shutdown();
                        return Ok(());
                    }
                    break format!("{} other bytes of output", got.len());
                }
                Ok(Message::Done { .. }) if f.id == watch => {}
                Ok(Message::Audit(r)) if r.detail != b"forged by a cell" => {}
                other => break format!("{other:?}"),
            },
            Some(Event::Text(t)) => vm.console.extend(t),
            other => break format!("{other:?}"),
        }
    };
    Err(Failure::new(
        "control",
        "over 1 MiB a cell printed reaches the host in output frames only",
    )
    .expected("the first MiB of what it printed, how many bytes were lost, then its end")
    .actual(why)
    .hint("`Server::flush` splits the output into frames of at most `MAX_OUTPUT` bytes")
    .reproduce(reproduce)
    .into_error())
}

/// A `kill` that forgets an ended cell in the same turn of the kernel as an
/// `output` on it: the watcher still gets the output and how the cell ended.
/// Both requests go in one write, several times, as only the kernel decides
/// what it reads in a turn.
pub(super) fn a_forgotten_cell_tells_its_end(vm: &mut Vm, file: &[u8], reproduce: &str) -> Result {
    for turn in 1..=10 {
        let cell = spilled(vm, file, 1)?;
        let watch = vm.next_id;
        vm.next_id += 2;
        let mut both = Request::Output(cell).encode(watch);
        both.extend(Request::Kill(cell).encode(watch + 1));
        vm.send(&both)?;
        let mut got = Vec::new();
        let why = loop {
            match vm.next(Duration::from_secs(20)) {
                Some(Event::Frame(f)) if f.id == watch => match Message::decode(&f) {
                    Ok(Message::Done { .. }) => {}
                    Ok(Message::Output { data, .. }) => got.extend(data),
                    Ok(Message::Ended { state, .. })
                        if state == State::Exited(0) && got == file =>
                    {
                        break None;
                    }
                    other => break Some(format!("{} bytes, then {other:?}", got.len())),
                },
                Some(Event::Text(t)) => vm.console.extend(t),
                Some(Event::Frame(_)) => {}
                other => break Some(format!("{} bytes, then {other:?}", got.len())),
            }
        };
        if let Some(why) = why {
            return Err(Failure::new(
                "control",
                "a cell killed after it ended still tells its watchers how it ended",
            )
            .expected("what it printed, then `Exited(0)`")
            .actual(format!("{why} (try {turn} of 10)"))
            .hint("`Request::Kill` of an ended cell flushes before it forgets the row")
            .reproduce(reproduce)
            .into_error());
        }
    }
    Ok(())
}

/// How the background server runs while cells print.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Serving {
    /// As ever.
    Freely,
    /// For 5 ms of every 25.
    Slowly,
    /// Not at all for 2 s.
    Stopped,
}

/// Spec `control-plane`, "Cells cannot fill the way to the host": `cells`
/// cells print without pause for a second, each watched by a client, while
/// the background server of the VM in `state` runs as `serving` says. Every
/// client gets its cell's end, another cell's output comes meanwhile, and
/// `list` is answered after. It bites on Firecracker: an emulated CPU prints
/// too slowly to fill the kernel's queue before the host has read it.
pub(super) fn answers_past_output(state: &Path, cells: usize, serving: Serving) -> Result<String> {
    let pid = server_pid(state)?;
    let signal = |signal| {
        // SAFETY: a signal to one process, the server this step started.
        unsafe { libc::kill(pid, signal) };
    };
    // Watches the cell it starts: its output, once it ended.
    let watch = |image: &str, args: &[&str]| {
        let run = Request::Run(Run {
            image: image.into(),
            argv: args.iter().map(|a| Vec::from(*a)).collect(),
            files: vec![(b"/spill".to_vec(), vec![b'x'; 64 << 10])],
            watch: true,
            ..Run::default()
        });
        let client = UnixStream::connect(socket_in(state));
        thread::spawn(move || -> Result<(usize, Duration)> {
            let t0 = Instant::now();
            let mut client = client.map_err(|e| e.to_string())?;
            client
                .write_all(&run.encode(1))
                .map_err(|e| e.to_string())?;
            let _ = client.set_read_timeout(Some(Duration::from_secs(30)));
            let mut client = stdio::BufReader::new(client);
            let (mut decoder, mut byte, mut got) = (Decoder::any_version(), [0], 0);
            loop {
                let read = client.read_exact(&mut byte);
                read.map_err(|e| format!("{got} bytes, then {e}"))?;
                if let Some(Item::Frame(f)) = decoder.push(byte[0]) {
                    match Message::decode(&f) {
                        Ok(Message::Done { .. }) => {}
                        Ok(Message::Output { data, .. }) => got += data.len(),
                        Ok(Message::Ended { .. }) => return Ok((got, t0.elapsed())),
                        other => return Err(format!("{got} bytes, then {other:?}")),
                    }
                }
            }
        })
    };
    let loud: Vec<_> = (0..cells)
        .map(|_| watch("spill", &["spill", "1", "second"]))
        .collect();
    thread::sleep(Duration::from_millis(100));
    let quiet = watch("hello", &["hello"]);
    match serving {
        Serving::Freely => {}
        Serving::Slowly => {
            for _ in 0..80 {
                signal(libc::SIGSTOP);
                thread::sleep(Duration::from_millis(20));
                signal(libc::SIGCONT);
                thread::sleep(Duration::from_millis(5));
            }
        }
        Serving::Stopped => {
            signal(libc::SIGSTOP);
            thread::sleep(Duration::from_secs(2));
            signal(libc::SIGCONT);
        }
    }
    let end = |client: thread::JoinHandle<Result<(usize, Duration)>>| {
        client.join().map_err(|_| "a client panicked")?
    };
    let quiet = end(quiet);
    let loud: Vec<_> = loud.into_iter().map(end).collect();
    let t0 = Instant::now();
    let mut client = UnixStream::connect(socket_in(state)).map_err(|e| e.to_string())?;
    client
        .write_all(&Request::List.encode(1))
        .map_err(|e| e.to_string())?;
    let list = read_reply(&mut client, 1).map(|_| t0.elapsed());
    let said = format!(
        "{cells} cells print, server {serving:?}: (bytes, end) of each {loud:?}, of a quiet cell \
         {quiet:?}; `list` answered in {list:?}"
    );
    let heard = quiet.as_ref().is_ok_and(|&(bytes, _)| bytes > 0);
    match heard && list.is_ok() && loud.iter().all(|l| l.is_ok()) {
        true => Ok(said),
        false => Err(said),
    }
}

/// The frames a client of `rhizo up`'s socket reads.
pub(super) struct Frames(pub(super) stdio::BufReader<UnixStream>, pub(super) Decoder);

impl Frames {
    /// The next one within `wait`, and the request it answers.
    pub(super) fn within(&mut self, wait: Duration) -> Result<Option<(u32, Message)>> {
        let mut byte = [0];
        let _ = self.0.get_ref().set_read_timeout(Some(wait));
        loop {
            match self.0.read_exact(&mut byte) {
                Err(e) if e.kind() == stdio::ErrorKind::WouldBlock => return Ok(None),
                read => read.map_err(|e| format!("no more from the server: {e}"))?,
            }
            if let Some(Item::Frame(f)) = self.1.push(byte[0]) {
                let message = Message::decode(&f).map_err(|e| e.as_str().to_string())?;
                return Ok(Some((f.id, message)));
            }
        }
    }

    /// The next one within a minute.
    pub(super) fn next(&mut self) -> Result<(u32, Message)> {
        let next = self.within(Duration::from_secs(60))?;
        next.ok_or_else(|| "nothing from the server for a minute".into())
    }
}

/// Spec `control-plane`, "The server connects again": the audit log of the VM
/// in `state` cannot be written (its lock is taken), so the server reads no
/// more from the kernel. With `ends`, a client then asks for lists until one
/// is refused for want of a connection: their replies filled the kernel's
/// queue and all there is before it, and the kernel ended the connection.
/// Without (a serial line, which only waits), it asks for 512 KiB of them.
/// Once the log can be written each request gets one answer, and so does one
/// made after. Returns how many got an error, and what happened in figures.
pub(super) fn answers_past_a_stuck_log(state: &Path, ends: bool) -> Result<(usize, String)> {
    let server = server_pid(state)?.to_string();
    let stream = client(&socket_in(state), Duration::from_secs(60))?;
    let mut to = stream.try_clone().map_err(|e| e.to_string())?;
    let mut frames = Frames(stdio::BufReader::new(stream), Decoder::any_version());
    let mut ask = |request: &Request, ids: std::ops::Range<u32>| {
        let all: Vec<u8> = ids.flat_map(|id| request.encode(id)).collect();
        to.write_all(&all)
            .map_err(|e| format!("the server takes no more requests: {e}"))
    };
    let run = Request::Run(Run {
        image: b"idle".to_vec(),
        argv: vec![b"idle".to_vec()],
        ..Run::default()
    });
    for id in 1..17 {
        ask(&run, id..id + 1)?;
        match frames.next()? {
            (_, Message::Done { .. }) => {}
            other => return Err(format!("`run idle`: {other:?}")),
        }
    }
    ask(&Request::List, 17..18)?;
    let list = frames.next()?.1.encode(17).len();

    let log = std::fs::File::open(state.join("audit/lock")).map_err(|e| e.to_string())?;
    log.lock().map_err(|e| e.to_string())?;
    // The record of this start is what the server waits to write. Only then
    // does it surely read no more: the kernel sends the replies to all it was
    // asked at once before their records.
    ask(&run, 18..19)?;
    let waits = |line: &str| line.contains("-> FLOCK") && line.split(' ').any(|w| w == server);
    let deadline = Instant::now() + Duration::from_secs(60);
    while !std::fs::read_to_string("/proc/locks")
        .map_err(|e| e.to_string())?
        .lines()
        .any(waits)
    {
        if Instant::now() > deadline {
            return Err("the server does not wait for the audit log's lock".into());
        }
        thread::sleep(Duration::from_millis(5));
    }
    let mut left = std::collections::HashSet::from([18]);
    let (mut next, mut failed) = (19, 0);
    let mut answer = |left: &mut std::collections::HashSet<u32>, id, message: Message| {
        failed += usize::from(matches!(message, Message::Failed { .. }));
        match left.remove(&id) {
            true => Ok(failed),
            false => Err(format!("request {id} answered twice: {message:?}")),
        }
    };
    let mut refused = 0;
    while refused == 0 && (ends || (next as usize - 19) * list < 512 << 10) {
        if Instant::now() > deadline + Duration::from_secs(60) {
            let asked = left.len() * list;
            return Err(format!("{asked} bytes of replies did not end it"));
        }
        ask(&Request::List, next..next + 100)?;
        left.extend(next..next + 100);
        next += 100;
        while let Some((id, message)) = frames.within(Duration::from_millis(20))? {
            refused = answer(&mut left, id, message)?;
        }
    }
    drop(log);
    let t0 = Instant::now();
    while !left.is_empty() {
        let (id, message) = frames
            .next()
            .map_err(|e| format!("{} of {next} not answered: {e}", left.len()))?;
        refused = answer(&mut left, id, message)?;
    }
    let said = format!(
        "{} requests, {} KiB of replies asked for, {refused} errors, the last answer {:?} after \
         the log could be written",
        next - 18,
        ((next as usize - 19) * list) >> 10,
        t0.elapsed()
    );
    loop {
        ask(&Request::List, next..next + 1)?;
        match frames.next()? {
            (of, Message::Done { .. }) if of == next => return Ok((refused, said)),
            // Not connected again yet.
            (of, Message::Failed { .. })
                if of == next && ends && t0.elapsed() < Duration::from_secs(60) =>
            {
                thread::sleep(Duration::from_millis(20));
            }
            other => return Err(format!("`list` {next} once connected again: {other:?}")),
        }
        next += 1;
    }
}
