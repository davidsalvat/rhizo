use super::book::{Book, MAX_OPEN, MAX_PATHS, Model};
use super::child::{MAX_ASKING, MAX_BODY, MAX_WAITING};
use super::model::{Failure, Server, request};
use super::pieces::{Chunks, Pieces};
use super::*;
use proptest::prelude::*;
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Shutdown, SocketAddr, TcpStream};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixStream;
use std::sync::mpsc::{Receiver, channel};

const LONG: Duration = Duration::from_secs(60);

/// A state directory of its own, removed at the end.
struct Temp(Dir);

impl Temp {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("rhizo-gate-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let dir = Dir(dir);
        dir.create().unwrap();
        Temp(dir)
    }

    fn gate(&self) -> Gate {
        Gate::at(&self.0, Ipv4Addr::LOCALHOST).unwrap()
    }

    /// A new path to `model` of the server at `url`, and the gate's address.
    fn open(&self, url: &str, model: &str) -> (SocketAddr, String) {
        let ask = json!({ "do": "open", "server": url, "model": model });
        let got = self.command(&ask.to_string());
        let port = got["port"].as_u64().unwrap() as u16;
        let path = got["path"].as_str().unwrap().to_string();
        (([127, 0, 0, 1], port).into(), path)
    }

    fn command(&self, line: &str) -> Value {
        let mut to = UnixStream::connect(self.0.gate_socket()).unwrap();
        to.set_read_timeout(Some(LONG)).unwrap();
        writeln!(to, "{line}").unwrap();
        let mut said = String::new();
        BufReader::new(to).read_line(&mut said).unwrap();
        serde_json::from_str(&said).unwrap()
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0.0);
    }
}

/// A model server that says what it got, head and body, and does `f` with
/// each connection then.
fn server(f: impl Fn(TcpStream) + Send + Sync + 'static) -> (String, Receiver<(String, Value)>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let (say, got) = channel();
    let f = Arc::new(f);
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let (say, f) = (say.clone(), Arc::clone(&f));
            std::thread::spawn(move || {
                let (head, body) = read(&mut BufReader::new(&stream));
                let _ = say.send((head, serde_json::from_slice(&body).unwrap()));
                f(stream);
            });
        }
    });
    (url, got)
}

/// Reads a head and its body.
fn read(from: &mut impl BufRead) -> (String, Vec<u8>) {
    let mut head = String::new();
    while !head.ends_with("\r\n\r\n") {
        assert!(from.read_line(&mut head).unwrap() > 0, "cut: {head}");
    }
    let length = head
        .lines()
        .find_map(|l| l.strip_prefix("Content-Length: "));
    let mut body = vec![0; length.map_or(0, |l| l.parse().unwrap())];
    from.read_exact(&mut body).unwrap();
    (head, body)
}

fn says(body: &str) -> impl Fn(TcpStream) + use<> {
    let reply = format!(
        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    );
    move |mut s| s.write_all(reply.as_bytes()).unwrap()
}

fn hello() -> impl Fn(TcpStream) {
    says(r#"{"choices":[{"message":{"role":"assistant","content":"hello"}}]}"#)
}

const ASKS: &str = r#"{"messages":[{"role":"user","content":"hi"}]}"#;

fn post(path: &str, body: &str) -> String {
    format!(
        "POST /{path}/v1/chat/completions HTTP/1.1\r\nHost: gate\r\n\
         Content-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    )
}

fn connect(at: SocketAddr) -> TcpStream {
    let s = TcpStream::connect(at).unwrap();
    s.set_read_timeout(Some(LONG)).unwrap();
    s
}

/// The reply to `request` on a connection of its own.
fn ask(at: SocketAddr, request: &str) -> (String, Value) {
    let mut s = connect(at);
    s.write_all(request.as_bytes()).unwrap();
    let (head, body) = read(&mut BufReader::new(s));
    let status = head.split(' ').nth(1).unwrap().to_string();
    (status, serde_json::from_slice(&body).unwrap())
}

fn within(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + LONG;
    while !done() {
        assert!(Instant::now() < deadline, "{what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Spec `web-models`, "Another model asked for": the host decides the model,
/// and nothing goes through that the agents do not use, either way.
#[test]
fn a_model_gets_only_the_conversation() {
    let dir = Temp::new("only");
    let _gate = dir.gate();
    let (url, got) = server(says(
        r#"{"id":"x","usage":{"total_tokens":9},"choices":[{"index":0,"logprobs":1,
            "finish_reason":"tool_calls","message":{"role":"assistant","content":null,
            "reasoning":"secret","tool_calls":[{"id":"c1","index":0,"type":"function",
            "function":{"name":"f","arguments":"{\"a\":\"\\ud800\"}"}}]}}]}"#,
    ));
    let (at, path) = dir.open(&format!("{url}/some/v1/"), "mine");
    // Half a surrogate pair, as a tool can print one.
    let body = r#"{"model":"dear","stream":false,"n":9,"user":"u","service_tier":"priority",
        "tools":[{"type":"function","function":{"name":"f","description":"d","strict":true,
            "parameters":{"type":"object"}}}],
        "messages":[{"role":"system","content":"s","name":"n"},
            {"role":"assistant","content":null,"reasoning":"r","tool_calls":[{"id":"c0","type":"function",
                "function":{"name":"f","arguments":"{}"}}]},
            {"role":"tool","tool_call_id":"c0","content":"x \udc80"}]}"#;
    // `serde_json` reads no such half: another text stands for it here.
    let whole =
        |text: &str| -> Value { serde_json::from_str(&text.replace("\\udc80", "U")).unwrap() };
    let (sent, _) = request("mine", None, body.as_bytes()).unwrap();
    assert_eq!(
        whole(std::str::from_utf8(&sent).unwrap()),
        json!({ "model": "mine", "stream": false,
            "tools": [{ "type": "function", "function": { "name": "f", "description": "d",
                "parameters": { "type": "object" } } }],
            "messages": [{ "role": "system", "content": "s" },
                { "role": "assistant", "content": null, "tool_calls": [{ "id": "c0",
                    "type": "function", "function": { "name": "f", "arguments": "{}" } }] },
                { "role": "tool", "tool_call_id": "c0", "content": "x U" }] })
    );
    let (status, answer) = ask(at, &post(&path, &body.replace("\\udc80", "U")));
    assert_eq!(status, "200", "{answer}");
    assert_eq!(
        answer,
        json!({ "choices": [{ "message": { "role": "assistant", "content": null,
            "tool_calls": [{ "id": "c1", "type": "function",
                "function": { "name": "f", "arguments": "{\"a\":\"\\ud800\"}" } }] } }] })
    );
    let (head, asked) = got.recv_timeout(LONG).unwrap();
    assert!(
        head.starts_with("POST /some/v1/chat/completions HTTP/1.0\r\n"),
        "{head}"
    );
    assert_eq!(asked["model"], "mine");
    // What is not text and functions is refused: an address to fetch, too.
    for bad in [
        r#"{"messages":[{"role":"user","content":[{"type":"image_url"}]}]}"#,
        r#"{"messages":[{"role":"developer","content":"x"}]}"#,
        r#"{"messages":[],"tools":[{"type":"web_search"}]}"#,
        r#"{"messages":[],"messages":[]}"#,
        "[]",
        "{",
    ] {
        assert_eq!(ask(at, &post(&path, bad)).0, "400", "{bad}");
    }
    assert!(got.try_recv().is_err());
}

/// Spec `web-models`, "Another path", "Another task's path" and "A page in
/// the browser".
#[test]
fn nothing_else_is_there_and_nothing_tells() {
    let dir = Temp::new("paths");
    let _gate = dir.gate();
    let (url, got) = server(hello());
    let (at, path) = dir.open(&url, "m");
    let raw = |request: &str| {
        let mut s = connect(at);
        s.write_all(request.as_bytes()).unwrap();
        let mut all = Vec::new();
        s.read_to_end(&mut all).unwrap();
        String::from_utf8(all).unwrap()
    };
    let nobody = raw(&post(&"0".repeat(32), ASKS));
    assert!(nobody.starts_with("HTTP/1.1 404 "), "{nobody}");
    let own = post(&path, ASKS);
    for (what, request) in [
        ("a part", post(&path[..31], ASKS)),
        ("a beginning", post(&path[..1], ASKS)),
        ("more", post(&format!("{path}0"), ASKS)),
        ("none", post("", ASKS)),
        ("its digest", post(&dir.first_kept(), ASKS)),
        ("GET", own.replace("POST", "GET")),
        (
            "another function",
            own.replace("chat/completions", "models"),
        ),
        ("a query", own.replace("completions ", "completions?a ")),
        (
            "the server's own",
            own.replace("/v1/chat/completions", "/api/generate"),
        ),
    ] {
        assert_eq!(raw(&request), nobody, "{what}");
    }
    let origin = "Origin: http://127.0.0.1\r\nContent-Length";
    for (request, status) in [
        (own.replace("Content-Length", origin), "403"),
        (own.replace("application/json", "text/plain"), "403"),
        (own.replace("Content-Type: application/json\r\n", ""), "403"),
        (own.replace("Content-Length: 45\r\n", ""), "400"),
        (
            own.replace("Content-Length: 45", "Content-Length: -1"),
            "400",
        ),
        (
            own.replace("Content-Length: 45", "Transfer-Encoding: chunked"),
            "400",
        ),
        (
            own.replace(
                "Content-Length: 45",
                &format!("Content-Length: {}", MAX_BODY + 1),
            ),
            "413",
        ),
        (
            own.replace("Host: gate", &format!("Host: {}", "x".repeat(20 << 10))),
            "431",
        ),
        ("nothing\r\n\r\n".into(), "400"),
    ] {
        assert_ne!(request, own);
        assert_eq!(
            ask(at, &request).0,
            status,
            "{}",
            &request[..100.min(request.len())]
        );
    }
    assert!(got.try_recv().is_err(), "the server got something");
    assert_eq!(ask(at, &own).0, "200");
}

/// An agent keeps its connection from one question to the next.
#[test]
fn a_connection_serves_one_request_after_another() {
    let dir = Temp::new("kept");
    let _gate = dir.gate();
    let (url, got) = server(hello());
    let (at, path) = dir.open(&url, "m");
    let mut s = BufReader::new(connect(at));
    for _ in 0..3 {
        let request = post(&path, ASKS);
        s.get_mut().write_all(request.as_bytes()).unwrap();
        assert!(read(&mut s).0.starts_with("HTTP/1.1 200 "));
    }
    assert_eq!(got.try_iter().count(), 3);
}

/// Each way a server can fail is an answer the agent can show.
#[test]
fn what_a_server_does_wrong_is_said() {
    let dir = Temp::new("wrong");
    let _gate = dir.gate();
    let raw = |text: String| move |mut s: TcpStream| _ = s.write_all(text.as_bytes());
    let long = "x".repeat(2 << 20);
    for (does, why) in [
        (
            "HTTP/1.1 404 Not Found\r\n\r\n{\"error\":{\"message\":\"no model m\"}}".into(),
            "the model server answered 404: no model m",
        ),
        (
            "HTTP/1.1 500 No\r\n\r\n{\"error\":\"out of memory\"}".into(),
            "the model server answered 500: out of memory",
        ),
        (
            "HTTP/1.1 500 No\r\n\r\noh".into(),
            "the model server answered 500",
        ),
        (
            "HTTP/1.1 200 OK\r\n\r\n{\"choices\":[]}".into(),
            "the model server's answer is empty",
        ),
        (
            "HTTP/1.1 200 OK\r\n\r\n{\"choi".into(),
            "the model server's answer is not one",
        ),
        (
            format!("HTTP/1.1 200 OK\r\n\r\n{long}"),
            "the answer is longer than 1 MiB",
        ),
        (
            format!("HTTP/1.1 200 OK\r\nA: {long}"),
            "the model server's answer has too long a head",
        ),
        ("SSH-2.0\r\n\r\n".into(), "it is no model server"),
        (
            String::new(),
            "the model server does not answer: unexpected end of file",
        ),
    ] {
        let (url, _got) = server(raw(does));
        let (at, path) = dir.open(&url, "m");
        let (status, answer) = ask(at, &post(&path, ASKS));
        assert_eq!(
            (&status[..], &answer["error"]["message"]),
            ("502", &json!(why))
        );
    }
    let (at, path) = dir.open("http://127.0.0.1:1/", "m");
    let (status, answer) = ask(at, &post(&path, ASKS));
    assert_eq!(status, "502");
    assert!(
        answer
            .to_string()
            .contains("does not answer: Connection refused"),
        "{answer}"
    );
    let refused = |line: &str| dir.command(line)["why"].as_str().unwrap().to_string();
    for server in [
        "https://127.0.0.1:1",
        "http://example.com:1",
        "http://127.0.0.1",
        "ftp://1",
    ] {
        let line = json!({ "do": "open", "server": server, "model": "m" }).to_string();
        assert!(refused(&line).contains("is no http://IP:PORT"), "{server}");
    }
    refused("{}");
    refused("{\"do\":\"list\"}");
}

/// Spec `web-models`, "Stop": a server learns that the agent is gone.
#[test]
fn a_server_is_left_when_the_agent_goes() {
    let dir = Temp::new("gone");
    let _gate = dir.gate();
    let (left, seen) = channel();
    let (url, got) = server(move |mut s| {
        // Until the gate closes it.
        let _ = left.send(s.read(&mut [0]).unwrap_or(0));
    });
    let (at, path) = dir.open(&url, "m");
    let mut s = connect(at);
    s.write_all(post(&path, ASKS).as_bytes()).unwrap();
    got.recv_timeout(LONG).unwrap();
    assert!(seen.try_recv().is_err(), "left at once");
    drop(s);
    assert_eq!(seen.recv_timeout(LONG), Ok(0));
}

/// Requests of one path and in all, and connections that ask nothing.
#[test]
fn there_are_so_many_places() {
    let dir = Temp::new("places");
    let _gate = dir.gate();
    let (url, got) = server(|s| {
        // Never answers.
        let _ = (&s).read(&mut [0]);
    });
    let mut open = Vec::new();
    for _ in 0..MAX_ASKING / MAX_OPEN {
        let (at, path) = dir.open(&url, "m");
        for _ in 0..MAX_OPEN {
            let mut s = connect(at);
            s.write_all(post(&path, ASKS).as_bytes()).unwrap();
            got.recv_timeout(LONG).unwrap();
            open.push(s);
        }
        assert_eq!(ask(at, &post(&path, ASKS)).0, "503", "one more of a path");
    }
    let (at, path) = dir.open(&url, "m");
    assert_eq!(ask(at, &post(&path, ASKS)).0, "503", "one more in all");
    // Those that say nothing keep nobody out, nor end a request.
    let mut silent = connect(at);
    let others: Vec<_> = (0..MAX_WAITING).map(|_| connect(at)).collect();
    assert_eq!(
        silent.read(&mut [0]).unwrap_or(0),
        0,
        "the oldest is closed"
    );
    drop(open.pop());
    within("its place is not free", || {
        let mut s = connect(at);
        s.write_all(post(&path, ASKS).as_bytes()).unwrap();
        // It is with the server now, or refused.
        match got.recv_timeout(Duration::from_millis(200)) {
            Ok(_) => {
                open.push(s);
                true
            }
            Err(_) => false,
        }
    });
    drop(others);
    for s in &open[..open.len() - 1] {
        s.set_nonblocking(true).unwrap();
        let kind = (&*s).read(&mut [0]).map_err(|e| e.kind());
        assert_eq!(kind, Err(io::ErrorKind::WouldBlock), "a request was ended");
    }
}

/// The digest of a path the gate keeps.
impl Temp {
    fn first_kept(&self) -> String {
        let text = std::fs::read(self.0.gate().join("gate.json")).unwrap();
        let kept: Value = serde_json::from_slice(&text).unwrap();
        kept[0]["path"].as_str().unwrap().to_string()
    }

    fn process(&self) -> Option<u32> {
        let own = self.0.gate();
        let ours = |pid: &u32| {
            let line = std::fs::read(format!("/proc/{pid}/cmdline")).unwrap_or_default();
            let line = String::from_utf8_lossy(&line).into_owned();
            line.contains(COMMAND) && line.contains(own.to_str().unwrap())
        };
        let pids = std::fs::read_dir("/proc").unwrap().filter_map(|e| {
            let name = e.ok()?.file_name();
            name.to_str()?.parse().ok()
        });
        pids.filter(|pid| crate::state::alive(*pid)).find(ours)
    }
}

/// Without a conversation there is no process and no port, and the gate still
/// ends at once.
#[test]
fn a_gate_nobody_asks_starts_nothing() {
    let dir = Temp::new("unasked");
    let gate = dir.gate();
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(dir.process(), None);
    assert!(!dir.0.gate_port().exists() && !dir.0.gate().exists());
    drop(gate);
    let _gate = dir.gate();
    let (url, _got) = server(hello());
    let (at, path) = dir.open(&url, "m");
    assert_eq!(ask(at, &post(&path, ASKS)).0, "200");
    assert!(dir.process().is_some());
}

/// An agent finds its model after the gate ended, by itself or with the VM;
/// who asks meanwhile waits. The process is confined, and its files are the
/// user's alone and open no model.
#[test]
fn a_gate_that_ended_goes_on() {
    let dir = Temp::new("again");
    let gate = dir.gate();
    let (url, _got) = server(hello());
    let (at, path) = dir.open(&url, "m");
    let own = post(&path, ASKS);
    assert_eq!(ask(at, &own).0, "200");
    let first = dir.process().expect("it runs");
    let status = std::fs::read_to_string(format!("/proc/{first}/status")).unwrap();
    for says in ["Seccomp:\t2", "CapEff:\t0000000000000000", "NoNewPrivs:\t1"] {
        assert!(status.contains(says), "{status}");
    }
    let file = dir.0.gate().join("gate.json");
    assert_eq!(
        std::fs::metadata(&file).unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert!(!std::fs::read_to_string(&file).unwrap().contains(&path));
    // SAFETY: it only sends a signal, to a process this test started.
    unsafe { libc::kill(first as i32, libc::SIGKILL) };
    // Until the last of its threads ended it may still take a connection, which
    // ends with it. Then it is waited for, and its number is gone.
    let first_is = format!("/proc/{first}");
    within("it does not die", || !Path::new(&first_is).exists());
    assert_eq!(ask(at, &own).0, "200", "after it was killed");
    assert_ne!(dir.process(), Some(first));
    drop(gate);
    assert_eq!(dir.process(), None, "it outlives its gate");
    // A process that another test starts meanwhile has this one's sockets until
    // it runs its program.
    within("its port is not free", || TcpStream::connect(at).is_err());
    let gate = dir.gate();
    assert_eq!(ask(at, &own).0, "200", "in the next VM");
    drop(gate);
    // Another program has the port: agents from before have none.
    let mut other = None;
    within("its port is not free", || {
        other = TcpListener::bind(at).ok();
        other.is_some()
    });
    let _gate = dir.gate();
    let (now, path) = dir.open(&url, "m");
    assert_ne!(now, at);
    assert_eq!(ask(now, &post(&path, ASKS)).0, "200");
}

/// Spec `web-models`, "Changed within a conversation" and "While it answers":
/// the path stays, and its next request goes to the other model, with the
/// whole conversation.
#[test]
fn a_path_gets_another_model() {
    let temp = Temp::new("change");
    let _gate = temp.gate();
    let (hold, held) = std::sync::mpsc::channel::<()>();
    let held = Mutex::new(held);
    let (one, asked) = server(move |stream| {
        let _ = held.lock().unwrap().recv();
        hello()(stream);
    });
    let (two, other) = server(hello());
    let (at, path) = temp.open(&one, "one");
    let change = |path: &str| {
        let ask = json!({ "do": "model", "path": path, "server": two, "model": "two" });
        temp.command(&ask.to_string())
    };
    let body = r#"{"messages":[{"role":"user","content":"a"}]}"#;
    let request = post(&path, body);
    let first = std::thread::spawn(move || ask(at, &request));
    assert_eq!(asked.recv_timeout(LONG).unwrap().1["model"], "one");
    assert!(change(&path)["why"].as_str().unwrap().contains("answering"));
    hold.send(()).unwrap();
    assert_eq!(first.join().unwrap().0, "200");
    // The request may end a moment after its reply.
    within("the change", || change(&path)["path"] == *path);
    let body = r#"{"messages":[{"role":"user","content":"a"},{"role":"user","content":"b"}]}"#;
    assert_eq!(ask(at, &post(&path, body)).0, "200");
    let got = other.recv_timeout(LONG).unwrap().1;
    assert_eq!(
        (&got["model"], got["messages"].as_array().unwrap().len()),
        (&json!("two"), 2)
    );
    assert!(
        change("nobody's")["why"]
            .as_str()
            .unwrap()
            .contains("does not know")
    );
    // It is kept.
    let (mut book, _) = Book::read(&temp.0.gate());
    let found = book.find(&path).unwrap();
    assert_eq!(book.begin(&found).unwrap().0.model, "two");
}

/// The path unused for longest makes room, never one in use; the file is
/// replaced whole, and one that cannot be read gives no path.
#[test]
fn a_book_keeps_so_many_paths() {
    let temp = Temp::new("book");
    let dir = &temp.0.0;
    let model = || Model {
        server: Server::new("http://127.0.0.1:1".into()).unwrap(),
        model: "m".into(),
    };
    let (mut book, why) = Book::read(dir);
    assert_eq!(why, None);
    let paths: Vec<String> = (0..MAX_PATHS)
        .map(|_| book.open(model()).unwrap())
        .collect();
    let first = book.find(&paths[0]).unwrap();
    let second = book.find(&paths[1]).unwrap();
    assert_eq!(book.begin(&second), Some((model(), None)));
    // Used in this order now: 2, 3 ... 0, 1.
    let new = book.open(model()).unwrap();
    assert!(book.find(&paths[2]).is_none(), "the one unused for longest");
    let (mut again, _) = Book::read(dir);
    for path in [&new, &paths[0], &paths[1], &paths[3]] {
        assert!(again.find(path).is_some());
    }
    assert!(again.find(&paths[2]).is_none());
    for path in &paths[3..] {
        book.find(path).unwrap();
    }
    book.find(&new).unwrap();
    // 0 and 1 are the oldest, and 1 has a request.
    book.open(model()).unwrap();
    book.open(model()).unwrap();
    assert_eq!(book.begin(&first), None);
    assert!(book.find(&paths[1]).is_some(), "it is in use");
    // A file that cannot be written opens nothing, and takes nothing.
    std::fs::create_dir(dir.join("gate.json.new")).unwrap();
    assert!(book.open(model()).is_err());
    assert!(book.find(&paths[5]).is_some());
    std::fs::write(dir.join("gate.json"), "[{").unwrap();
    let (mut none, why) = Book::read(dir);
    assert!(why.unwrap().contains("agents from before have no model"));
    assert!(none.find(&new).is_none());
}

/// Answers with `lines` of a stream, as `head` says they come.
fn streams(head: &str, lines: &[&str]) -> impl Fn(TcpStream) + use<> {
    let kind = "Content-Type: text/event-stream; charset=utf-8";
    let lines: String = lines.iter().map(|l| format!("data: {l}\n\n")).collect();
    let lines = match head {
        "" => lines,
        // Chunks that end within a line.
        _ => {
            let chunks = lines.as_bytes().chunks(50).map(String::from_utf8_lossy);
            let chunks = chunks.map(|c| format!("{:X}\r\n{c}\r\n", c.len()));
            chunks.collect::<String>() + "0\r\n\r\n"
        }
    };
    let reply = format!("HTTP/1.1 200 OK\r\n{kind}\r\n{head}\r\n{lines}");
    move |mut s| s.write_all(reply.as_bytes()).unwrap()
}

/// What an agent gets for `body`, which asks for pieces: the whole reply.
fn pieces(at: SocketAddr, path: &str, body: &str) -> String {
    let mut s = BufReader::new(connect(at));
    s.get_mut().write_all(post(path, body).as_bytes()).unwrap();
    let mut all = String::new();
    while !all.ends_with("\r\n0\r\n\r\n") {
        assert!(s.read_line(&mut all).unwrap() > 0, "cut: {all}");
    }
    all
}

const ASKS_PIECES: &str = r#"{"stream":true,"messages":[{"role":"user","content":"hi"}]}"#;

/// Spec `streamed-answers`, "Two servers" and "A server that answers whole":
/// each has its own shape, the agent gets one, and each gets its thinking back
/// with its own name.
#[test]
fn every_server_has_one_shape() {
    let dir = Temp::new("shape");
    let _gate = dir.gate();
    let ollama = [
        r#"{"id":"1","choices":[{"index":0,"delta":{"role":"assistant","content":"","reasoning":"I "},"finish_reason":null}]}"#,
        r#"{"choices":[{"delta":{"content":"","reasoning":"look"}}]}"#,
        r#"{"choices":[{"delta":{"content":"So"}}]}"#,
        // Whole, and all with one number.
        r#"{"choices":[{"delta":{"tool_calls":[{"id":"a","index":0,"type":"function","function":{"name":"f","arguments":"{\"x\":\"\ud83c\udf31\"}"}},{"id":"b","index":0,"type":"function","function":{"name":"g","arguments":"{}"}}]},"finish_reason":"tool_calls"}]}"#,
        r#"{"choices":[],"usage":{"total_tokens":3}}"#,
        "[DONE]",
    ];
    let llama = [
        r#"{"choices":[{"finish_reason":null,"index":0,"delta":{"role":"assistant","content":null}}],"timings":{}}"#,
        r#"{"choices":[{"delta":{"reasoning_content":"I "}}]}"#,
        r#"{"choices":[{"delta":{"reasoning_content":"look"}}]}"#,
        r#"{"choices":[{"delta":{"content":"So"}}]}"#,
        r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"id":"a","type":"function","function":{"name":"f","arguments":""}}]}}]}"#,
        // Cut within a character of two halves.
        r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":"{\"x\":\"\ud83c"}}]}}]}"#,
        r#"{"choices":[{"delta":{"tool_calls":[{"index":1,"id":"b","type":"function","function":{"name":"g","arguments":"{"}}]}}]}"#,
        r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":"\udf31\"}"}},{"index":1,"function":{"arguments":"}"}}]}}]}"#,
        r#"{"choices":[{"finish_reason":"tool_calls","index":0,"delta":{}}]}"#,
        "[DONE]",
    ];
    let again = |body: &str| {
        let mut body: Value = serde_json::from_str(body).unwrap();
        let call = json!({"id": "a", "type": "function", "function": {"name": "f"}});
        let said = json!({"role": "assistant", "content": "So", "reasoning": "I look",
            "tool_calls": [call]});
        body["messages"].as_array_mut().unwrap().push(said);
        body.to_string()
    };
    let mut got_by_agents = Vec::new();
    for (name, server) in [
        ("reasoning", server(streams("", &ollama))),
        (
            "reasoning_content",
            server(streams("Transfer-Encoding: chunked\r\n", &llama)),
        ),
    ] {
        let (url, got) = server;
        let (at, path) = dir.open(&url, "m");
        // Before its server had a name for it, it goes to none.
        got_by_agents.push(pieces(at, &path, &again(ASKS_PIECES)));
        let first = got.recv_timeout(LONG).unwrap().1;
        assert_eq!(first["stream"], true);
        assert_eq!(first["messages"][1]["tool_calls"][0]["id"], "a");
        pieces(at, &path, &again(ASKS_PIECES));
        let second = got.recv_timeout(LONG).unwrap().1;
        for (body, has) in [(first, false), (second, true)] {
            let message = body["messages"][1].as_object().unwrap();
            for key in ["reasoning", "reasoning_content"] {
                let want = (has && key == name).then(|| json!("I look"));
                assert_eq!(message.get(key), want.as_ref(), "{name}: {key}");
            }
        }
    }
    assert_eq!(got_by_agents[0], got_by_agents[1]);
    let all = &got_by_agents[0];
    let head =
        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\n\r\n";
    assert!(all.starts_with(head), "{all}");
    assert!(all.ends_with("data: [DONE]\n\n\r\n0\r\n\r\n"), "{all}");
    let piece = |delta: &str, end: &str| {
        format!(
            r#"data: {{"object":"chat.completion.chunk","choices":[{{"index":0,"delta":{{{delta}}},"finish_reason":{end}}}]}}"#
        )
    };
    let events: Vec<&str> = all.lines().filter(|l| l.starts_with("data: {")).collect();
    assert_eq!(
        events,
        [
            piece(r#""reasoning":"I ""#, "null"),
            piece(r#""reasoning":"look""#, "null"),
            piece(r#""content":"So""#, "null"),
            piece(
                r#""tool_calls":[{"id":"a","type":"function","function":{"name":"f","arguments":"{\"x\":\"\ud83c\udf31\"}"}},{"id":"b","type":"function","function":{"name":"g","arguments":"{}"}}]"#,
                r#""tool_calls""#
            ),
        ]
    );
    // One that does not send pieces: one of each.
    let (url, _got) = server(says(
        r#"{"choices":[{"finish_reason":"length","message":{"role":"assistant",
            "reasoning":"I look","content":"So","tool_calls":[{"id":"a","type":"function",
            "function":{"name":"f","arguments":{"x":
            1}}}]}}]}"#,
    ));
    let (at, path) = dir.open(&url, "m");
    let all = pieces(at, &path, ASKS_PIECES);
    let events: Vec<&str> = all.lines().filter(|l| l.starts_with("data: {")).collect();
    assert_eq!(
        events[0],
        piece(r#""reasoning":"I look","content":"So""#, "null")
    );
    assert!(
        events[1].contains(r#""arguments":{"x":             1}"#),
        "{all}"
    );
    assert!(
        events[1].ends_with(r#""finish_reason":"length"}]}"#),
        "{all}"
    );
    assert_eq!(events.len(), 2);
}

/// Spec `streamed-answers`, "A slow model": what came is given before the rest
/// is sent; and the agent is told, on a connection that serves it still, when
/// no more comes.
#[test]
fn pieces_are_given_as_they_come() {
    let dir = Temp::new("as-they-come");
    let _gate = dir.gate();
    let (go, wait) = channel::<()>();
    let wait = Mutex::new(wait);
    let (url, _got) = server(move |mut s| {
        let head = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\n";
        let word = r#"data: {"choices":[{"delta":{"content":"one"}}]}"#;
        s.write_all(format!("{head}{word}\n\n").as_bytes()).unwrap();
        lock(&wait).recv_timeout(LONG).unwrap();
        s.write_all(word.replace("one", "two").as_bytes()).unwrap();
        s.write_all(b"\n\n").unwrap();
    });
    let (at, path) = dir.open(&url, "m");
    let mut s = BufReader::new(connect(at));
    for _ in 0..2 {
        s.get_mut()
            .write_all(post(&path, ASKS_PIECES).as_bytes())
            .unwrap();
        let mut all = String::new();
        while !all.contains("one") {
            assert!(s.read_line(&mut all).unwrap() > 0, "cut: {all}");
        }
        go.send(()).unwrap();
        while !all.ends_with("\r\n0\r\n\r\n") {
            assert!(s.read_line(&mut all).unwrap() > 0, "cut: {all}");
        }
        assert!(all.contains("two"), "{all}");
        let last = r#"data: {"error":{"message":"the answer was cut"}}"#;
        assert!(all.contains(last), "{all}");
    }
}

/// All that comes of `stream`, and why it ended if not by itself.
fn all_of(stream: &[u8]) -> (String, Option<String>) {
    let mut from = Pieces::events(stream);
    let mut all = String::new();
    loop {
        match from.next() {
            Ok(Some(events)) => all += &events,
            Ok(None) => return (all, None),
            Err(Failure::Server(why)) => return (all, Some(why)),
            Err(Failure::Gone) => panic!("nobody left"),
        }
    }
}

/// Spec `streamed-answers`, "Cut in a call" and "A model that repeats itself":
/// wherever an answer is cut it is said, and no call is given of it.
#[test]
fn an_answer_ends_whole_or_says_why() {
    let begins = r#"data: {"choices":[{"delta":{"content":"a","tool_calls":[{"index":0,"id":"1","function":{"name":"f","arguments":"{"}}]}}]}"#;
    let goes_on = r#"data: {"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":"}"}}]}}]}"#;
    let whole = format!("{begins}\n\n{goes_on}\n\ndata: [DONE]\n");
    for at in 0..whole.len() {
        let (all, why) = all_of(&whole.as_bytes()[..at]);
        assert_eq!(why.as_deref(), Some("the answer was cut"), "at {at}");
        assert!(!all.contains("tool_calls"), "at {at}: {all}");
    }
    let (all, why) = all_of(whole.as_bytes());
    assert_eq!(why, None);
    assert!(all.contains(r#""arguments":"{}""#), "{all}");

    let word = |of: &str, n: usize| {
        let text = "x".repeat(n);
        format!("data: {{\"choices\":[{{\"delta\":{{\"{of}\":\"{text}\"}}}}]}}\n\n")
    };
    let long = "the answer is longer than 1 MiB";
    let calls = r#"data: {"choices":[{"delta":{"tool_calls":[{"function":{"name":"f","arguments":"NNN"}}]}}]}"#;
    for (stream, why) in [
        (word("content", 1 << 20).repeat(2), long),
        (word("content", 600_000) + &word("reasoning", 600_000), long),
        (
            (calls.replace("NNN", &"x".repeat(1000)) + "\n").repeat(1100),
            long,
        ),
        ("x".repeat(3 << 20), long),
        // Words that hold nothing, without end.
        (
            (": ".to_string() + &"x".repeat(1 << 19) + "\n").repeat(130),
            long,
        ),
        (
            goes_on.to_string() + "\n",
            "the model server sent some of a tool's call without its start",
        ),
        ("data: {\n".into(), "the model server's answer is not one"),
        (
            "data: {\"error\":{\"message\":\"no memory\"}}\n".into(),
            "the model server failed: no memory",
        ),
    ] {
        assert_eq!(all_of(stream.as_bytes()).1.as_deref(), Some(why));
    }
    // A file written a few characters at a time.
    let file =
        begins.to_string() + "\n" + &(goes_on.replace("}\"", "abc\"") + "\n").repeat(200_000);
    let (all, why) = all_of((file + "data: [DONE]\n").as_bytes());
    assert_eq!(why, None);
    assert!(all.contains(&format!("\"{{{}\"", "abc".repeat(200_000))));
    // What wraps a word is not counted.
    let words = word("content", 1).repeat(100_000);
    assert_eq!(
        all_of(words.as_bytes()).0.matches("content").count(),
        100_000
    );
}

proptest! {
    /// Whatever a server sends, an agent gets pieces of the one shape, and an
    /// end.
    #[test]
    fn any_bytes_are_pieces_or_none(parts in proptest::collection::vec(prop_oneof![
        proptest::collection::vec(any::<u8>(), 0..40),
        proptest::sample::select(vec![
            "data: ", "\n", "\r\n", "[DONE]", "{\"choices\":[{\"delta\":{\"content\":\"a\\ud83c\"}}]}",
            "{\"choices\":[{\"delta\":{\"reasoning\":\"\",\"reasoning_content\":\"b\"},\"finish_reason\":\"x\"}]}",
            "{\"choices\":[{\"message\":{\"tool_calls\":[{\"function\":{\"name\":\"f\"}}]}}]}",
            "{\"choices\":[{\"delta\":{\"tool_calls\":[{\"function\":{\"arguments\":\"}\"}}]}}]}",
            "{\"choices\":[{\"delta\":{\"tool_calls\":[{\"function\":{\"arguments\":{\"a\": 1}}}]}}]}",
            "3\r\n", "0\r\n\r\n",
        ]).prop_map(|s| s.as_bytes().to_vec()),
    ], 0..12)) {
        let bytes = parts.concat();
        let _ = std::io::copy(&mut Chunks::of(&bytes[..]), &mut std::io::sink());
        let (all, why) = all_of(&bytes);
        let mut events = all.lines().filter(|l| !l.is_empty()).peekable();
        while let Some(event) = events.next() {
            let last = events.peek().is_none() && why.is_none();
            let data = event.strip_prefix("data: ").expect("an event");
            prop_assert_eq!(data == "[DONE]", last, "{}", all);
            let start = r#"{"object":"chat.completion.chunk","choices":[{"index":0,"delta":{"#;
            prop_assert!(last || data.starts_with(start), "{}", all);
        }
        prop_assert!(why.is_some() || all.ends_with("data: [DONE]\n\n"));
    }
}

proptest! {
    /// Whatever an agent sends, a model gets the model of its path and no
    /// field but the four.
    #[test]
    fn any_bytes_are_a_conversation_or_refused(body in prop_oneof![
        proptest::collection::vec(any::<u8>(), 0..200),
        // Near a conversation.
        (any::<u16>(), any::<u8>()).prop_map(|(at, with)| {
            let mut body = ASKS.as_bytes().to_vec();
            let at = at as usize % body.len();
            body[at] = with;
            body
        }),
    ]) {
        if let Ok((sent, _)) = request("mine", None, &body) {
            let sent: Value = serde_json::from_slice(&sent).unwrap();
            prop_assert_eq!(&sent["model"], "mine");
            let known = ["model", "messages", "tools", "stream"];
            prop_assert!(sent.as_object().unwrap().keys().all(|k| known.contains(&&k[..])));
        }
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(4))]
    /// Whatever is sent without a path, no model gets anything and the gate
    /// goes on.
    #[test]
    fn any_bytes_without_a_path_reach_no_model(all in proptest::collection::vec(
        prop_oneof![
            proptest::collection::vec(any::<u8>(), 0..300),
            "(POST|GET) /[0-9a-f]{0,33}/v1/chat/completions HTTP/1.1\r\n(Content-Type: application/json\r\n)?(Content-Length: [0-9]{1,20}\r\n)?\r\n.{0,20}"
                .prop_map(String::into_bytes),
        ], 50)
    ) {
        let dir = Temp::new("any");
        let _gate = dir.gate();
        let (url, got) = server(hello());
        let (at, path) = dir.open(&url, "m");
        let before = dir.process();
        for bytes in &all {
            let mut s = connect(at);
            let _ = s.write_all(bytes);
            let _ = s.shutdown(Shutdown::Write);
            let _ = s.read_to_end(&mut Vec::new());
        }
        prop_assert!(got.try_recv().is_err());
        prop_assert_eq!(ask(at, &post(&path, ASKS)).0, "200");
        prop_assert_eq!(dir.process(), before);
    }
}
