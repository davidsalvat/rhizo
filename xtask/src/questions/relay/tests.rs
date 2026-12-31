use super::*;

/// As the agent has it: instructions on both sides of where its tools run.
const SYSTEM: &str = "Be good.
# Tools
Your tools run beside it: JavaScript snippets, and files in its own file system. Be brief.";

/// A model that answers its connections with `answers`, one each, as written,
/// and keeps the requests.
fn model(answers: Vec<String>) -> (String, Arc<Mutex<Vec<Value>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let at = listener.local_addr().unwrap().to_string();
    let asked = Arc::new(Mutex::new(Vec::new()));
    let keep = asked.clone();
    thread::spawn(move || {
        for answer in answers {
            let (stream, _) = listener.accept().unwrap();
            let mut to = stream.try_clone().unwrap();
            let body = body(&mut BufReader::new(stream), Some(0)).2;
            keep.lock()
                .unwrap()
                .push(serde_json::from_slice(&body).unwrap_or_default());
            to.write_all(answer.as_bytes()).unwrap();
        }
    });
    (at, asked)
}

fn body(from: &mut impl BufRead, none: Option<usize>) -> (String, Headers, Vec<u8>) {
    let (first, headers) = head(from).unwrap();
    let mut all = Vec::new();
    Body::of(&headers, none)
        .unwrap()
        .read(from, |part| {
            all.extend(part);
            Ok(())
        })
        .unwrap();
    (first, headers, all)
}

/// The agent's end of a connection.
struct Agent(BufReader<TcpStream>);

impl Agent {
    fn of(relay: &Relay) -> Self {
        Self(BufReader::new(
            TcpStream::connect(("127.0.0.1", relay.port)).unwrap(),
        ))
    }

    fn ask(&mut self, said: &[Value]) -> (String, String) {
        let body = json!({"model": "m", "messages": said, "tools": [], "stream": true}).to_string();
        let head = format!(
            "POST /v1/chat/completions HTTP/1.1\r\nContent-Length: {}\r\n\r\n",
            body.len()
        );
        self.0
            .get_mut()
            .write_all((head + &body).as_bytes())
            .unwrap();
        let (first, _, all) = super::tests::body(&mut self.0, None);
        (first, String::from_utf8(all).unwrap())
    }
}

fn chunks(events: &[&str]) -> String {
    let mut all =
        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\n\r\n"
            .to_string();
    // Cut without regard to lines, as a network may.
    let text: String = events.iter().map(|e| format!("data: {e}\n\n")).collect();
    for part in text.as_bytes().chunks(7) {
        all += &format!(
            "{:x}\r\n{}\r\n",
            part.len(),
            std::str::from_utf8(part).unwrap()
        );
    }
    all + "0\r\n\r\n"
}

fn system() -> Value {
    json!({"role": "system", "content": SYSTEM})
}

fn user(text: &str) -> Value {
    json!({"role": "user", "content": text})
}

const HELLO: &str = r#"{"choices":[{"delta":{"content":"Hello"}}],"usage":null}"#;
const COUNT: &str = r#"{"choices":[],"usage":{"prompt_tokens":11,"completion_tokens":3}}"#;

#[test]
fn an_answer_passes_as_it_came_without_the_count() {
    let (at, asked) = model(vec![chunks(&[HELLO, COUNT, "[DONE]"])]);
    let relay = Relay::start(&at).unwrap();
    let (first, answer) = Agent::of(&relay).ask(&[system(), user("Hi")]);
    assert_eq!(first, "HTTP/1.1 200 OK");
    assert_eq!(answer, format!("data: {HELLO}\n\ndata: [DONE]\n\n"));
    let sent = &asked.lock().unwrap()[0];
    assert_eq!(sent["stream_options"]["include_usage"], true);
    assert_eq!(
        sent["messages"],
        json!([system(), user("Hi")]),
        "its own words"
    );
    let seen = relay.seen().unwrap();
    assert_eq!((seen.len(), seen[0].status), (1, 200));
    assert_eq!(seen[0].tokens, Some((11, 3)));
    assert!(seen[0].answer.contains(COUNT), "kept as it came");
    assert_eq!(relay.seen(), Ok(vec![]), "each is told once");
}

#[test]
fn a_piece_reaches_the_agent_before_the_next_is_there() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let relay = Relay::start(&listener.local_addr().unwrap().to_string()).unwrap();
    let (go, wait) = std::sync::mpsc::channel();
    thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        let mut to = stream.try_clone().unwrap();
        body(&mut BufReader::new(stream), Some(0));
        let head = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\n";
        write!(to, "{head}data: {HELLO}\n\n").unwrap();
        wait.recv().unwrap();
        write!(to, "data: [DONE]\n\n").unwrap();
    });
    let mut agent = Agent::of(&relay);
    let said = json!({"messages": [system(), user("Hi")], "stream": true}).to_string();
    let head = format!(
        "POST /v1/chat/completions HTTP/1.1\r\nContent-Length: {}\r\n\r\n",
        said.len()
    );
    agent
        .0
        .get_mut()
        .write_all((head + &said).as_bytes())
        .unwrap();
    let mut came = String::new();
    while !came.contains("Hello") {
        assert_ne!(agent.0.read_line(&mut came).unwrap(), 0);
    }
    go.send(()).unwrap();
    while !came.ends_with("0\r\n\r\n") {
        assert_ne!(agent.0.read_line(&mut came).unwrap(), 0);
    }
    assert!(came.contains("[DONE]"));
}

#[test]
fn a_refusal_and_a_model_that_is_gone_are_told() {
    let refusal = "HTTP/1.1 500 Internal Server Error\r\nContent-Length: 4\r\n\r\nbusy";
    let (at, _) = model(vec![refusal.into()]);
    let relay = Relay::start(&at).unwrap();
    let mut agent = Agent::of(&relay);
    let said = [system(), user("Hi")];
    assert_eq!(
        agent.ask(&said),
        ("HTTP/1.1 500 Internal Server Error".into(), "busy".into())
    );
    // Its listener went with its one answer.
    let (first, why) = agent.ask(&said);
    assert!(first.contains("502") && why.contains(&at), "{first} {why}");
    let seen = relay.seen().unwrap();
    assert_eq!([seen[0].status, seen[1].status], [500, 502]);
    assert_eq!(seen[0].tokens, None);
}

#[test]
fn other_words_take_the_place_of_the_agents() {
    let (at, asked) = model(vec![chunks(&["[DONE]"]); 2]);
    let relay = Relay::start(&at).unwrap();
    let place = "You are a helpful agent running inside an isolated Rhizo cell. Your tools run beside it: JavaScript snippets, and files in its own file system.";
    for (i, (words, text)) in [
        ("Think \"twice\".\n", format!("{place} Think \"twice\".")),
        ("", place.into()),
    ]
    .into_iter()
    .enumerate()
    {
        relay.begin(Some(words));
        Agent::of(&relay).ask(&[system(), user("Hi")]);
        let sent = &asked.lock().unwrap()[i]["messages"];
        assert_eq!(
            *sent,
            json!([{"role": "system", "content": text}, user("Hi")])
        );
    }
}

#[test]
fn an_agent_it_does_not_know_asks_nothing() {
    let (at, asked) = model(vec![]);
    let relay = Relay::start(&at).unwrap();
    for said in [
        vec![
            json!({"role": "system", "content": "You are another."}),
            user("Hi"),
        ],
        vec![user(SYSTEM)],
        vec![],
    ] {
        relay.begin(None);
        let (first, _) = Agent::of(&relay).ask(&said);
        assert!(first.contains("502"));
        assert!(
            relay
                .seen()
                .unwrap_err()
                .contains("not one this command knows")
        );
    }
    assert!(asked.lock().unwrap().is_empty());
    relay.begin(None);
    assert_eq!(relay.seen(), Ok(vec![]), "a new conversation");
}

#[test]
fn the_model_never_sees_what_the_relay_answers() {
    let (at, asked) = model(vec![chunks(&[HELLO, "[DONE]"]); 2]);
    let relay = Relay::start(&at).unwrap();
    let mut agent = Agent::of(&relay);
    let mut said = vec![system(), user("prepare")];
    // As the agent does it: an answer goes back with its calls, then a result
    // for each.
    let mut play = |said: &mut Vec<Value>, results: &[&str]| {
        for results in [results, &[]] {
            let (_, answer) = agent.ask(said);
            let data = answer
                .strip_prefix("data: ")
                .unwrap()
                .lines()
                .next()
                .unwrap();
            let data: Value = serde_json::from_str(data).unwrap();
            let message = data["choices"][0]["delta"].clone();
            let calls = message["tool_calls"].as_array().map_or(0, Vec::len);
            assert_eq!(calls, results.len());
            said.push(message);
            for r in results {
                said.push(json!({"role": "tool", "tool_call_id": "own_0", "content": r}));
            }
        }
    };
    let write =
        |path: &str| json!({"name": "write_file", "arguments": {"path": path, "content": "é\n"}});
    relay.answer(vec![write("/a"), write("/b")]);
    play(&mut said, &["wrote a", "wrote b"]);
    assert_eq!(relay.results(), ["wrote a", "wrote b"]);
    let call = &said[2]["tool_calls"][1]["function"];
    assert_eq!(call["name"], "write_file");
    let arguments: Value = serde_json::from_str(call["arguments"].as_str().unwrap()).unwrap();
    assert_eq!(arguments, json!({"path": "/b", "content": "é\n"}));

    said.push(user("the question"));
    Agent::of(&relay).ask(&said);
    said.push(json!({"role": "assistant", "content": "Hello"}));
    said.push(user("look"));
    relay.answer(vec![
        json!({"name": "read_file", "arguments": {"path": "/a"}}),
    ]);
    play(&mut said, &["its bytes"]);
    assert_eq!(relay.results(), ["its bytes"]);
    said.push(user("another"));
    Agent::of(&relay).ask(&said);

    let asked = asked.lock().unwrap();
    let hello = json!({"role": "assistant", "content": "Hello"});
    assert_eq!(
        asked[0]["messages"],
        json!([system(), user("the question")])
    );
    assert_eq!(
        asked[1]["messages"],
        json!([system(), user("the question"), hello, user("another")])
    );
    assert_eq!(
        relay.seen().unwrap().len(),
        2,
        "only the model's are counted"
    );
}

/// Whatever comes, the relay goes on with the next connection.
#[test]
fn requests_that_are_none_end_their_connection_alone() {
    let (at, _) = model(vec![chunks(&[HELLO])]);
    let relay = Relay::start(&at).unwrap();
    for bytes in [
        &b"\r\n\r\n"[..],
        b"POST /v1/chat/completions HTTP/1.1\r\nContent-Length: -1\r\n\r\n",
        b"POST /v1/chat/completions HTTP/1.1\r\nTransfer-Encoding: chunked\r\n\r\nzz\r\n",
        b"POST / HTTP/1.1\r\nContent-Length: 5\r\n\r\nab",
    ] {
        let mut stream = TcpStream::connect(("127.0.0.1", relay.port)).unwrap();
        stream.write_all(bytes).unwrap();
        stream.shutdown(std::net::Shutdown::Write).unwrap();
        let _ = stream.read_to_end(&mut Vec::new());
    }
    relay.begin(None);
    let (_, answer) = Agent::of(&relay).ask(&[system(), user("Hi")]);
    assert!(answer.contains("Hello"));
}
