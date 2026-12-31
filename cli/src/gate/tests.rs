use super::book::{Book, MAX_OPEN, MAX_PATHS, Model};
use super::child::{MAX_ASKING, MAX_BODY, MAX_WAITING};
use super::model::{Server, request};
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
    let body = r#"{"model":"dear","stream":true,"n":9,"user":"u","service_tier":"priority",
        "tools":[{"type":"function","function":{"name":"f","description":"d","strict":true,
            "parameters":{"type":"object"}}}],
        "messages":[{"role":"system","content":"s","name":"n"},
            {"role":"assistant","content":null,"tool_calls":[{"id":"c0","type":"function",
                "function":{"name":"f","arguments":"{}"}}]},
            {"role":"tool","tool_call_id":"c0","content":"x \udc80"}]}"#;
    // `serde_json` reads no such half: another text stands for it here.
    let whole =
        |text: &str| -> Value { serde_json::from_str(&text.replace("\\udc80", "U")).unwrap() };
    let sent = request("mine", body.as_bytes()).unwrap();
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
    assert_eq!(book.begin(&second), Some(model()));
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
        if let Ok(sent) = request("mine", &body) {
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
