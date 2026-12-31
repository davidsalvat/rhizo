use super::super::tasks::{Right, all};
use super::*;

fn counts(task: usize, round: usize, side: usize, end: End) -> Counts {
    Counts {
        task,
        round,
        side,
        end,
        seconds: [10.0, 8.0],
        tokens: Some((100, 10)),
        requests: 3,
        reviews: 0,
        calls: 2,
        repeated: 0,
        failures: 0,
    }
}

/// Three rounds in which `a` tasks are better on the first side and `b` on the
/// second; five are the same on both.
fn made_up(a: usize, b: usize) -> Vec<Counts> {
    let better = |task: usize| (task < a).then_some(0).or((task < a + b).then_some(1));
    let mut done = Vec::new();
    for (task, round, side) in order(&(0..a + b + 5).collect::<Vec<_>>(), 3, 2) {
        let wrong = round == 1 && better(task).is_some_and(|s| s != side);
        done.push(counts(
            task,
            round,
            side,
            if wrong { End::Wrong } else { End::Right },
        ));
    }
    done
}

fn names() -> [String; 2] {
    ["old".into(), "new".into()]
}

#[test]
fn a_side_is_better_only_by_the_rule() {
    for (a, b, better) in [
        (9, 1, "**old**"),
        (3, 12, "**new**"),
        (8, 2, "no difference shown"),
        (0, 0, "no difference shown"),
    ] {
        let text = table(&made_up(a, b), &names(), &[], 8);
        let line = text.lines().find(|l| l.starts_with("Better:")).unwrap();
        assert!(
            line.starts_with(&format!("Better: {better} ({a} tasks against {b},")),
            "{line}"
        );
    }
    let close = |p: f64, other: f64| (p - other).abs() < 1e-12;
    assert!(close(chance(9, 1), 22.0 / 1024.0) && close(chance(1, 9), chance(9, 1)));
    assert!(close(chance(5, 5), 1.0) && close(chance(0, 0), 1.0));
}

#[test]
fn a_run_that_is_stopped_compares_what_both_sides_have() {
    let mut done = made_up(0, 0);
    // The second side has not come to a task yet.
    done.push(counts(3, 3, 0, End::Right));
    assert_eq!(
        better(&done, |c| f64::from(u8::from(c.end == End::Right))),
        [0, 0]
    );
}

#[test]
fn every_round_has_each_task_once_for_each_side() {
    let all = order(&[4, 7, 9], 3, 2);
    assert_eq!(all.len(), 18);
    assert_eq!(
        all[..6],
        [
            (4, 0, 0),
            (4, 0, 1),
            (7, 0, 1),
            (7, 0, 0),
            (9, 0, 0),
            (9, 0, 1)
        ]
    );
    assert_eq!(
        all[6],
        (4, 1, 1),
        "and the first side changes with the round"
    );
    assert_eq!(all.iter().collect::<BTreeSet<_>>().len(), 18);
    assert_eq!(order(&[4, 7], 1, 1), [(4, 0, 0), (7, 0, 0)]);
}

fn exchange(messages: &Value, answer: &str, tokens: Option<(u64, u64)>) -> Exchange {
    Exchange {
        request: json!({"model": "m", "messages": messages}).to_string(),
        status: 200,
        answer: answer.into(),
        tokens,
        ..Exchange::default()
    }
}

fn pieces(text: &[&str]) -> String {
    let piece = |t: &&str| {
        format!(
            "data: {}\n\n",
            json!({"choices": [{"delta": {"content": t}}]})
        )
    };
    text.iter().map(piece).collect::<String>() + "data: [DONE]\n\n"
}

#[test]
fn a_conversation_is_counted_from_what_the_relay_saw() {
    let tasks = all();
    let task = &tasks[0];
    let Right::Number(right) = &task.right else {
        panic!()
    };
    let call = |code: &str| {
        let left = code.len(); // as another number each time
        let arguments = json!({"code": code, "calls_left": left}).to_string();
        let function = json!({"name": "run_js", "arguments": arguments});
        json!({"role": "assistant", "content": null, "tool_calls": [{"id": "1", "function": function}]})
    };
    let result = |text: &str| json!({"role": "tool", "content": text});
    let said = json!([
        {"role": "system", "content": "Error: none, this is no result"}, {"role": "user", "content": task.question},
        call("a + b"), result("ReferenceError: a is not defined\n"),
        call("a+b"), result("error: no such tool"),
        call("f()"), result("1\n[stopped after 10 seconds; variables and files are kept]"),
        call("g()"), result("Traceback (most recent call last):\n  File\nKeyError: 1"),
        call("h()"), result("The Error: 12 is fine\n5902"),
    ]);
    let refused = Exchange {
        status: 500,
        answer: "error parsing tool call".into(),
        ..exchange(&json!([]), "", Some((5, 0)))
    };
    let last = exchange(&said, &pieces(&["So\nANS", "WER: ", right]), Some((70, 7)));
    let seen = [refused, last];
    let of = |seen: &[Exchange], late| Counts::of((task, 1, 0), seen, [9.0, 7.0], late, |_| None);
    let c = of(&seen, false);
    assert_eq!(
        (c.end, c.requests, c.tokens),
        (End::Right, 2, Some((75, 7)))
    );
    assert_eq!((c.calls, c.repeated, c.failures), (5, 1, 5));
    assert_eq!(of(&seen, true).end, End::Late);
    let ends = |text: &str| of(&[exchange(&json!([]), text, None)], false);
    assert_eq!(ends(&pieces(&["ANSWER: 1"])).end, End::Wrong);
    assert_eq!(ends(&pieces(&["It is ", right])).end, End::Unsaid);
    assert_eq!(ends(&pieces(&["ANSWER: 1"])).tokens, None, "not told");
    let whole = json!({"choices": [{"message": {"content": format!("ANSWER: {right}")}}]});
    assert_eq!(ends(&whole.to_string()).end, End::Right);
    assert_eq!(of(&[], false).end, End::Unsaid);
}

#[test]
fn a_run_goes_on_after_the_last_conversation_that_ended() {
    let dir = std::env::temp_dir().join(format!("rhizo-counts-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    let what = json!({"model": "m", "sides": ["a", "b"]});
    let mut log = Log::open(&dir, &what).unwrap();
    let mut late = counts(2, 0, 1, End::Late);
    late.tokens = None;
    log.add(counts(1, 0, 0, End::Unsaid)).unwrap();
    log.add(late).unwrap();
    // Stopped while it wrote one.
    let whole = fs::read(&log.path).unwrap();
    fs::write(&log.path, [&whole[..], b"{\"task\": 3, \"rou"].concat()).unwrap();
    let again = Log::open(&dir, &what).unwrap();
    assert_eq!(again.done, log.done);
    assert!(again.has((1, 0, 0)) && again.has((2, 0, 1)) && !again.has((3, 0, 0)));
    assert_eq!(fs::read(&again.path).unwrap(), whole);
    let other = Log::open(&dir, &json!({"model": "n"})).unwrap();
    assert!(other.done.is_empty() && other.path != again.path);
    fs::write(&other.path, "{}\n").unwrap();
    assert!(
        Log::open(&dir, &json!({"model": "n"})).is_err(),
        "nothing of another's is lost"
    );
    fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_conversation_that_was_not_right_can_be_read() {
    let path = std::env::temp_dir().join(format!("rhizo-kept-{}/02.txt", std::process::id()));
    let seen = [exchange(&json!([]), "data: x", None)];
    keep(&path, &all()[1], &seen).unwrap();
    let text = fs::read_to_string(&path).unwrap();
    for part in [
        &*all()[1].question,
        "1759",
        &seen[0].request,
        "status 200",
        "data: x",
    ] {
        assert!(text.contains(part), "{part}");
    }
    fs::remove_dir_all(path.parent().unwrap()).unwrap();
}

#[test]
fn the_table_has_a_column_for_each_side() {
    let mut done = made_up(1, 0);
    done[0].tokens = None;
    let text = table(&done, &names(), &all(), 30);
    for line in [
        "| | old | new |",
        "| Conversations | 18 | 18 |",
        "| right | 18 | 17 |",
        "| wrong | 0 | 1 |",
        "| Seconds, median | 10.0 | 10.0 |",
        "| Tokens read and written | not told | 1800 and 180 |",
        "| Requests, median (limit 30) | 3.0 | 3.0 |",
        "| 2 digits of a power | 3 of 3 | 3 of 3 |",
    ] {
        assert!(text.contains(line), "{line} in\n{text}");
    }
    let one = table(&[counts(1, 0, 0, End::Right)], &names()[..1], &all(), 8);
    assert!(
        !one.contains("Better") && one.contains("| 1 primes | 1 of 1 |"),
        "{one}"
    );
}

#[test]
fn a_review_is_a_request_of_its_own_kind() {
    let last =
        |text: &str| json!([{"role": "user", "content": "q"}, {"role": "user", "content": text}]);
    let seen = [
        exchange(
            &last("Stop for a moment and review this work as a senior colleague would."),
            &pieces(&["ANSWER: no"]),
            None,
        ),
        exchange(
            &last("A review of your work so far, not from the user:\nlook"),
            &pieces(&["ANSWER: 1"]),
            None,
        ),
    ];
    let c = Counts::of((&all()[0], 0, 0), &seen, [1.0, 1.0], false, |_| None);
    assert_eq!((c.requests, c.reviews, c.end), (2, 1, End::Wrong));
}
