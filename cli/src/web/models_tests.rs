use super::*;
use crate::state::Dir;
use crate::web::{Asked, Board, By, Reply, Work};
use std::net::TcpListener;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

const GIB: u64 = 1 << 30;

/// A model server that gives, to a request for `path`, what `says` has for it.
/// Returns it, and how many it got.
fn server(says: impl Fn(&str) -> Option<String> + Send + 'static) -> (Server, Arc<AtomicUsize>) {
    raw(move |path, to| {
        let _ = match says(path) {
            Some(body) => write!(to, "HTTP/1.1 200 OK\r\n\r\n{body}"),
            None => write!(to, "HTTP/1.1 404 Not Found\r\n\r\n{{}}"),
        };
    })
}

/// One that does `f` with each request's path and connection.
fn raw(f: impl Fn(&str, &mut TcpStream) + Send + 'static) -> (Server, Arc<AtomicUsize>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/v1", listener.local_addr().unwrap());
    let asked = Arc::new(AtomicUsize::new(0));
    let count = Arc::clone(&asked);
    std::thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            count.fetch_add(1, Ordering::Relaxed);
            let head = Head::read(&mut BufReader::new(&stream)).unwrap().unwrap();
            f(head.request().unwrap().1, &mut stream);
        }
    });
    (Server::new(url).unwrap(), asked)
}

/// A program that tells the cards' memory, as `script` does.
fn program(name: &str, script: &str) -> &'static str {
    let name = format!("rhizo-cards-{name}-{}", std::process::id());
    let file = std::env::temp_dir().join(name);
    // By a process of its own: one that another test starts meanwhile would
    // hold a file open to write here, which then does not run.
    let made = Command::new("sh")
        .args([
            "-c",
            "printf '#!/bin/sh\\n%s\\n' \"$1\" > \"$0\" && chmod 700 \"$0\"",
        ])
        .args([file.as_os_str(), script.as_ref()])
        .status();
    assert!(made.unwrap().success());
    file.to_string_lossy().into_owned().leak()
}

fn models(server: Server, cards: &'static str) -> Models {
    Models {
        cards,
        ..Models::new(server, String::new(), "a".into())
    }
}

fn of<'a>(list: &'a Value, name: &str) -> &'a Value {
    let mut all = list["models"].as_array().unwrap().iter();
    all.find(|m| m["name"] == name)
        .unwrap_or_else(|| panic!("no {name}: {list}"))
}

/// Ollama's answers as its documentation has them, with a cloud model, one
/// that does not chat and one that calls no tools.
fn ollama(path: &str) -> Option<String> {
    let model = |name: &str, size: u64, more: Value| {
        let mut model = json!({
            "name": name, "model": name, "size": size, "digest": "a2af6cc3",
            "modified_at": "2026-10-03T23:34:03.409490317-07:00",
            "details": { "format": "gguf", "family": "gemma", "families": ["gemma"],
                "parameter_size": "4.3B", "quantization_level": "Q4_K_M" },
        });
        let more = more.as_object().unwrap().clone();
        model.as_object_mut().unwrap().extend(more);
        model
    };
    Some(match path {
        "/api/tags" => json!({ "models": [
            model("small", 2 * GIB, json!({ "capabilities": ["completion", "tools"] })),
            model("half", 6 * GIB, json!({ "capabilities": ["completion"] })),
            model("middle", 8 * GIB, json!({})),
            model("large", 40 * GIB, json!({})),
            model("cloud", 384, json!({ "remote_host": "https://ollama.com:443" })),
            model("odd", 384, json!({ "remote_host": { "at": 1 } })),
            model("embed", GIB, json!({ "capabilities": ["embedding"] })),
        ] })
        .to_string(),
        "/api/ps" => json!({ "models": [{
            "name": "half", "model": "half", "size": 8 * GIB, "size_vram": 4 * GIB,
            "expires_at": "2026-10-17T16:33:17.814722-07:00", "context_length": 4096,
        }] })
        .to_string(),
        _ => return None,
    })
}

/// Spec `web-models`, "Ollama" and "Two that do not fit together".
#[test]
fn ollama_tells_what_is_there_and_what_is_loaded() {
    let one = program("ollama", "echo '0, NVIDIA, RTX, 16384, 6144'");
    let (server, _) = server(ollama);
    let list = models(server, one).list();
    assert_eq!(
        (&list["kind"], &list["given"]),
        (&json!("ollama"), &json!("a"))
    );
    assert_eq!(list["models"].as_array().unwrap().len(), 6, "{list}");
    assert_eq!(list["cards"], json!({ "total": 16 * GIB, "free": 6 * GIB }));
    let small = of(&list, "small");
    assert_eq!(small["size"], 2 * GIB);
    assert_eq!(small["parameters"], "4.3B");
    assert_eq!(small["quantization"], "Q4_K_M");
    let tools = ["small", "half", "middle"].map(|n| of(&list, n)["tools"].clone());
    assert_eq!(tools, [json!(true), json!(false), Value::Null]);
    let loaded = json!({ "size": 8 * GIB, "card": 4 * GIB, "context": 4096,
        "until": "2026-10-17T16:33:17.814722-07:00" });
    for (name, fits, is, hosted) in [
        ("small", "yes", &Value::Null, false),
        ("half", "unknown", &loaded, false),
        ("middle", "beside", &Value::Null, false),
        ("large", "larger", &Value::Null, false),
        ("cloud", "unknown", &Value::Null, true),
        ("odd", "unknown", &Value::Null, true),
    ] {
        let model = of(&list, name);
        assert_eq!(model["fits"], fits, "{name}");
        assert_eq!(&model["loaded"], is, "{name}");
        assert_eq!(model["hosted"], hosted, "{name}");
    }
}

/// What a model took when it was loaded counts more than our guess.
#[test]
fn a_model_seen_loaded_is_known_better() {
    let model = Model {
        size: Some(2 * GIB),
        ..Model::default()
    };
    let cards = Some(Cards {
        total: 16 * GIB,
        free: 6 * GIB,
    });
    assert_eq!(fits(&model, None, cards), "yes");
    assert_eq!(fits(&model, Some(7 * GIB), cards), "beside");
    assert_eq!(fits(&model, Some(17 * GIB), cards), "larger");
    assert_eq!(fits(&model, None, None), "unknown");
    assert_eq!(fits(&Model::default(), None, cards), "unknown", "no size");

    // `half` is loaded in the first answer only.
    let (server, _) = {
        let asked = AtomicUsize::new(0);
        server(move |path| match path {
            "/api/ps" if asked.fetch_add(1, Ordering::Relaxed) > 0 => {
                Some(r#"{"models":[]}"#.into())
            }
            path => ollama(path),
        })
    };
    // Our guess for it, 8.2 GiB, is more than what it took.
    let models = models(server, program("took", "echo '0, RTX, 16384, 8192'"));
    let mut last = Last::default();
    assert_eq!(of(&models.read(&mut last), "half")["fits"], "unknown");
    assert_eq!(of(&models.read(&mut last), "half")["fits"], "yes");
}

/// A task may only have a model that the server has, on this computer, by
/// the name that the page shows.
#[test]
fn a_model_is_chosen_from_the_list() {
    let names = |path: &str| match path {
        "/v1/models" => Some(r#"{"data":[{"id":"one"},{"id":"a\u001b"}]}"#.into()),
        _ => None,
    };
    let names = models(server(names).0, "/nowhere");
    assert_eq!(names.choose("one"), Ok("one".into()));
    assert_eq!(names.choose(r"a\u{1b}"), Ok("a\u{1b}".into()));
    let ollama = models(server(ollama).0, "/nowhere");
    assert_eq!(ollama.choose("small"), Ok("small".into()));
    for (name, why) in [
        ("embed", "does not have"),
        ("nobody's", "does not have"),
        ("", "does not have"),
        ("cloud", "this computer"),
        ("odd", "this computer"),
    ] {
        assert!(ollama.choose(name).unwrap_err().contains(why), "{name}");
    }
}

/// Spec `web-models`, "A server that only tells names". One that answers
/// Ollama's list and not what is loaded, as `llama-server` may, is such.
#[test]
fn a_server_may_only_tell_names() {
    for also in [false, true] {
        let (server, _) = server(move |path| match path {
            "/v1/models" => Some(r#"{"data":[{"id":"one"},{"id":3},{"id":"two"}]}"#.into()),
            "/api/tags" if also => Some(r#"{"models":[{"name":"one","size":""}]}"#.into()),
            _ => None,
        });
        let list = models(server, "/nowhere").list();
        assert_eq!(list["kind"], "names");
        let names = list["models"].as_array().unwrap().iter();
        assert_eq!(
            names.map(|m| &m["name"]).collect::<Vec<_>>(),
            ["one", "two"]
        );
        assert_eq!(of(&list, "one")["size"], Value::Null);
        assert_eq!(of(&list, "one")["fits"], "unknown");
    }
}

/// Spec `web-models`, "A hostile answer".
#[test]
fn a_hostile_answer_is_bounded_text() {
    let many = |path: &str| {
        let models: Vec<_> = (0..2000)
            .map(|i| json!({ "name": format!("m{i}") }))
            .collect();
        (path != "/v1/models").then(|| json!({ "models": models }).to_string())
    };
    let list = models(server(many).0, "/nowhere").list();
    assert_eq!(list["models"].as_array().unwrap().len(), MAX_MODELS);
    assert_eq!(list["cut"], true);

    let odd = |path: &str| {
        let long = "x".repeat(MAX_NAME + 1);
        let odd = json!([
            { "name": "<b>\u{1b}[2J\u{202e}\n", "size": u64::MAX, "details": 5,
                "capabilities": "completion" },
            { "name": long }, { "name": "" }, { "name": null }, 7, null,
            { "name": "neg", "size": -1, "details": { "parameter_size": long } },
        ]);
        let loaded = json!([
            { "name": "neg", "size": 5, "size_vram": 900, "context_length": "x", "expires_at": 1 },
            { "name": "nobody's", "size": 5 }, { "name": "neg" }, 7,
        ]);
        match path {
            "/api/tags" => Some(json!({ "models": odd }).to_string()),
            "/api/ps" => Some(json!({ "models": loaded }).to_string()),
            _ => None,
        }
    };
    let list = models(server(odd).0, "/nowhere").list();
    assert_eq!(list["models"].as_array().unwrap().len(), 2, "{list}");
    let odd = of(&list, r"<b>\u{1b}[2J\u{202e}\u{a}");
    assert_eq!((&odd["size"], &odd["tools"]), (&Value::Null, &Value::Null));
    let neg = of(&list, "neg");
    assert_eq!(neg["parameters"].as_str().unwrap().len(), MAX_NAME);
    let loaded = json!({ "size": 5, "card": 5, "context": null, "until": "" });
    assert_eq!(neg["loaded"], loaded);
}

/// A server that sends without end, says nothing or is no server at all has
/// no models, in the time that all of them have.
#[test]
fn a_server_that_does_not_answer_is_left() {
    let endless = raw(|_, to| {
        let _ = write!(to, "HTTP/1.1 200 OK\r\n\r\n[");
        while to.write_all(&[b' '; 1 << 16]).is_ok() {}
    });
    let drips = raw(|_, to| {
        while to.write_all(b"H").is_ok() {
            std::thread::sleep(Duration::from_millis(50));
        }
    });
    let redirects = raw(|_, to| {
        let _ = write!(
            to,
            "HTTP/1.1 302 Found\r\nLocation: http://127.0.0.1/\r\n\r\n"
        );
    });
    let closes = raw(|_, _| {});
    let nobody = TcpListener::bind("127.0.0.1:0").unwrap();
    let nobody = format!("http://{}", nobody.local_addr().unwrap());
    let nobody = Server::new(nobody).unwrap();
    for server in [endless.0, drips.0, redirects.0, closes.0, nobody] {
        let (say, said) = mpsc::channel();
        std::thread::spawn(move || say.send(models(server, "/nowhere").list()));
        let list = said.recv_timeout(Duration::from_secs(60)).expect("left");
        assert_eq!(
            (&list["kind"], &list["models"]),
            (&json!("none"), &json!([]))
        );
    }
}

/// Whoever asks again soon gets the same, and the server is not asked.
#[test]
fn a_list_is_given_again_for_a_while() {
    let (server, asked) = server(ollama);
    let models = models(server, "/nowhere");
    let first = models.list();
    assert_eq!(models.list(), first);
    // A machine that stops for longer asks it again.
    let fresh = lock(&models.last).read.as_ref().unwrap().0.elapsed() < FRESH;
    assert!(!fresh || asked.load(Ordering::Relaxed) == 2);
}

/// Spec `web-models`, "No card that is known".
#[test]
fn the_cards_are_added_or_not_known() {
    let mib = |total: u64, free: u64| {
        Some(Cards {
            total: total << 20,
            free: free << 20,
        })
    };
    for (name, script, said) in [
        (
            "two",
            "printf '0, A, 100, 40\\n1, B, 200, 50\\n'",
            mib(300, 90),
        ),
        ("none", "true", None),
        ("words", "echo '0, A, [N/A], [N/A]'", None),
        ("some", "printf '0, A, 100, 40\\n1, B, 200, [N/A]\\n'", None),
        ("huge", "echo '0, A, 99999999999999999, 1'", None),
        ("short", "echo '5, 5'", mib(5, 5)),
        ("one", "echo 5", None),
        ("endless", "yes '0, A, 100, 40'", None),
        ("stuck", "echo '0, A, 100, 40'; sleep 600", None),
    ] {
        let (say, got) = mpsc::channel();
        let program = program(name, script);
        std::thread::spawn(move || say.send(cards(program)));
        let got = got.recv_timeout(Duration::from_secs(60)).expect("left");
        assert_eq!(got, said, "{name}");
    }
    assert_eq!(cards("/nowhere"), None);
}

/// The cards of this computer say nothing of another's.
#[test]
fn another_computer_has_other_cards() {
    let models = |url: &str| Models::new(Server::new(url.into()).unwrap(), url.into(), "a".into());
    assert!(models("http://127.0.0.1:1").here);
    // An address of documentation: nobody's.
    assert!(!models("http://192.0.2.1:1").here);
}

/// A state directory of its own, and what a page there starts tasks with: a
/// server with two models, `one` and `two`.
fn work(name: &str) -> (Dir, Arc<Work>) {
    let names = |path: &str| {
        let names = r#"{"data":[{"id":"one"},{"id":"two"}]}"#;
        (path == "/v1/models").then(|| names.to_string())
    };
    let dir = std::env::temp_dir().join(format!("rhizo-models-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let dir = Dir(dir);
    dir.create().unwrap();
    let work = Work {
        dir: dir.clone(),
        board: Arc::new(Board::default()),
        agent: Some((
            models(server(names).0, "/nowhere"),
            crate::args::Agent::Bare,
        )),
        steps: None,
        starting: Mutex::default(),
        sweeping: Mutex::default(),
        confirm: Default::default(),
        python: std::sync::OnceLock::new(),
        doors: Vec::new(),
    };
    (dir, Arc::new(work))
}

/// What pages get of the tasks, and the host's records.
fn told(work: &Work) -> (String, String) {
    let logs = std::fs::read_dir(crate::audit::dir(&work.dir.0));
    let logs = logs.into_iter().flatten().flatten();
    let text = logs.filter_map(|f| std::fs::read_to_string(f.path()).ok());
    (
        lock(&work.board.tasks).whole(Instant::now()).0,
        text.collect(),
    )
}

/// Spec `web-models`, "Choosing a model" and "A record of each action": the
/// record is there before the agent, and without it there is no task.
#[test]
fn a_task_with_a_chosen_model_is_recorded_first() {
    let (dir, work) = work("chosen");
    assert!(work.new_with("Hi".into(), "three").is_err());
    let audit = crate::audit::dir(&dir.0);
    assert!(!audit.exists(), "nothing was done, nothing is recorded");

    // The log cannot be written: a file is where it goes.
    std::fs::write(&audit, "").unwrap();
    assert!(work.new_with("Hi".into(), "two").is_err());
    let (tasks, _) = told(&work);
    assert!(!tasks.contains("Hi"), "{tasks}");
    std::fs::remove_file(&audit).unwrap();

    let id = work.new_with("Hi".into(), "two").unwrap()["task"].clone();
    let (tasks, records) = told(&work);
    assert!(tasks.contains(r#""model":"two""#), "{tasks}");
    let record = json!({ "kind": "task-model", "task": id, "model": "two" });
    assert!(records.contains(&record.to_string()), "{records}");
    let _ = std::fs::remove_dir_all(&dir.0);
}

/// Spec `fitted-answers`, "Level of detail of a message": somebody of a local
/// network says it as the owner does, and a level there is not is refused.
#[test]
fn a_message_says_one_of_the_levels() {
    let (dir, work) = work("level");
    let id = work.board.with(|t| t.new_task("Hi", Instant::now()));
    let id = id.unwrap();
    let say = |level: Value, name: Option<&str>| {
        let command = json!({ "do": "say", "task": id, "text": "Go on", "level": level });
        let by = By {
            session: Default::default(),
            here: name.is_none(),
            name: name.map(String::from),
        };
        match work.answer(&Asked::Do(command, by)) {
            Reply::Whole { status, .. } => status,
            Reply::Lines(_) => 0,
        }
    };
    for name in [None, Some("Ana")] {
        for level in ["quick", "normal", "detailed"] {
            assert_eq!(say(level.into(), name), 200, "{level}");
        }
        assert_eq!(say(Value::Null, name), 200);
        for wrong in ["loud".into(), "".into(), 1.into(), json!(["quick"])] {
            assert_eq!(say(wrong, name), 400);
        }
    }
    let _ = std::fs::remove_dir_all(&dir.0);
}

/// Spec `web-models`, "A model changed", "While it answers" and "No room for
/// the record".
#[test]
fn the_model_of_a_task_changes_between_questions() {
    let (dir, work) = work("changed");
    // In the place of the gate: it changes one, and refuses the next.
    let gate = std::os::unix::net::UnixListener::bind(dir.gate_socket()).unwrap();
    let (say, asked) = mpsc::channel::<Value>();
    std::thread::spawn(move || {
        for reply in [r#"{"port":1,"path":"a secret"}"#, r#"{"why":"answering"}"#] {
            let (mut to, _) = gate.accept().unwrap();
            let mut line = String::new();
            std::io::BufRead::read_line(&mut BufReader::new(&to), &mut line).unwrap();
            say.send(serde_json::from_str(&line).unwrap()).unwrap();
            writeln!(to, "{reply}").unwrap();
        }
    });
    let now = Instant::now();
    let hear = |id, cell, data: &str| {
        let data = data.as_bytes().to_vec();
        let message = rhizo_control::Message::Output { cell, data };
        work.board.with(|t| t.hear(id, message, now));
    };
    let ready = "\x1eready\n";
    let joined = work.board.with(|t| t.join(9, now)).unwrap();
    hear(joined, 9, ready);
    let why = work.change(joined, "one").unwrap_err();
    assert!(why.contains("not started from this page"), "{why}");

    let id = work.board.with(|t| t.new_task("Hi", now)).unwrap();
    work.board.with(|t| {
        t.model(id, "a", now);
        t.started(id, 7, "a secret", crate::web::tasks::Tools::Afresh, now)
    });
    hear(id, 7, ready);
    assert!(work.change(id, "two").unwrap_err().contains("answering"));
    hear(id, 7, "\x1eturn model_ns=1 agent_ns=1\n");

    let audit = crate::audit::dir(&dir.0);
    std::fs::write(&audit, "").unwrap();
    assert!(work.change(id, "two").is_err());
    assert!(asked.try_recv().is_err(), "the gate was asked");
    assert!(told(&work).0.contains(r#""model":"a""#));
    std::fs::remove_file(&audit).unwrap();

    assert_eq!(work.change(id, "two"), Ok(json!({})));
    let ask = asked.recv().unwrap();
    assert_eq!(
        [&ask["do"], &ask["path"], &ask["model"]],
        ["model", "a secret", "two"]
    );
    let (tasks, records) = told(&work);
    assert!(tasks.contains(r#""model":"two""#), "{tasks}");
    let record = json!({ "kind": "task-model", "task": id, "model": "two", "before": "a" });
    assert!(records.contains(&record.to_string()), "{records}");

    // The gate knows better: it is said, and recorded.
    assert_eq!(work.change(id, "one"), Err("answering".into()));
    let (tasks, records) = told(&work);
    assert!(tasks.contains(r#""model":"two""#), "{tasks}");
    let record = json!({ "kind": "task-model-kept", "task": id, "model": "two" });
    assert!(records.contains(&record.to_string()), "{records}");

    let said = lock(&work.board.tasks).conversation(id).unwrap();
    assert_eq!(said.matches(r#""kind":"model""#).count(), 1, "{said}");
    for told in [&tasks, &records, &said] {
        assert!(!told.contains("a secret"), "{told}");
    }
    let _ = std::fs::remove_dir_all(&dir.0);
}

/// Spec `web-models`, "Not used", "Without the number", "Something changed
/// meanwhile" and "A record of each action".
#[test]
fn a_model_is_unloaded() {
    let (dir, mut work) = work("unloaded");
    // One that says that it unloads what it is asked to, once.
    let there = Arc::new(Mutex::new(vec!["one:latest", "two"]));
    let left = Arc::clone(&there);
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/v1", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            let mut from = BufReader::new(stream.try_clone().unwrap());
            let head = Head::read(&mut from).unwrap().unwrap();
            let length = head.header("content-length").unwrap().parse().unwrap();
            let mut body = vec![0; length];
            from.read_exact(&mut body).unwrap();
            let mut left = lock(&left);
            let list = |names: &[&str]| {
                let one = |n: &&str| json!({ "name": n, "size": GIB, "size_vram": GIB });
                json!({ "models": names.iter().map(one).collect::<Vec<_>>() })
            };
            let answer = match head.request().unwrap() {
                ("GET", "/api/tags", _) => list(&["one:latest", "two", "three"]),
                ("GET", "/api/ps", _) => list(&left),
                ("POST", "/api/generate", _) => {
                    let asked: Value = serde_json::from_slice(&body).unwrap();
                    assert_eq!(asked["keep_alive"], 0);
                    assert!(asked["prompt"].is_null());
                    let before = left.len();
                    left.retain(|n| asked["model"] != *n);
                    let why = ["stop", "unload"][usize::from(left.len() < before)];
                    json!({ "done": true, "done_reason": why })
                }
                other => panic!("{other:?}"),
            };
            let _ = write!(stream, "HTTP/1.1 200 OK\r\n\r\n{answer}");
        }
    });
    Arc::get_mut(&mut work).unwrap().agent.as_mut().unwrap().0 =
        models(Server::new(url).unwrap(), "/nowhere");
    let now = Instant::now();
    let session = [1; 32];
    let unload = |name: &str, number: Option<&str>| work.unload(name, number, session);
    let hear = |id, data: &str| {
        let data = data.as_bytes().to_vec();
        let message = rhizo_control::Message::Output { cell: 7, data };
        work.board.with(|t| t.hear(id, message, now));
    };

    assert!(
        unload("three", None)
            .unwrap_err()
            .contains("not have it loaded")
    );
    let new = |name: &str| {
        let id = work.board.with(|t| t.new_task(name, now)).unwrap();
        work.board.with(|t| {
            t.model(id, "one", now);
            t.started(id, 7, "p", crate::web::tasks::Tools::Afresh, now)
        });
        hear(id, "\x1eready\n");
        id
    };
    let first = new("First");
    let why = unload("one:latest", None).unwrap_err();
    assert!(why.contains("answering in “First”"), "{why}");
    hear(first, "\x1eturn model_ns=1 agent_ns=1\n");

    // Nobody uses this one, so it goes at once. Its record comes first.
    let audit = crate::audit::dir(&dir.0);
    std::fs::write(&audit, "").unwrap();
    assert!(unload("two", None).is_err());
    assert_eq!(lock(&there).len(), 2);
    std::fs::remove_file(&audit).unwrap();
    assert_eq!(unload("two", None), Ok(json!({})));
    assert_eq!(*lock(&there), ["one:latest"]);
    let list = work.agent.as_ref().unwrap().0.list();
    assert_eq!(of(&list, "two")["loaded"], Value::Null, "an old list");

    let number = |got: Value| got["confirm"].as_str().unwrap().to_string();
    let asked = unload("one:latest", None).unwrap();
    let user = |id: u32, name: &str, known| json!({ "task": id, "name": name, "known": known });
    assert_eq!(asked["tasks"], json!([user(first, "First", true)]));
    // One more came, whose model nobody knows.
    let joined = work.board.with(|t| t.join(9, now)).unwrap();
    let again = unload("one:latest", Some(&number(asked))).unwrap();
    let name = again["tasks"][1]["name"].as_str().unwrap();
    assert_eq!(again["tasks"][1], user(joined, name, false));
    assert_eq!(lock(&there).len(), 1, "unloaded without its number");
    assert_eq!(unload("one:latest", Some(&number(again))), Ok(json!({})));
    assert!(lock(&there).is_empty());
    let (_, records) = told(&work);
    let record = json!({ "kind": "model-unload", "model": "one:latest", "tasks": [first, joined] });
    assert!(records.contains(&record.to_string()), "{records}");
    let _ = std::fs::remove_dir_all(&dir.0);
}
