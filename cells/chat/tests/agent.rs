//! Conversations against a server that sends what each test scripts.

use rhizo_chat::agent::STEPS;
use rhizo_chat::far::Far;
use rhizo_chat::http::BODY;
use rhizo_chat::json::{Json, VALUES, WRITTEN, parse, write_text};
use rhizo_chat::skills::Skills;
use rhizo_chat::tools::{BUN, PYTHON, TOOLS, Tool};
use rhizo_chat::{agent, model::Model};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::os::unix::net::UnixDatagram;
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

/// One connection: what it sends after each request, then it closes.
type Script = Vec<Vec<u8>>;

/// A `200` answer with `body`.
fn ok(body: &str) -> Vec<u8> {
    let head = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n", body.len());
    [head.as_bytes(), body.as_bytes()].concat()
}

/// An answer in text.
fn say(text: &str) -> Vec<u8> {
    ok(&format!(
        r#"{{"choices": [{{"message": {{"role": "assistant", "content": {text}}}}}]}}"#
    ))
}

/// An answer that calls `name` with `args`, both JSON.
fn call(name: &str, args: &str) -> Vec<u8> {
    ok(&format!(
        r#"{{"choices": [{{"message": {{"content": null, "tool_calls": [{{"id": "c1", "type": "function", "function": {{"name": {name}, "arguments": {args}}}}}]}}}}]}}"#
    ))
}

/// The body of the next request, or none at the connection's end.
fn request(from: &mut BufReader<TcpStream>) -> Option<Vec<u8>> {
    let mut length = 0;
    loop {
        let mut line = String::new();
        if from.read_line(&mut line).ok()? == 0 {
            return None;
        }
        if let Some(n) = line.strip_prefix("Content-Length: ") {
            length = n.trim().parse().expect("a length");
        }
        if line == "\r\n" {
            break;
        }
    }
    let mut body = vec![0; length];
    from.read_exact(&mut body).ok()?;
    Some(body)
}

/// As [`talk_raw`], without the lines that give a turn's times.
fn talk(input: &str, scripts: Vec<Script>) -> (String, Vec<Vec<Vec<u8>>>) {
    let (out, seen) = talk_raw(input, TOOLS, scripts);
    let lines = out.lines().filter(|l| !l.starts_with("\x1eturn "));
    (lines.collect::<Vec<_>>().join("\n"), seen)
}

/// An agent with `tools` talks with `input` to a server that takes one
/// connection per script: what the agent printed and the requests of each
/// connection.
fn talk_raw(input: &str, tools: &[Tool], scripts: Vec<Script>) -> (String, Vec<Vec<Vec<u8>>>) {
    talk_with(input, tools, None, Skills::default(), scripts)
}

/// As [`talk_raw`], with `skills`.
fn talk_with(
    input: &str,
    tools: &[Tool],
    far: Option<Far>,
    skills: Skills,
    scripts: Vec<Script>,
) -> (String, Vec<Vec<Vec<u8>>>) {
    let mut out = Vec::new();
    let seen = talk_into(input, tools, far, skills, scripts, &mut out);
    (String::from_utf8(out).expect("text"), seen)
}

/// As [`talk_with`], printing to `out`.
fn talk_into(
    input: &str,
    tools: &[Tool],
    far: Option<Far>,
    skills: Skills,
    scripts: Vec<Script>,
    out: impl Write,
) -> Vec<Vec<Vec<u8>>> {
    talk_of(
        ("m", STEPS, false, false),
        input,
        tools,
        far,
        skills,
        scripts,
        out,
    )
}

/// Whether the agent asks for a review of its way.
fn is_review(request: &[u8]) -> bool {
    String::from_utf8_lossy(request).contains("as a senior colleague")
}

/// As [`talk_raw`], on a page.
fn talk_on_page(input: &str, scripts: Vec<Script>) -> (String, Vec<Vec<Vec<u8>>>) {
    let mut out = Vec::new();
    let how = ("m", STEPS, false, true);
    let skills = Skills::default();
    let seen = talk_of(how, input, TOOLS, None, skills, scripts, &mut out);
    (String::from_utf8(out).expect("text"), seen)
}

/// As [`talk_into`], with the model `name`, on a `page` or not. A review the agent asks for is
/// in its script if `reviews`; else it gets none, and is not among what was
/// seen.
fn talk_of(
    (name, steps, reviews, page): (&str, u32, bool, bool),
    input: &str,
    tools: &[Tool],
    far: Option<Far>,
    skills: Skills,
    scripts: Vec<Script>,
    out: impl Write,
) -> Vec<Vec<Vec<u8>>> {
    let listener = TcpListener::bind("127.0.0.1:0").expect("a port");
    let url = format!("http://{}", listener.local_addr().expect("its address"));
    let server = thread::spawn(move || {
        let mut all = Vec::new();
        for script in scripts {
            let mut from = BufReader::new(listener.accept().expect("a connection").0);
            let mut seen = Vec::new();
            for answer in script {
                let mut asked = request(&mut from);
                while !reviews && asked.as_deref().is_some_and(is_review) {
                    let _ = from.get_mut().write_all(&say(r#""""#));
                    asked = request(&mut from);
                }
                seen.extend(asked);
                // The agent may close it before all of this is sent.
                let _ = from.get_mut().write_all(&answer);
            }
            all.push(seen);
        }
        all
    });
    let model = Model::at(&url).expect("a model");
    agent::run(
        model,
        (name.as_bytes(), steps, page),
        tools,
        far,
        skills,
        input.as_bytes(),
        out,
    )
    .expect("written");
    server.join().expect("the server ends")
}

/// What the agent prints for one message answered with `answer`, and that
/// it closes that connection and answers the next message on a new one.
fn after(answer: Vec<u8>) -> String {
    // A second answer behind the first is never read as the next one.
    let first = vec![[answer, say(r#""stale""#)].concat()];
    let (out, seen) = talk("one\ntwo\n", vec![first, vec![say(r#""fine""#)]]);
    let next = String::from_utf8(seen[1][0].clone()).expect("text");
    assert!(
        next.contains(r#""two"#) && !next.contains(r#""one"#),
        "the failed turn is forgotten"
    );
    let shown = out
        .strip_prefix("\x1eready\n")
        .and_then(|o| o.strip_suffix("\nfine"));
    shown.unwrap_or_else(|| panic!("{out}")).into()
}

#[test]
fn a_hostile_answer_fails_the_turn_and_closes_the_connection() {
    let chunked = "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n";
    for (answer, why) in [
        (ok("{\"choices\": ["), "the answer is not JSON"),
        (ok(&"[".repeat(BODY)), "the answer is not JSON"),
        (say(r#""\x""#), "the answer is not JSON"),
        (
            ok(&format!("[{}0]", "0,".repeat(VALUES))),
            "the answer has more than 65536 JSON values",
        ),
        (
            format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n", BODY + 1).into(),
            "the answer is longer than 1 MiB",
        ),
        (
            format!("{chunked}2\r\nhello\r\n").into(),
            "the answer has a chunk of another size",
        ),
        (
            format!("{chunked}zz\r\n").into(),
            "the answer has a size that is no number",
        ),
        (
            ["HTTP/1.1 200 ", &"x".repeat(70_000)].concat().into(),
            "the answer has more than 64 KiB of headers",
        ),
    ] {
        assert_eq!(after(answer), format!("[agent] the model failed: {why}"));
    }
}

#[test]
fn an_answer_with_another_behind_it_is_kept_and_its_connection_is_not() {
    assert_eq!(after_kept(say(r#""first""#)), "first");
}

fn after_kept(answer: Vec<u8>) -> String {
    let first = vec![[answer, say(r#""stale""#)].concat()];
    let (out, _) = talk("one\ntwo\n", vec![first, vec![say(r#""fine""#)]]);
    let shown = out
        .strip_prefix("\x1eready\n")
        .and_then(|o| o.strip_suffix("\nfine"));
    shown.unwrap_or_else(|| panic!("{out}")).into()
}

#[test]
fn a_connection_lost_before_the_answer_is_opened_again_once() {
    let none = Vec::new();
    let scripts = vec![
        vec![say(r#""a""#), none.clone()],
        vec![none],
        vec![say(r#""fine""#)],
    ];
    let (out, seen) = talk("one\ntwo\nthree\n", scripts);
    let failed = "[agent] the model failed: the model closed the connection";
    assert_eq!(out, format!("\x1eready\na\n{failed}\nfine"));
    assert_eq!(seen[0][1], seen[1][0], "the same request again");
}

const EVENTS: &str = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\
                      Transfer-Encoding: chunked\r\n\r\n";

/// `data` as an event in a chunk of its own.
fn event(data: &str) -> String {
    format!("{:x}\r\ndata: {data}\n\n\r\n", data.len() + 8)
}

/// An answer in pieces, as Ollama sends them: each the members of a `delta`.
fn stream(deltas: &[String], finish: &str) -> Vec<u8> {
    let mut all = EVENTS.to_string();
    for delta in deltas {
        let choice = r#"{"index": 0, "finish_reason": null, "delta": {"role": "assistant", "#;
        all += &event(&format!(
            r#"{{"id": "x", "choices": [{choice}{delta}}}}}]}}"#
        ));
    }
    let choice = format!(r#"{{"index": 0, "delta": {{}}, "finish_reason": "{finish}"}}"#);
    all += &event(&format!(r#"{{"choices": [{choice}]}}"#));
    all += &event(r#"{"choices": [], "usage": {"total_tokens": 7}}"#);
    (all + &event("[DONE]") + "0\r\n\r\n").into()
}

/// `n` letters, `a` or `b`, that never go round.
fn mixed(n: usize, [a, b]: [char; 2]) -> String {
    let mut seed = 1_u32;
    let mut next = || {
        seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
        if seed >> 30 & 1 == 0 { a } else { b }
    };
    (0..n).map(|_| next()).collect()
}

/// `text` in pieces of `size` characters, each as member `name`.
fn pieces(name: &str, text: &str, size: usize) -> Vec<String> {
    let chars: Vec<char> = text.chars().collect();
    let piece = |c: &[char]| format!(r#""{name}": {}"#, rhizo_text(&c.iter().collect::<String>()));
    chars.chunks(size).map(piece).collect()
}

const LIST: &str = r#""tool_calls": [{"id": "c1", "index": 0, "type": "function", "function": {"name": "list_dir", "arguments": "{\"path\": \"/none\"}"}}]"#;

/// Spec `streamed-answers`, "Any cut": the thinking as lines of its own, then
/// the text, the same in whatever pieces they come and as one whole.
#[test]
fn an_answer_in_pieces_is_the_same() {
    let (thought, text) = (
        " So \u{e9}:\n\n  \u{1f331}\x1e.\n ",
        "\n Two  words\n\nand `one`. \n\n",
    );
    let shown = "\x1eready\n\x1ethink So \u{e9}:\n\x1ethink \n\x1ethink   \u{1f331}.\n\
                 Two  words\n\nand `one`.\nfine";
    for size in [1, 2, 3, 100] {
        let parts = [
            pieces("reasoning", thought, size),
            pieces("content", text, size),
        ];
        let answers = vec![stream(&parts.concat(), "stop"), say(r#""fine""#)];
        let (out, seen) = talk("one\ntwo\n", vec![answers]);
        assert_eq!(out, shown, "in pieces of {size}");
        let next = String::from_utf8(seen[0][1].clone()).expect("text");
        assert!(
            next.contains(&rhizo_text(text)) && !next.contains("reasoning"),
            "{next}"
        );
    }
}

/// The first words are out while the server still holds the last.
#[test]
fn words_are_shown_as_they_come() {
    let listener = TcpListener::bind("127.0.0.1:0").expect("a port");
    let url = format!("http://{}", listener.local_addr().expect("its address"));
    let (mut shown, out) = std::io::pipe().expect("a pipe");
    let agent = thread::spawn(move || {
        let model = Model::at(&url).expect("a model");
        agent::run(
            model,
            (b"m", STEPS, false),
            TOOLS,
            None,
            Skills::default(),
            &b"one\n"[..],
            out,
        )
        .expect("written");
    });
    let mut from = BufReader::new(listener.accept().expect("a connection").0);
    request(&mut from).expect("a request");
    let all = stream(
        &[
            pieces("reasoning", "Let me see", 6),
            pieces("content", "Two words", 3),
        ]
        .concat(),
        "stop",
    );
    let mut wants = |sent: &[u8], wanted: &str| {
        from.get_mut().write_all(sent).expect("sent");
        let mut got = vec![0; wanted.len()];
        shown.read_exact(&mut got).expect("words");
        assert_eq!(String::from_utf8_lossy(&got), wanted);
    };
    wants(EVENTS.as_bytes(), "\x1eready\n");
    let mut rest = &all[EVENTS.len()..];
    for wanted in ["\x1ethink Let me", " see", "\nTwo", " wo", "rds"] {
        let end = rest
            .windows(4)
            .position(|w| w == b"\n\n\r\n")
            .expect("an event")
            + 4;
        wants(&rest[..end], wanted);
        rest = &rest[end..];
    }
    wants(rest, "\n\x1eturn ");
    drop(from);
    agent.join().expect("the agent ends");
}

/// Wherever an answer is cut, it is said, no part of a call runs, the model
/// is not asked again and does not see what came of it in the next question.
#[test]
fn an_answer_cut_short_is_not_asked_for_again() {
    let parts = [pieces("content", "Some words", 5), vec![LIST.into()]].concat();
    let whole = stream(&parts, "tool_calls");
    let sized = ok(r#"{"choices": []}"#);
    let events = EVENTS.len();
    // Up to where the server says why it stopped.
    let said = whole
        .windows(12)
        .position(|w| w == b"\"tool_calls\"")
        .expect("a call")
        + 200;
    for cut in [
        &sized[..1],
        &sized[..sized.len() - 1],
        &whole[..events],
        &whole[..events + 40],
        &whole[..said - 100],
        &whole[..said],
    ] {
        let scripts = vec![vec![cut.to_vec()], vec![say(r#""fine""#)]];
        let (out, seen) = talk("one\ntwo\n", scripts);
        let failed = "[agent] the model failed: the answer was cut\nfine";
        assert!(out.ends_with(failed) && !out.contains("[tool]"), "{out}");
        if cut.len() > events + 200 {
            assert!(out.starts_with("\x1eready\nSome words\n[agent]"), "{out}");
        }
        assert_eq!((seen[0].len(), seen[1].len()), (1, 1), "asked once each");
        let next = String::from_utf8(seen[1][0].clone()).expect("text");
        assert!(next.contains("two") && !next.contains("one\"") && !next.contains("Some"));
    }
}

/// Spec `streamed-answers`, "A tool call and another question".
#[test]
fn thinking_goes_back_until_the_answer() {
    let call = |thought: &str| {
        let parts = [pieces("reasoning", thought, 4), vec![LIST.into()]].concat();
        stream(&parts, "tool_calls")
    };
    let mut answers = vec![call("I look"), call("again"), say(r#""done""#)];
    answers.extend([
        call("a third time"),
        "HTTP/1.1 500 No\r\n\r\n".into(),
        say(r#""fine""#),
    ]);
    let (out, seen) = talk("one\ntwo\nthree\n", vec![answers]);
    assert!(
        out.starts_with("\x1eready\n\x1ethink I look\n  [tool] list_dir\n"),
        "{out}"
    );
    let thoughts = |n: usize| {
        let request = parse(&seen[0][n]).expect("JSON");
        assert_eq!(request.get("stream"), Some(&Json::Bool(true)));
        let Some(Json::List(messages)) = request.get("messages") else {
            panic!("{request:?}")
        };
        let thoughts = messages.iter().filter_map(|m| m.get("reasoning")?.text());
        let thoughts = thoughts.map(|t| String::from_utf8_lossy(t).into_owned());
        (messages.len(), thoughts.collect::<Vec<_>>())
    };
    let words = |t: &[&str]| t.iter().map(|t| t.to_string()).collect::<Vec<_>>();
    assert_eq!(thoughts(1), (4, words(&["I look"])));
    assert_eq!(thoughts(2), (6, words(&["I look", "again"])));
    assert_eq!(thoughts(3), (8, words(&[])), "the turn ended");
    assert_eq!(thoughts(4), (10, words(&["a third time"])));
    assert_eq!(thoughts(5), (8, words(&[])), "the turn failed");
}

/// A call written in the text is made. One at its start is shown as a call
/// alone; words before another stay.
#[test]
fn a_call_in_a_text_in_pieces_is_made() {
    let call = r#"{"name": "list_dir", "arguments": {"path": "/none"}}"#;
    let made = "  [tool] list_dir\n      /none\n  [tool] ->\n";
    for (text, shown) in [
        (call.to_string(), String::new()),
        (format!("```json\n{call}\n```"), String::new()),
        (format!("<tool_call>{call}</tool_call>"), String::new()),
        (format!("I look: {call}"), format!("I look: {call}\n")),
    ] {
        for size in [1, 5, 500] {
            let answers = vec![
                stream(&pieces("content", &text, size), "stop"),
                say(r#""done""#),
            ];
            let (out, _) = talk("go\n", vec![answers]);
            assert!(
                out.starts_with(&format!("\x1eready\n{shown}{made}")),
                "{size}: {out}"
            );
        }
    }
    for text in ["{x} is a set", "<b>", "`x`", "``", "```\ncode\n```"] {
        let (out, _) = talk(
            "go\n",
            vec![vec![stream(&pieces("content", text, 1), "stop")]],
        );
        assert_eq!(
            out,
            format!("\x1eready\n{text}"),
            "held, and shown at the end"
        );
    }
}

#[test]
fn what_ends_an_answer_in_pieces_is_said() {
    let words = pieces("content", "Some words", 5);
    let begins = String::from_utf8(stream(&words, "stop")).expect("text");
    let begins = &begins[..begins
        .find(r#"data: {"choices": [{"index": 0, "delta": {}"#)
        .expect("its end")];
    let begins = &begins[..begins.trim_end().rfind("\r\n").expect("a chunk") + 2];
    let part = r#""tool_calls": [{"index": 0, "function": {"arguments": "th\": 1}"}}]"#;
    let failed = "Some words\n[agent] the model failed:";
    let long = pieces("reasoning", &mixed(BODY, ['x', 'y']), 64 << 10);
    let calls = LIST.replace("/none", &"x".repeat(64 << 10));
    let calls = vec![calls; 1 + (BODY >> 16)];
    for (answer, said) in [
        (
            stream(&words, "length"),
            "Some words\n[agent] the answer reached the model's limit".into(),
        ),
        (
            [
                begins,
                &event(r#"{"error": {"message": "out of\nmemory"}}"#),
            ]
            .concat()
            .into(),
            format!("{failed} out of memory"),
        ),
        (
            [begins, &event("{")].concat().into(),
            format!("{failed} the answer is not JSON"),
        ),
        (
            stream(&[words.clone(), vec![part.into()]].concat(), "tool_calls"),
            format!("{failed} its server sends tool calls in parts"),
        ),
        (
            stream(&[words.clone(), long].concat(), "stop"),
            "\n[agent] the answer was too long and was stopped".into(),
        ),
        (
            stream(&calls, "tool_calls"),
            "[agent] the model failed: the answer is longer than 1 MiB".into(),
        ),
        (
            [
                begins,
                "100000\r\ndata: ",
                &"x".repeat((1 << 20) - 6),
                "\r\n1\r\nx\r\n1\r\n",
            ]
            .concat()
            .into(),
            format!("{failed} the answer is longer than 1 MiB"),
        ),
        (stream(&[], "stop"), "(no answer)".into()),
        (
            stream(&pieces("reasoning", "hm", 1), "stop"),
            "(no answer)".into(),
        ),
    ] {
        let empty = said.contains("no answer");
        let keeps = said.contains("limit") || empty;
        let fine = say(r#""fine""#);
        let scripts = match keeps {
            // An empty one is asked for once more.
            true if empty => vec![vec![answer.clone(), answer, fine]],
            true => vec![vec![answer, fine]],
            false => vec![vec![answer], vec![fine]],
        };
        let (out, _) = talk("one\ntwo\n", scripts);
        assert!(
            out.ends_with(&format!("{said}\nfine")),
            "{said}: {}",
            &out[out.len().saturating_sub(300)..]
        );
    }
}

#[test]
fn an_error_status_is_shown_on_one_line_and_cut() {
    let body = "no\n  such\tmodel ".to_string() + &"x".repeat(400);
    let head = format!(
        "HTTP/1.1 404 Not Found\r\nContent-Length: {}\r\n\r\n",
        body.len()
    );
    let (out, _) = talk(
        "one\ntwo\n",
        vec![vec![[head, body].concat().into(), say(r#""fine""#)]],
    );
    let why = out.lines().nth(1).expect("a line");
    let start = "[agent] the model failed: HTTP/1.1 404 Not Found: no such model xxx";
    assert!(why.starts_with(start), "{why}");
    assert!(why.len() < 26 + 301);
    assert!(out.ends_with("\nfine"), "the connection stays");
}

#[test]
fn a_long_conversation_fails_a_turn_and_the_rest_goes_on() {
    // Each byte above ASCII is written as six.
    let long = say(&format!(
        "\"{}\"",
        mixed(BODY / 2 - 100, ['\u{e9}', '\u{e8}'])
    ));
    let input = "one\ntwo\nthree\n";
    let (out, seen) = talk(input, vec![vec![long.clone(), long, say(r#""fine""#)]]);
    let lines: Vec<&str> = out.lines().collect();
    // It was shown before it was too long to go on with.
    assert_eq!(lines[2], lines[1]);
    assert_eq!(
        lines[3],
        "[agent] the model failed: the conversation is longer than 4 MiB"
    );
    assert_eq!(lines[4], "fine");
    let last = &seen[0][2];
    assert!(last.len() < WRITTEN + 4096 && parse(last).is_ok());
    assert!(!last.windows(4).any(|w| w == b"\"two"));
}

/// Calls that do not fit are left out, and an answer comes of what was there.
#[test]
fn a_message_that_fills_the_conversation_is_answered() {
    let long = format!("\"{}\"", "\u{e9}".repeat(BODY / 7));
    let long = call(r#""list_dir""#, &long);
    let (out, seen) = talk(
        "one\n",
        vec![[vec![long; 5], vec![say(r#""fine""#)]].concat()],
    );
    let end = &out[out.len().saturating_sub(300)..];
    assert!(out.ends_with("\nfine") && !out.contains("[agent]"), "{end}");
    let last = String::from_utf8_lossy(&seen[0][5]).into_owned();
    assert!(last.len() < WRITTEN + 4096 && parse(last.as_bytes()).is_ok());
    assert_eq!(
        last.matches("not a JSON object").count(),
        4,
        "the rounds that fit"
    );
    assert!(last.contains("no room") && !last.contains(r#""tools": ["#));
}

/// Every `{` starts a value 64 levels deep, all read before it fails.
#[test]
fn the_search_for_a_call_in_the_text_ends() {
    let call = r#"{\"name\": \"list_dir\", \"arguments\": {\"path\": \"/none\"}}"#;
    let after = |n: usize| {
        let text = format!("\"{} {call}\"", r#"{\"a\":"#.repeat(n));
        let (out, _) = talk("one\n", vec![vec![say(&text), say(r#""fine""#)]]);
        out.contains("[tool] list_dir")
    };
    assert!(after(1000));
    assert!(!after(100_000));
}

#[test]
fn tools_run_and_their_errors_are_results() {
    let dir = std::env::temp_dir().join(format!("rhizo-chat-{}", std::process::id()));
    let at = |name: &str| format!("{}/{name}", dir.display());
    let args = |text: String| rhizo_text(&text);
    let (file, big) = (at("a/b/f"), at("a/big"));
    let calls = [
        (
            "write_file",
            format!(r#"{{"path": "{file}", "content": "h\u00e9\u0000llo"}}"#),
        ),
        ("read_file", format!(r#"{{"path": "{file}"}}"#)),
        ("list_dir", format!(r#"{{"path": "{}"}}"#, at("a"))),
        ("list_dir", format!(r#"{{"path": "{}"}}"#, at("none"))),
        (
            "write_file",
            format!(r#"{{"path": "{file}/x", "content": 1}}"#),
        ),
        ("read_file", r#"{"path": "a\u0000b"}"#.into()),
        ("read_file", format!(r#"{{"path": "{big}"}}"#)),
    ];
    std::fs::create_dir_all(dir.join("a")).expect("a directory");
    std::fs::write(&big, vec![b'x'; 16_001]).expect("a file");
    let answers = calls.map(|(name, a)| call(&format!("\"{name}\""), &args(a)));
    let (out, _) = talk(
        "go\n",
        vec![[answers.into(), vec![say(r#""done""#)]].concat()],
    );
    let results: Vec<String> = out
        .split("  [tool] ->\n")
        .skip(1)
        .map(|r| {
            r.split("\n  [tool] ")
                .next()
                .unwrap_or(r)
                .replace("      ", "")
        })
        .collect();
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(results[0], format!("wrote 6 characters to {file}"));
    assert_eq!(results[1], "h\u{e9}\0llo");
    assert_eq!(results[2], "b/\nbig");
    let none = at("none");
    assert_eq!(
        results[3],
        format!("error: [Errno 2] No such file or directory: '{none}'")
    );
    assert_eq!(
        results[4],
        format!("error: [Errno 20] Not a directory: '{file}/x'")
    );
    assert_eq!(results[5], "error: embedded null byte");
    assert_eq!(
        results[6],
        format!("{}\n[truncated]\ndone", "x".repeat(16_000))
    );
}

/// Whether the file existed when the agent had shown the call that makes it.
struct Watched {
    out: Vec<u8>,
    file: std::path::PathBuf,
    made: Option<bool>,
}

impl Write for Watched {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.out.write(bytes)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        if self.made.is_none() && String::from_utf8_lossy(&self.out).contains("some words\n") {
            self.made = Some(self.file.exists());
        }
        Ok(())
    }
}

#[test]
fn a_call_is_shown_before_it_runs() {
    let file = std::env::temp_dir().join(format!("rhizo-chat-shown-{}", std::process::id()));
    let args = format!(
        r#"{{"path": {}, "content": "some words"}}"#,
        rhizo_text(&file.to_string_lossy())
    );
    let mut out = Watched {
        out: Vec::new(),
        file: file.clone(),
        made: None,
    };
    let script = vec![call(r#""write_file""#, &args), say(r#""done""#)];
    talk_into(
        "go\n",
        TOOLS,
        None,
        Skills::default(),
        vec![script],
        &mut out,
    );
    let made = std::fs::remove_file(&file);
    assert!(made.is_ok(), "the call ran");
    assert_eq!(out.made, Some(false), "not shown before it ran");
}

/// `text` as a JSON string.
fn rhizo_text(text: &str) -> String {
    let mut out = Vec::new();
    write_text(&mut out, text.as_bytes());
    String::from_utf8(out).expect("ASCII")
}

#[test]
fn wrong_calls_are_results_too() {
    let object = "error: the arguments are not a JSON object";
    for (name, args, result) in [
        (r#""read_file""#, r#""[1]""#, object),
        (r#""read_file""#, "7", object),
        (r#""read_file""#, r#""{\"path\": ""#, object),
        ("null", "null", "error: no tool named ''"),
        (r#""r\u00e9\n""#, "{}", r"error: no tool named 'r\u00e9\n'"),
        (
            r#""write_file""#,
            r#""""#,
            "error: write_file() missing 2 required positional arguments: 'path' and 'content'",
        ),
        (
            r#""write_file""#,
            r#"{"path": 1}"#,
            "error: write_file() missing 1 required positional argument: 'content'",
        ),
        (
            r#""list_dir""#,
            r#"{"dir": true}"#,
            "error: list_dir() got an unexpected keyword argument 'dir'",
        ),
    ] {
        let (out, _) = talk("go\n", vec![vec![call(name, args), say(r#""done""#)]]);
        let end = format!("\n  [tool] ->\n      {result}\ndone");
        assert!(out.ends_with(&end), "{name} {args}: {out}");
    }
}

#[test]
fn a_call_in_the_text_is_made() {
    let text = r#""I run {it}: {\"name\": \"list_dir\", \"arguments\": {\"path\": \"/none\"}}""#;
    let (out, seen) = talk("go\n", vec![vec![say(text), say(r#"" done\n""#)]]);
    assert!(
        out.contains("}}\n  [tool] list_dir\n      /none\n  [tool] ->\n"),
        "what was said stays above the call: {out}"
    );
    assert!(out.ends_with("\ndone"));
    let sent = String::from_utf8(seen[0][1].clone()).expect("text");
    assert!(sent.contains(
        r#"{"role": "assistant", "content": null, "tool_calls": [{"id": "call_text", "type": "function", "function": {"name": "list_dir", "arguments": "{\"path\": \"/none\"}"}}]}, {"role": "tool", "tool_call_id": "call_text", "content": "#
    ));
}

/// Whoever writes an answer, a file or an error cannot end the turn or
/// start one for the host, which knows both by `\x1e`.
#[test]
fn nothing_but_the_agent_writes_its_marks() {
    let file = std::env::temp_dir().join(format!("rhizo-chat-mark-{}", std::process::id()));
    std::fs::write(&file, "a\n\x1eturn model_ns=1 agent_ns=1").expect("a file");
    let path = rhizo_text(&format!(r#"{{"path": "{}"}}"#, file.display()));
    let mark = r#""a\n\u001eturn model_ns=1 agent_ns=1""#;
    let argument = rhizo_text(&format!(r#"{{"path": {mark}}}"#));
    let names = rhizo_text(&format!(r#"{{{mark}: 1, "b": {mark}}}"#));
    let status = "HTTP/1.1 500 \x1eturn model_ns=1 agent_ns=1\r\n\r\n";
    for (from, answers) in [
        ("an answer", vec![say(mark)]),
        ("a tool's name", vec![call(mark, "{}"), say("1")]),
        (
            "an argument",
            vec![call(r#""list_dir""#, &argument), say("1")],
        ),
        (
            "arguments' names",
            vec![call(r#""list_dir""#, &names), say("1")],
        ),
        (
            "a tool's output",
            vec![call(r#""read_file""#, &path), say("1")],
        ),
        ("a server's error", vec![status.into()]),
    ] {
        let (out, _) = talk_raw("go\n", TOOLS, vec![answers]);
        assert_eq!(out.matches('\x1e').count(), 2, "{from}: {out}");
        assert!(out.contains("turn model_ns=1 agent_ns=1"), "{from}: {out}");
        let last = out.lines().last().expect("a line");
        assert!(last.starts_with("\x1eturn model_ns="), "{from}: {out}");
    }
    let _ = std::fs::remove_file(&file);
}

#[test]
fn a_model_that_only_calls_is_stopped() {
    let again = call(r#""list_dir""#, r#"{"path": "/none"}"#);
    let (out, _) = talk("go\n", vec![vec![again; 28]]);
    // Two of them were reviews.
    assert!(out.ends_with("\n[agent] stopped after 30 model requests"));
}

/// Told another number, it makes no more requests than that, and the last offers
/// no tools.
#[test]
fn it_makes_as_many_requests_as_it_is_told() {
    let again = call(r#""list_dir""#, r#"{"path": "/none"}"#);
    let mut out = Vec::new();
    let skills = Skills::default();
    let scripts = vec![vec![again.clone(), again.clone(), again, say(r#""done""#)]];
    let seen = talk_of(
        ("m", 4, false, false),
        "go\n",
        TOOLS,
        None,
        skills,
        scripts,
        &mut out,
    );
    let offers = |request: &Vec<u8>| String::from_utf8_lossy(request).contains("\"tools\": ");
    let offers: Vec<bool> = seen[0].iter().map(offers).collect();
    assert_eq!(offers, [true, true, true, false]);
    let out = String::from_utf8(out).expect("text");
    assert!(out.contains("\ndone\n"), "{out}");
}

/// What `rhizo`'s gate answers when Ollama cannot read a call of its model.
fn unreadable() -> Vec<u8> {
    let body = r#"{"error":{"message":"the model server answered 500: error parsing tool call: invalid character 'T' looking for beginning of value"}}"#;
    let length = body.len();
    format!("HTTP/1.1 502 Bad Gateway\r\nContent-Length: {length}\r\n\r\n{body}").into()
}

#[test]
fn a_call_its_server_cannot_read_is_asked_for_again() {
    let list = call(r#""list_dir""#, r#"{"path": "/none"}"#);
    // In the middle of an answer in pieces too.
    let thought = pieces("reasoning", "hm", 2);
    let whole = String::from_utf8(stream(&thought, "stop")).expect("text");
    let end = whole.find(r#""delta": {}"#).expect("its end");
    let begins = &whole[..whole[..end].rfind("data:").expect("an event")];
    let begins = &begins[..begins.trim_end().rfind("\r\n").expect("a chunk") + 2];
    let cut = event(r#"{"error": {"message": "error parsing tool call: raw='To'"}}"#);
    let cut = [begins, &cut].concat().into();
    let first = vec![list, unreadable(), cut];
    let then = vec![say(r#""done""#), say(r#""fine""#)];
    let (out, asked) = talk("one\ntwo\n", vec![first, then]);
    assert!(out.ends_with("\ndone\nfine"), "{out}");
    assert!(!out.contains("failed"), "{out}");
    let last = String::from_utf8_lossy(&asked[1][0]);
    assert_eq!(last.matches("could not be read").count(), 2, "{last}");
    assert!(last.contains("/none"), "what was done is kept: {last}");
}

#[test]
fn the_words_of_a_servers_error_are_shown_without_its_json() {
    let body = r#"{"error":{"message":"the model server answered 500: out of memory"}}"#;
    let length = body.len();
    let bad = format!("HTTP/1.1 502 Bad Gateway\r\nContent-Length: {length}\r\n\r\n{body}");
    let (out, _) = talk("go\n", vec![vec![bad.into()]]);
    let said = "[agent] the model failed: the model server answered 500: out of memory";
    assert!(out.lines().any(|l| l == said), "{out}");
}

#[test]
fn a_model_whose_calls_are_never_read_is_asked_to_answer() {
    let mut script = vec![unreadable(); 7];
    script.push(say(r#""in words""#));
    let (out, asked) = talk("go\n", vec![script]);
    assert!(out.ends_with("in words"), "{out}");
    assert!(!String::from_utf8_lossy(&asked[0][7]).contains(r#""tools": ["#));
    let (out, _) = talk("go\n", vec![vec![unreadable(); 8]]);
    assert!(out.contains("[agent] the model failed: "), "{out}");
}

#[test]
fn the_last_request_is_for_the_answer() {
    let again = call(r#""list_dir""#, r#"{"path": "/none"}"#);
    let mut script = vec![again; 27];
    script.push(say(r#""about 3""#));
    let (out, asked) = talk("go\n", vec![script]);
    assert!(out.ends_with("\nabout 3"), "{out}");
    let asked: Vec<_> = asked[0]
        .iter()
        .map(|r| String::from_utf8_lossy(r))
        .collect();
    assert_eq!(asked.len(), 28, "and two reviews");
    let told = |r: &str| r.contains("no more tool calls for this message");
    for (i, request) in asked.iter().enumerate() {
        assert_eq!(request.contains(r#""tools": ["#), i < 27, "request {i}");
        assert_eq!(told(request), i == 27, "request {i}");
    }
    assert!(!told(&out), "it is for the model: {out}");
}

#[test]
fn a_model_has_an_address_and_no_name() {
    for url in [
        "http://localhost:1",
        "http://1.2.3.4:0",
        "http://1.2.3.4:x",
        "",
        "http://1.2.3.4:65536",
    ] {
        assert!(Model::at(url).is_none(), "{url}");
    }
    for url in ["http://1.2.3.4", "1.2.3.4:8/v1/", "http://1.2.3.4:8//x/"] {
        assert!(Model::at(url).is_some(), "{url}");
    }
}

/// Without tools the model is told of none; a call it makes all the same is
/// answered with an error, and one in its text is text.
#[test]
fn without_tools_the_model_is_told_of_none() {
    let inline = r#"{"name": "list_dir", "arguments": {"path": "/"}}"#;
    let answers = vec![
        say(r#""hello""#),
        call(r#""list_dir""#, r#""{\"path\": \"/\"}""#),
        say(&rhizo_text(inline)),
    ];
    let (out, seen) = talk_raw("one\ntwo\n", &[], vec![answers]);
    let shown: Vec<_> = out.lines().filter(|l| !l.starts_with('\x1e')).collect();
    let call = ["  [tool] list_dir", "      /", "  [tool] ->"];
    let refused = "      error: no tool named 'list_dir'";
    assert_eq!(shown, [&["hello"], &call[..], &[refused, inline]].concat());
    for request in &seen[0] {
        let request = parse(request).expect("JSON");
        assert_eq!(request.get("tools"), None);
        let Some(Json::List(messages)) = request.get("messages") else {
            panic!("{request:?}")
        };
        let system = messages[0].get("content").and_then(Json::text);
        let system = String::from_utf8_lossy(system.expect("a system prompt")).into_owned();
        assert!(system.contains("no tools"), "{system}");
    }
}

/// What the model is told first, and the tools it is told of.
fn told(request: &[u8]) -> (String, Vec<String>) {
    let request = parse(request).expect("JSON");
    let Some(Json::List(messages)) = request.get("messages") else {
        panic!("{request:?}")
    };
    let system = messages[0].get("content").and_then(Json::text);
    let Some(Json::List(tools)) = request.get("tools") else {
        panic!("{request:?}")
    };
    let text = |t: &[u8]| String::from_utf8_lossy(t).into_owned();
    let name = |t: &Json| t.get("function")?.get("name")?.text().map(text);
    (
        text(system.expect("a system prompt")),
        tools.iter().filter_map(name).collect(),
    )
}

/// The same call with the same result is said to be one, and not run a third
/// time until something new was done.
#[test]
fn a_call_that_repeats_is_told_and_then_not_run() {
    let file = std::env::temp_dir().join(format!("rhizo-repeats-{}", std::process::id()));
    std::fs::write(&file, "one").expect("written");
    let path = file.display();
    let read = || call(r#""read_file""#, &format!(r#""{{\"path\": \"{path}\"}}""#));
    // The arguments are the same in another order.
    let write = |text: &str, turned: bool| {
        let (path, text) = (
            format!(r#"\"path\": \"{path}\""#),
            format!(r#"\"content\": \"{text}\""#),
        );
        let args = match turned {
            false => format!(r#""{{{path}, {text}}}""#),
            true => format!(r#""{{{text}, {path}}}""#),
        };
        call(r#""write_file""#, &args)
    };
    let done = || say(r#""done""#);
    let first = vec![read(), read(), read(), write("two", false), read(), done()];
    // Another message begins anew.
    let second = vec![read(), write("x", false), write("x", true), done()];
    let (out, seen) = talk_raw("a\nb\n", TOOLS, vec![[first, second].concat()]);
    let _ = std::fs::remove_file(&file);
    let results = results(&out);
    let told: Vec<_> = (results.iter())
        .map(|r| (r.contains("the same call gave"), r.contains("not run")))
        .collect();
    let (new, again, refused) = ((false, false), (true, false), (false, true));
    assert_eq!(
        told,
        [new, again, refused, new, new, new, new, again],
        "{out}"
    );
    assert!(
        results[1].contains("one") && results[4].contains("two"),
        "{out}"
    );
    let next = String::from_utf8_lossy(&seen[0][3]);
    assert!(next.contains("not run"), "the model is told: {next}");
}

/// Three errors that say the same are told, whatever the calls were, and one
/// between them that says another thing begins the count again.
#[test]
fn errors_that_stay_the_same_are_told() {
    let bad = |name: &str, n: u32| call(name, &format!(r#""{{\"n\": {n}}}""#));
    let calls = [
        (r#""a""#, 1),
        (r#""a""#, 2),
        (r#""b""#, 3),
        (r#""a""#, 4),
        (r#""a""#, 5),
    ];
    let mut script: Vec<_> = calls.iter().map(|(name, n)| bad(name, *n)).collect();
    script.extend([bad(r#""a""#, 6), say(r#""done""#)]);
    let (out, _) = talk_raw("a\n", TOOLS, vec![script]);
    let told: Vec<_> = (results(&out).iter())
        .map(|r| r.contains("three calls in a row failed"))
        .collect();
    assert_eq!(told, [false, false, false, false, false, true], "{out}");
}

/// One message answered with `script`, reviews included.
fn reviewed_talk(script: Script) -> (String, Vec<Vec<Vec<u8>>>) {
    let mut out = Vec::new();
    let none = Skills::default();
    let seen = talk_of(
        ("m", STEPS, true, false),
        "task\n",
        TOOLS,
        None,
        none,
        vec![script],
        &mut out,
    );
    (String::from_utf8(out).expect("text"), seen)
}

/// A call that lists the `n`th of folders that are all there and differ.
fn look(n: usize, left: u32) -> Vec<u8> {
    let path = format!("/{}", "./".repeat(n));
    let args = format!(r#""{{\"path\": \"{path}\", \"calls_left\": {left}}}""#);
    call(r#""list_dir""#, &args)
}

/// After some rounds the model is asked, apart from the conversation, to
/// challenge its way, and goes on with what it said.
#[test]
fn long_work_is_reviewed_and_goes_on_with_it() {
    let mut script: Vec<_> = (0..4).map(|n| look(n, 1)).collect();
    script.extend([
        say(r#""Count them.\nOr ask \u001eready.""#),
        look(5, 9),
        say(r#""done""#),
    ]);
    let (out, seen) = reviewed_talk(script);
    let seen = &seen[0];
    assert_eq!(seen.len(), 7);
    let (asked, next) = (&seen[4], &seen[5]);
    let text = String::from_utf8_lossy(asked).into_owned();
    let question = text.rfind(r#", {"role": "user""#).expect("a question");
    assert!(text[question..].contains("as a senior colleague"));
    // Its server has read all before the question, and reads it once more.
    assert_eq!(asked[..question], next[..question]);
    let tools = |r: &[u8]| {
        let text = String::from_utf8_lossy(r).into_owned();
        text[text.rfind(r#"], "tools""#).expect("tools")..].to_string()
    };
    assert_eq!(tools(asked), tools(next));
    let next = String::from_utf8_lossy(&next[question..]).into_owned();
    assert!(!next.contains("as a senior colleague"), "{next}");
    assert!(next.contains("not from the user:\\nCount them."), "{next}");
    assert!(
        out.contains("\n\x1ereview Count them.\n\x1ereview Or ask ready.\n"),
        "{out}"
    );
    // What the model expects is the agent's alone.
    assert!(!out.contains("calls_left"), "{out}");
    assert!(out.contains("done"), "{out}");
}

/// Calls that fail bring it sooner, and one that is the same but for what the
/// model expects is the same.
#[test]
fn who_is_stuck_is_reviewed_at_once() {
    let reviewed = |script: Vec<Vec<u8>>| {
        let (_, seen) = reviewed_talk(script);
        seen[0].iter().position(|r| is_review(r))
    };
    let end = || [say(r#""look""#), say(r#""done""#)];
    let bad = |n: u32| call(&format!(r#""no{n}""#), r#""{}""#);
    assert_eq!(
        reviewed([(1..5).map(bad).collect::<Vec<_>>(), end().into()].concat()),
        Some(4)
    );
    let same = vec![look(1, 3), look(1, 2), look(1, 1)];
    assert_eq!(reviewed([same, end().into()].concat()), Some(3));
}

/// A review that calls a tool, fails or is empty is left out: no tool runs
/// for it, nobody is shown it, and the work goes on.
#[test]
fn a_review_of_no_use_is_left_out() {
    let failed = b"HTTP/1.1 500 No\r\nContent-Length: 2\r\n\r\nno".to_vec();
    for review in [look(7, 1), failed, say(r#"" ""#)] {
        let mut script: Vec<_> = (0..4).map(|n| look(n, 1)).collect();
        script.extend([review, say(r#""done""#)]);
        let (out, seen) = reviewed_talk(script);
        assert_eq!(out.matches("[tool] list_dir").count(), 4, "{out}");
        assert!(!out.contains("review"), "{out}");
        assert!(out.contains("\ndone\n"), "{out}");
        let next = String::from_utf8_lossy(&seen[0][5]).into_owned();
        assert!(!next.contains("review"), "{next}");
    }
}

/// Spec `workloads`, "Answers that do not end": in its text or its thinking,
/// with a short piece or a long one, it is stopped long before the server
/// ends it, and asked for once more.
#[test]
fn an_answer_that_goes_round_is_stopped_and_asked_for_again() {
    let paragraph = "Let me produce the final answer. But maybe they want it whole? ".repeat(12);
    for piece in [r"000\,", "0", "\u{e9}\u{20ac}", &paragraph] {
        for part in ["content", "reasoning"] {
            let begins = format!("It is 1.844 {}", piece.repeat(200_000 / piece.len()));
            let round = stream(&pieces(part, &begins, 7), "stop");
            let (out, seen) = talk(
                "one\ntwo\n",
                vec![vec![round], vec![say(r#""short""#), say(r#""fine""#)]],
            );
            let note = "\n[agent] the answer repeated itself and was stopped\nshort\nfine";
            assert!(out.ends_with(note), "{piece}: {}", out.len());
            // What came of it is about four times the piece, and 5 KiB more.
            assert!(out.len() < 14 << 10, "{piece}: {}", out.len());
            let again = String::from_utf8_lossy(&seen[1][0]).into_owned();
            assert!(again.contains("without end") && !again.contains("1.844"));
        }
    }
}

/// Spec `workloads`, "Answers that are none": the server's own word that it
/// stopped one that repeats, whole or in pieces, and an empty one, are asked
/// for once more, both together once in a message.
#[test]
fn an_answer_that_is_none_is_asked_for_again() {
    let why = r#"{"error": {"message": "prediction aborted, token repeat limit reached"}}"#;
    let whole = || {
        let head = format!("HTTP/1.1 500 No\r\nContent-Length: {}\r\n\r\n", why.len());
        [head.as_bytes(), why.as_bytes()].concat()
    };
    let pieces = || {
        let begins = String::from_utf8(stream(&pieces("content", "Some words", 4), "stop"));
        let begins = begins.expect("text");
        let end = begins.find("\"delta\": {}").expect("its end");
        let end = begins[..end].rfind("data:").expect("an event");
        let begins = &begins[..begins[..end].trim_end().rfind("\r\n").expect("a chunk") + 2];
        [begins, &event(why)].concat().into_bytes()
    };
    let empty = || stream(&[], "stop");
    let fine = || say(r#""fine""#);
    let asked = |scripts: Vec<Script>, told: &str| {
        let (out, seen) = talk("one\n", scripts);
        let again = String::from_utf8_lossy(seen.iter().flatten().last().expect("asked"));
        assert!(again.contains(told), "{again}");
        out
    };
    let stopped = "[agent] the answer repeated itself and was stopped\nfine";
    let out = asked(vec![vec![whole(), fine()]], "without end");
    assert!(out.ends_with(stopped), "{out}");
    // Its connection is not used again.
    let out = asked(vec![vec![pieces()], vec![fine()]], "without end");
    assert!(out.ends_with(&format!("Some words\n{stopped}")), "{out}");
    let out = asked(vec![vec![empty(), fine()]], "was empty");
    assert!(out.ends_with("fine") && !out.contains("no answer"), "{out}");
    let (out, _) = talk("one\ntwo\n", vec![vec![empty(), whole(), fine()]]);
    assert!(
        out.contains("model failed") && out.ends_with("fine"),
        "{out}"
    );
}

/// Spec `workloads`, "The agent's notes stay in the turn": after a tool's
/// result a note is a part of it, and a turn taken back takes the note along.
#[test]
fn a_note_goes_with_the_last_result() {
    let script = vec![look(0, 1), stream(&[], "stop"), say(r#""done""#)];
    let (out, seen) = talk_raw(
        "a\nb\n",
        TOOLS,
        vec![[script, vec![say(r#""more""#)]].concat()],
    );
    assert!(out.contains("done"), "{out}");
    let roles = |r: &[u8]| {
        let request = parse(r).expect("JSON");
        let Some(Json::List(all)) = request.get("messages") else {
            panic!("no messages")
        };
        let role = |m: &Json| m.get("role").and_then(Json::text).map(<[u8]>::to_vec);
        let of: Vec<_> = all.iter().filter_map(role).collect();
        let last = all
            .last()
            .and_then(|m| m.get("content"))
            .and_then(Json::text);
        (
            of.iter().filter(|r| *r == b"user").count(),
            last.map(<[u8]>::to_vec),
        )
    };
    let (users, last) = roles(&seen[0][2]);
    let last = String::from_utf8(last.expect("text")).expect("text");
    assert_eq!(users, 1);
    assert!(
        last.contains("\n\n[not from the user: your last message was empty"),
        "{last}"
    );
}

/// The second time it is the answer, without what repeats.
#[test]
fn an_answer_that_goes_round_again_is_left() {
    let round = || {
        stream(
            &pieces("content", &format!("It is {}", "0".repeat(90_000)), 9),
            "stop",
        )
    };
    let scripts = vec![vec![round()], vec![round()], vec![say(r#""fine""#)]];
    let (out, seen) = talk("one\ntwo\n", scripts);
    assert_eq!(out.matches("repeated itself").count(), 2);
    assert!(out.ends_with("\nfine"));
    let next = &seen[2][0];
    let text = String::from_utf8_lossy(next);
    assert!(text.contains("It is 0") && !text.contains(&"0".repeat(2 << 10)));
    assert!(parse(next).is_ok());
}

/// Long lists, tables and code repeat a lot and do not go round.
#[test]
fn an_answer_with_much_alike_is_whole() {
    let rows: String = (0..2000)
        .map(|n| format!("| {n} | 0 | 0 | 0 |\n"))
        .collect();
    let zeros = format!("{}\nand then\n{}", "0".repeat(3000), "0".repeat(3000));
    for text in [rows, zeros] {
        let answer = stream(&pieces("content", &text, 11), "stop");
        let (out, _) = talk("one\n", vec![vec![answer]]);
        assert!(out.ends_with(text.trim_end()), "{}", out.len());
    }
}

/// A model with a tools' cell is told how to work in the words for its kind,
/// then where its tools are, and no more than a small context holds.
#[test]
fn a_model_gets_the_instructions_for_its_name() {
    let first = |name: &str| {
        let far = Far::on(Box::new(|_| None), Duration::ZERO, Duration::ZERO);
        let script = vec![vec![say(r#""x""#)]];
        let seen = talk_of(
            (name, STEPS, false, false),
            "one\n",
            BUN,
            Some(far),
            Skills::default(),
            script,
            std::io::sink(),
        );
        told(&seen[0][0]).0
    };
    let (gpt, any) = (first("some/GPT-oss-x:20b"), first("qwen2.5:7b"));
    assert!(gpt.contains("lead with the outcome"), "{gpt}");
    assert!(!any.contains("lead with the outcome"), "{any}");
    for told in [gpt, any] {
        assert!(told.contains("inside an isolated Rhizo cell"), "{told}");
        assert!(told.contains("JavaScript snippets"), "{told}");
        assert!(told.len() <= 3 << 10, "{} bytes", told.len());
    }
    let (_, seen) = talk_on_page("one\n", vec![vec![say(r#""x""#)]]);
    let (_, plain) = talk_raw("one\n", TOOLS, vec![vec![say(r#""x""#)]]);
    let more = seen[0][0].len() - plain[0][0].len();
    assert!(more <= 12 << 8, "a page adds {more} bytes");
}

/// The model is told what each skill is for, and gets the instructions when
/// it asks for them, with other tools or without.
#[test]
fn a_skill_is_read_when_it_is_needed() {
    let dir = std::env::temp_dir().join(format!("rhizo-skills-{}", std::process::id()));
    let put = |name: &str, text: &str| {
        std::fs::create_dir_all(dir.join(name)).expect("a folder");
        std::fs::write(dir.join(name).join("SKILL.md"), text).expect("a file");
    };
    for name in ["csv", "json", "report", "text"] {
        let ours = format!(
            "{}/../../cli/skills/{name}/SKILL.md",
            env!("CARGO_MANIFEST_DIR")
        );
        put(name, &std::fs::read_to_string(ours).expect("one of ours"));
    }
    // None of these is a skill, though the first would come before them.
    put("a", "no front matter");
    put("b c", "---\nname: b c\ndescription: d\n---\n");
    put(
        "b",
        &format!("---\ndescription: {}\n---\n", "x".repeat(801)),
    );
    for tools in [&[][..], TOOLS] {
        let answers = vec![
            call(r#""read_skill""#, r#""{\"name\": \"csv\"}""#),
            call(r#""read_skill""#, r#""{\"name\": \"../csv\"}""#),
            say(r#""done""#),
        ];
        let (out, seen) = talk_with("one\n", tools, None, Skills::of(&dir), vec![answers]);
        let (system, offered) = told(&seen[0][0]);
        assert_eq!(offered.len(), tools.len() + 1);
        assert_eq!(offered.last().map(String::as_str), Some("read_skill"));
        let names: Vec<&str> = (system.lines())
            .filter_map(|l| l.strip_prefix("- ")?.split(':').next())
            .collect();
        assert_eq!(names, ["csv", "json", "report", "text"]);
        assert!(!system.contains("no tools"), "{system}");
        assert!(!system.contains("Compute with a program"), "{system}");
        assert!(out.contains("Compute with a program"), "{out}");
        assert!(!out.contains("description:"), "{out}");
        assert!(
            out.contains("error: no such skill; there are: csv, json, report, text"),
            "{out}"
        );
        // Four skills are not what fills a small model's context.
        let without = talk_raw("one\n", tools, vec![vec![say(r#""x""#)]]).1;
        let more = seen[0][0].len() - without[0][0].len();
        assert!(more <= 1000, "{more} bytes");
    }
    // The skills are the agent's, wherever the other tools run.
    let far = Far::on(Box::new(|_| None), Duration::ZERO, Duration::ZERO);
    let asked = call(r#""read_skill""#, r#""{\"name\": \"csv\"}""#);
    let answers = vec![asked, say("\"x\"")];
    let (out, seen) = talk_with("one\n", BUN, Some(far), Skills::of(&dir), vec![answers]);
    let (system, offered) = told(&seen[0][0]);
    assert_eq!(offered[0], "run_js");
    assert!(system.contains("in a cell of their own"), "{system}");
    assert!(out.contains("Compute with a program"), "{out}");
    // As many as a cell may have.
    put("again", "---\ndescription: d\n---\n");
    let (_, seen) = talk_with(
        "one\n",
        &[],
        None,
        Skills::of(&dir),
        vec![vec![say("\"x\"")]],
    );
    let (system, _) = told(&seen[0][0]);
    assert_eq!(system.matches("\n- ").count(), 4);
    std::fs::remove_dir_all(&dir).expect("the folder goes");
}

/// The tools' cell of a test: the messages it sends for each call, and how
/// long before each.
type Cell = Vec<Vec<(u64, String)>>;

/// An agent makes `calls` to one tools' cell after another, each on a channel
/// of its own that the host gives before the last answer of the one before:
/// what the agent printed, the calls the cells got and the time.
fn talk_far(calls: Vec<Vec<u8>>, cells: Vec<Cell>) -> (String, Vec<String>, Duration) {
    let (give, given) = mpsc::channel();
    let pairs = cells.iter().map(|_| UnixDatagram::pair().expect("a pair"));
    let (ours, theirs): (Vec<_>, Vec<_>) = pairs.unzip();
    let mut theirs = (1..).zip(theirs);
    let mut next = move || theirs.next().map(|cell| give.send(cell));
    next();
    // A call past the last that a cell answers finds them all ended.
    let mut answered: usize = cells.iter().map(Vec::len).sum();
    let (end, ended) = mpsc::channel::<()>();
    let host = thread::spawn(move || {
        let (mut got, mut call) = (Vec::new(), vec![0; 64 << 10]);
        for (cell, ours) in cells.into_iter().zip(&ours) {
            let last = cell.len() - 1;
            for (i, answers) in cell.into_iter().enumerate() {
                let n = ours.recv(&mut call).expect("a call");
                got.push(String::from_utf8_lossy(&call[..n]).into_owned());
                if i == last {
                    next();
                }
                for (after, answer) in answers {
                    thread::sleep(Duration::from_millis(after));
                    // The agent may have given up.
                    let _ = ours.send(answer.as_bytes());
                }
            }
        }
        drop(ours);
        drop(end);
        got
    });
    let far = Far::on(
        Box::new(move |last| {
            match answered.checked_sub(1) {
                Some(left) => answered = left,
                None => _ = ended.recv(),
            }
            given.try_recv().ok().filter(|(k, _)| *k > last)
        }),
        Duration::from_millis(300),
        Duration::from_millis(50),
    );
    let started = Instant::now();
    let answers = [calls, vec![say(r#""done""#)]].concat();
    let (out, _) = talk_with("go\n", BUN, Some(far), Skills::default(), vec![answers]);
    let took = started.elapsed();
    (out, host.join().expect("the cells end"), took)
}

#[test]
fn python_in_a_tools_cell_is_told_and_cut_as_javascript_is() {
    let (ours, theirs) = UnixDatagram::pair().expect("a pair");
    let mut theirs = Some((1, theirs));
    let far = Far::on(
        Box::new(move |_| theirs.take()),
        Duration::from_secs(5),
        Duration::from_secs(5),
    );
    let cell = thread::spawn(move || {
        let mut call = vec![0; 64 << 10];
        let n = ours.recv(&mut call).expect("a call");
        let answer = format!(r#"{{"id": 1, "output": "{}"}}"#, "x".repeat(5_000));
        ours.send(answer.as_bytes()).expect("an answer");
        String::from_utf8_lossy(&call[..n]).into_owned()
    });
    let answers = vec![
        call(r#""run_python""#, r#""{\"code\": \"6 * 7\"}""#),
        say(r#""done""#),
    ];
    let (out, seen) = talk_with("go\n", PYTHON, Some(far), Skills::default(), vec![answers]);
    assert_eq!(
        cell.join().expect("the cell ends"),
        r#"{"id": 1, "tool": "run_python", "code": "6 * 7"}"#
    );
    let (system, offered) = told(&seen[0][0]);
    assert_eq!(
        offered,
        ["run_python", "read_file", "write_file", "list_dir"]
    );
    assert!(system.contains("beside it: Python snippets"), "{system}");
    assert_eq!(
        results(&out),
        [format!("{}\n[truncated]", "x".repeat(4_100))]
    );
}

/// The results of the calls in what the agent printed.
fn results(out: &str) -> Vec<String> {
    let results = out.split("  [tool] ->\n").skip(1);
    let lines = |r: &str| -> Vec<String> {
        let lines = r.lines().map_while(|l| l.strip_prefix("      "));
        lines.map(String::from).collect()
    };
    results.map(|r| lines(r).join("\n")).collect()
}

fn js(code: &str) -> Vec<u8> {
    let args = format!(r#"{{"code": {}}}"#, rhizo_text(code));
    call(r#""run_js""#, &rhizo_text(&args))
}

fn output(id: u64, text: &str) -> (u64, String) {
    let text = rhizo_text(text);
    (0, format!(r#"{{"id": {id}, "output": {text}}}"#))
}

#[test]
fn tools_of_another_cell_are_called_over_a_channel() {
    let write = r#"{"path": "/f", "content": "a\"b", "append": true}"#;
    let calls = vec![
        js("6 * 7"),
        call(r#""write_file""#, &rhizo_text(write)),
        call(r#""list_dir""#, "{}"),
    ];
    let failed = (0, r#"{"id": 2, "error": "EROFS"}"#.into());
    let (out, got, _) = talk_far(calls, vec![vec![vec![output(1, "42\n")], vec![failed]]]);
    assert_eq!(
        got,
        [
            r#"{"id": 1, "tool": "run_js", "code": "6 * 7"}"#,
            r#"{"id": 2, "tool": "write_file", "path": "/f", "content": "a\"b", "append": true}"#,
        ]
    );
    let missing = "error: list_dir() missing 1 required positional argument: 'path'";
    assert_eq!(results(&out), ["42", "error: EROFS", missing]);
    assert!(!out.contains("lost"), "{out}");
}

/// Early, late, doubled, of another call or no message at all: none of it
/// passes for an answer or ends the conversation.
#[test]
fn what_a_hostile_tools_cell_sends_is_dropped() {
    let raw = |text: &str| (0, text.to_string());
    let first = vec![
        output(2, "early"),
        output(0, "never asked"),
        raw(r#"{"id": "1", "output": "a text"}"#),
        raw(r#"{"id": 1.0, "output": "no whole number"}"#),
        raw("["),
        raw("\u{1}"),
        raw(&"[".repeat(64 << 10)),
        raw(&format!(
            r#"{{"id": 1, "output": "{}"}}"#,
            "x".repeat(64 << 10)
        )),
        output(1, "one"),
        output(1, "one again"),
        output(2, "early again"),
    ];
    // The last was there before call 2, and answers it: that is a lie of the
    // cell about its own call, which it may tell at any time.
    let calls = vec![js("1"), js("2"), js("3")];
    let third = vec![raw(r#"{"id": 3}"#)];
    let (out, _, _) = talk_far(calls, vec![vec![first, vec![], third]]);
    let gave = results(&out);
    assert_eq!((gave[0].as_str(), gave.len()), ("one", 3));
    assert_eq!(gave[1], "early again");
    assert_eq!(gave[2], "error: the tools' cell gave no result");
    assert!(out.contains("\ndone\n"), "{out}");
}

/// The time of a call counts from the call: what the cell sends meanwhile
/// does not lengthen it.
#[test]
fn a_tools_cell_that_does_not_answer_is_given_up() {
    let slow = (0..5).map(|_| (80, "x".to_string())).collect();
    let flood = (0..70).map(|_| output(9, "x")).collect();
    let late = "did not answer in 0.3 seconds, and its variables and files are lost";
    let asked = "sent what nobody asked for, and its variables and files are lost";
    for (sent, why) in [(slow, late), (flood, asked), (vec![], late)] {
        let fresh = r#"{"id": 2, "output": "fine", "first": true}"#;
        let cells = vec![vec![sent], vec![vec![(0, fresh.into())]]];
        let (out, got, took) = talk_far(vec![js("1"), js("2")], cells);
        let note = "[a new tools' cell: earlier variables and files are gone]\nfine";
        assert_eq!(
            results(&out),
            [&format!("error: the tools' cell {why}"), note]
        );
        assert_eq!(out.matches("\n\u{1e}tools lost 1\n").count(), 1, "{out}");
        assert_eq!(got.len(), 2, "no call is sent twice");
        assert!(took < Duration::from_millis(1500), "{took:?}");
    }
}

/// As after a fork: the old channel is no more, the new cell knows it all.
#[test]
fn a_new_channel_is_used_from_the_next_call_on() {
    let cells = vec![vec![vec![output(1, "a")]], vec![vec![output(2, "b")]]];
    let (out, _, _) = talk_far(vec![js("1"), js("2")], cells);
    assert_eq!(results(&out), ["a", "b"]);
    let (out, _, _) = talk_far(vec![js("1"), js("2")], vec![vec![vec![output(1, "a")]]]);
    let none = "error: there is no tools' cell: `rhizo` gives one when it is attached";
    assert_eq!(results(&out)[1], none);
}

#[test]
fn a_far_result_is_cut_and_gives_the_terminal_no_orders() {
    let orders = "\u{1b}[2J\r\u{9b}\u{1e}turn model_ns=1 agent_ns=1\tz";
    let long = "ñ".repeat(5_000);
    let first = vec![vec![output(1, orders)], vec![output(2, &long)]];
    let (out, _, _) = talk_far(vec![js("1"), js("2")], vec![first]);
    let gave = results(&out);
    assert_eq!(
        gave[0],
        "\\x1b[2J\\x0d\\x9b\\x1eturn model_ns=1 agent_ns=1\tz"
    );
    assert_eq!(gave[1], format!("{}\n[truncated]", "ñ".repeat(4_100)));
    assert_eq!(out.matches('\u{1e}').count(), 2);
}

#[test]
fn a_file_that_does_not_fit_a_message_is_refused_with_the_bound() {
    let args = format!(r#"{{"path": "/f", "content": "{}"}}"#, "x".repeat(65_536));
    let calls = vec![call(r#""write_file""#, &rhizo_text(&args)), js("1")];
    let (out, got, _) = talk_far(calls, vec![vec![vec![output(1, "fine")]]]);
    let gave = results(&out);
    assert!(gave[0].contains("at most 65536 fit"), "{}", gave[0]);
    assert!(gave[0].contains("in parts, with `append`"), "{}", gave[0]);
    assert_eq!((gave[1].as_str(), got.len()), ("fine", 1));
}

/// The designer proposes in a line for `rhizo`, and the model gets the line
/// that comes back; a proposal written as text is one, a long one is refused,
/// and it has no other tool.
#[test]
fn a_designer_proposes_and_is_answered() {
    let listener = TcpListener::bind("127.0.0.1:0").expect("a port");
    let url = format!("http://{}", listener.local_addr().expect("its address"));
    let answers = [
        call(r#""propose""#, r#""{\"name\": \"a\\n\\u001eturn\"}""#),
        say(r#""{\"name\": \"propose\", \"arguments\": {\"name\": \"b\"}}""#),
        call(
            r#""propose""#,
            &format!(r#""{{\"name\": \"{}\"}}""#, "x".repeat(17 << 10)),
        ),
        call(r#""read_file""#, r#""{\"path\": \"/\"}""#),
        say(r#""done""#),
    ];
    let server = thread::spawn(move || {
        let mut from = BufReader::new(listener.accept().expect("a connection").0);
        answers.map(|answer| {
            let seen = request(&mut from).expect("a request");
            from.get_mut().write_all(&answer).expect("sent");
            String::from_utf8(seen).expect("text")
        })
    });
    let mut out = Vec::new();
    let model = Model::at(&url).expect("a model");
    let input = &b"a cell\nerror: no\nshown\n"[..];
    agent::give(
        model,
        b"m",
        agent::Role::Design,
        b"Programs: python",
        input,
        &mut out,
    )
    .expect("written");
    let out = String::from_utf8(out).expect("text");
    let lines: Vec<_> = out.lines().filter(|l| !l.contains("model_ns")).collect();
    assert_eq!(
        lines[..3],
        [
            "\x1eready",
            r#"\x1epropose {"name": "a\n\u001eturn"}"#.replace("\\x1e", "\x1e").as_str(),
            "\x1epropose {\"name\": \"b\"}",
        ]
    );
    assert_eq!(lines.last(), Some(&"done"), "{out}");
    assert_eq!(out.matches("\x1epropose").count(), 2);
    let seen = server.join().expect("the server ends");
    assert!(seen[0].contains("Programs: python") && !seen[0].contains("run_python"));
    let last = |n: usize| &seen[n][seen[n].rfind(r#""role": "tool""#).expect("a result")..];
    assert!(last(1).contains("error: no") && last(2).contains("shown"));
    assert!(last(3).contains("too long") && last(4).contains("no tool named"));
}

/// Every wait of a call counts together: here two cells that read nothing.
#[test]
fn a_call_has_one_bound() {
    let full = |_| {
        let (ours, theirs) = UnixDatagram::pair().expect("a pair");
        ours.set_nonblocking(true).expect("no wait");
        while ours.send(b"x").is_ok() {}
        ours.set_nonblocking(false).expect("a wait");
        (ours, theirs)
    };
    let (ours, _theirs): (Vec<_>, Vec<_>) = (0..2).map(full).unzip();
    let mut ours = (1..).zip(ours);
    let mut far = Far::on(
        Box::new(move |_| ours.next()),
        Duration::from_millis(1000),
        Duration::from_millis(100),
    );
    let started = Instant::now();
    assert!(far.call("run_js", &[]).is_err());
    let took = started.elapsed();
    assert!(took < Duration::from_millis(1700), "{took:?}");
    assert_eq!(far.take_lost(), Some(2));
}

/// Who writes checks or a program has its one tool, and gives what it is
/// called with in the line of a proposal.
#[test]
fn checks_and_a_program_are_given_the_same_way() {
    for (name, tool) in [("check", "checks"), ("write", "write")] {
        let listener = TcpListener::bind("127.0.0.1:0").expect("a port");
        let url = format!("http://{}", listener.local_addr().expect("its address"));
        let answers = [
            call(r#""propose""#, r#""{}""#),
            call(&format!(r#""{tool}""#), r#""{\"text\": \"a\"}""#),
            say(r#""done""#),
        ];
        let server = thread::spawn(move || {
            let mut from = BufReader::new(listener.accept().expect("a connection").0);
            answers.map(|answer| {
                let seen = request(&mut from).expect("a request");
                from.get_mut().write_all(&answer).expect("sent");
                String::from_utf8(seen).expect("text")
            })
        });
        let mut out = Vec::new();
        let model = Model::at(&url).expect("a model");
        let role = agent::Role::of(name.as_bytes()).expect("a role");
        let input = &b"Begin.\nerror: no\n"[..];
        agent::give(model, b"m", role, b"It adds.", input, &mut out).expect("written");
        let out = String::from_utf8(out).expect("text");
        assert_eq!(out.matches("\x1epropose {\"text\": \"a\"}\n").count(), 1);
        assert_eq!(out.matches("\x1epropose").count(), 1, "{out}");
        let seen = server.join().expect("the server ends");
        assert!(seen[0].contains("It adds.") && !seen[0].contains("propose"));
        assert!(seen[1].contains("no tool named") && seen[2].contains("error: no"));
    }
}

/// Spec `fitted-answers`: a message at a level is read with what that asks
/// for, and what was said before stays the same to the byte.
#[test]
fn a_level_goes_with_its_message() {
    let input = "one\n\x1equick two\n\x1edetailed three\n\x1eloud four\n\x1equick \nfive\n";
    let script = (0..4).map(|_| say(r#""x""#)).collect();
    let (out, seen) = talk_raw(input, &[], vec![script]);
    let last = |n: usize| {
        let text = String::from_utf8_lossy(&seen[0][n]).into_owned();
        text[text.rfind(r#"{"role": "user""#).expect("a message")..].to_string()
    };
    assert_eq!(
        seen[0].len(),
        4,
        "a level that is none and no words ask nothing"
    );
    let first = String::from_utf8_lossy(&seen[0][0]);
    assert!(first.contains("Begin an answer with its outcome"));
    assert!(last(0).contains(r#""one"}"#), "{}", last(0));
    assert!(last(1).contains(r#""two\n\n[not from the user: they are in a hurry."#));
    assert!(last(2).contains(r#""three\n\n[not from the user: they want the detail."#));
    assert!(last(3).contains(r#""five"}"#), "{}", last(3));
    let end = seen[0][0]
        .windows(2)
        .rposition(|w| w == b"}]")
        .expect("its end");
    assert_eq!(seen[0][0][..end], seen[0][1][..end]);
    assert_eq!(out.matches("no such level").count(), 1, "{out}");
    assert_eq!(
        out.matches("\x1eturn ").count(),
        6,
        "each ends its turn: {out}"
    );
}

/// The first line of an answer that corrects an earlier one is given apart,
/// however it comes; another line, and one too long, is text.
#[test]
fn a_correction_is_a_line_of_its_own() {
    let long = "x".repeat(400);
    for (answer, shown) in [
        (
            "[correction] 4 -> 5\nIt is 5.",
            "\x1ecorrection 4 -> 5\nIt is 5.\n",
        ),
        (
            "\n[correction]  4 -> 5 \n\n It is 5.",
            "\x1ecorrection 4 -> 5\nIt is 5.\n",
        ),
        ("[correction] 4 -> 5", "\x1ecorrection 4 -> 5\n"),
        ("[correction] a\u{1e}b\nc", "\x1ecorrection ab\nc\n"),
        ("[correction] ", "[correction]\n"),
        ("[corrected] 4", "[corrected] 4\n"),
        (
            "It is 5.\n[correction] 4 -> 5",
            "It is 5.\n[correction] 4 -> 5\n",
        ),
        (
            &format!("[correction] {long}\nc"),
            &format!("[correction] {long}\nc\n"),
        ),
    ] {
        for size in [1, 5, 1000] {
            let answer = stream(&pieces("content", answer, size), "stop");
            let (out, _) = talk_raw("one\n", TOOLS, vec![vec![answer]]);
            assert!(
                out.contains(&format!("\x1eready\n{shown}\x1eturn ")),
                "{size}: {out:?}"
            );
        }
    }
}

/// Spec `fitted-answers`, "What to explain" and "What to say next": the lines
/// that end an answer are given apart, however they come, and those that are
/// not at its end, too long or too many are not.
#[test]
fn what_may_come_next_ends_an_answer() {
    let long = "x".repeat(61);
    for (answer, shown) in [
        (
            "It is 5.\n\n[explain] C\u{f3}mo sale\n[explain]  Another way \n\n[reply] Now 6",
            "It is 5.\n\x1eexplain C\u{f3}mo sale\n\x1eexplain Another way\n\x1ereply Now 6\n",
        ),
        (
            "a\n[reply] b\n[explain] c\n",
            "a\n\x1eexplain c\n\x1ereply b\n",
        ),
        ("a\n\n[explain] b\nc", "a\n\n[explain] b\nc\n"),
        ("a [reply] b", "a [reply] b\n"),
        ("a\n[repl", "a\n[repl\n"),
        ("a\n[reply]", "a\n[reply]\n"),
        ("[reply] b", "[reply] b\n"),
        (
            "a\n[explain] 1\n[explain] 2\n[explain] 3\n[explain] 4\n[reply] 1\n[reply] 2",
            "a\n\x1eexplain 1\n\x1eexplain 2\n\x1eexplain 3\n\x1ereply 1\n",
        ),
        (&format!("a\n[explain] {long}\n[explain] b\t\u{7}c"), "a\n"),
        (
            "[correction] 4 -> 5\nIt is 5.\n[reply] b",
            "\x1ecorrection 4 -> 5\nIt is 5.\n\x1ereply b\n",
        ),
    ] {
        for size in [1, 5, 1000] {
            let answer = stream(&pieces("content", answer, size), "stop");
            let (out, _) = talk_raw("one\n", TOOLS, vec![vec![answer]]);
            assert!(
                out.contains(&format!("\x1eready\n{shown}\x1eturn ")),
                "{size}: {out:?}"
            );
        }
    }
}

/// Only on a page does the model read of them, and of charts, and never what
/// it wrote of them itself.
#[test]
fn a_page_asks_for_more_than_a_terminal() {
    let input = "one\n\x1equick two\n\x1edetailed three\n";
    let script = || {
        let first = say(r#""It is 5.\n\n[explain] How\n[reply] Now 6""#);
        vec![vec![first, say(r#""x""#), say(r#""x""#)]]
    };
    let (_, seen) = talk_raw(input, TOOLS, script());
    let last = String::from_utf8_lossy(&seen[0][2]);
    assert!(!last.contains("[explain]") && !last.contains("chart"));
    assert!(last.contains("in the language of the user's last message"));
    assert!(last.contains("the latest version of something"));
    let (out, seen) = talk_on_page(input, script());
    assert!(out.contains("It is 5.\n\x1eexplain How\n\x1ereply Now 6\n"));
    let last = String::from_utf8_lossy(&seen[0][2]);
    assert!(
        last.contains("```chart")
            && last.contains("```figure")
            && last.contains("```mermaid")
            && last.contains("never boxes joined by arrows")
            && last.contains("whose arrows each say what they do")
            && last.contains("If they speak of a drawing of yours")
            && last.contains("[reply]")
    );
    assert!(last.contains(r#""It is 5.""#), "{last}");
    assert!(!last.contains("Now 6"));
    // The language goes with each message, last of what does.
    assert_eq!(last.matches("in the language of their message").count(), 3);
    assert!(last.contains(r#""one\n\n[not from the user: write all of"#));
    // Nor is what a few sentences say drawn, and a model knows no day.
    assert_eq!(last.matches("with no title, drawing or slide").count(), 3);
    let date = std::process::Command::new("date")
        .args(["-u", "+Today is %F."])
        .output();
    let date = String::from_utf8(date.expect("date").stdout).expect("text");
    assert_eq!(last.matches(date.trim()).count(), 3, "{date}{last}");
    assert!(last.contains("the text alone") && last.contains("are quoted only if"));
    assert!(last.contains("at the step and over the time") && last.contains("you misread it"));
    // Of a quick message, and of no other.
    assert_eq!(last.matches("[explain]").count(), 1);
    let two = &last[last.find(r#""two"#).expect("it")..last.find(r#""three"#).expect("it")];
    assert!(two.contains("[explain]"));
}
