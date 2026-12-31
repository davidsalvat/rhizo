use super::*;

fn args(text: &str) -> Vec<String> {
    text.split_whitespace().map(Into::into).collect()
}

fn sides(o: &Options) -> String {
    let all: Vec<_> = o.sides.iter().map(|(w, t)| format!("{w} {t}")).collect();
    all.join(", ")
}

#[test]
fn options_name_a_model_and_what_to_compare() {
    let o = parse(&args(
        "--llm http://127.0.0.1:11434/api/ --model gpt-oss:20b",
    ))
    .unwrap();
    assert_eq!(o.llm, ("127.0.0.1:11434".into(), "api".into()));
    assert_eq!(
        (sides(&o), o.rounds, o.only.len(), o.whole),
        ("own bun".into(), 3, 30, true)
    );
    let two = "--llm http://h --model m --words a --words own --rounds 1 --only 5,12 --accel tcg";
    let o = parse(&args(two)).unwrap();
    assert_eq!(
        (o.llm.0.as_str(), o.rounds, o.accel),
        ("h:80", 1, Accel::Tcg)
    );
    assert_eq!(
        (sides(&o), o.only, o.whole),
        ("a bun, own bun".into(), vec![5, 12], false)
    );
    for (options, expected) in [
        ("--tools python", "own python"),
        ("--tools bun --tools python", "own bun, own python"),
        ("--words a --words b --tools python", "a python, b python"),
    ] {
        let o = parse(&args(&format!("--llm http://h --model m {options}"))).unwrap();
        assert_eq!(sides(&o), expected);
    }
    let odd = parse(&args("--llm http://h --model m --only odd"))
        .unwrap()
        .only;
    assert_eq!((odd.len(), odd[14]), (15, 29));
    for bad in [
        "--model m",
        "--llm http://h",
        "--llm h:1 --model m",
        "--llm http://h --model m --only 31",
        "--llm http://h --model m --only 0",
        "--llm http://h --model m --rounds 0",
        "--llm http://h --model m --words a --words b --words c",
        "--llm http://h --model m --tools none",
        "--llm http://h --model m --words a --words b --tools bun --tools python",
        "--llm http://h --model m --model",
        "--llm http://h --model m --side a",
    ] {
        assert!(parse(&args(bad)).is_err(), "{bad}");
    }
}

#[test]
fn the_agents_limit_of_requests_is_known() {
    assert!(limit(&agent().unwrap()).unwrap() >= 8);
    assert_eq!(limit("/// x\npub const STEPS: u32 = 30;\n"), Some(30));
}

#[test]
fn files_are_written_in_parts_that_fit() {
    let long = "é1".repeat(20_000);
    let files = [
        ("a/b".to_string(), long.clone()),
        ("empty".to_string(), String::new()),
    ];
    let calls = writes(&files);
    let of = |i: usize, name: &str| calls[i]["arguments"][name].clone();
    assert_eq!(calls.len(), 4);
    assert_eq!(
        [0, 1, 2, 3].map(|i| of(i, "append")),
        [false, true, true, false].map(Value::from)
    );
    assert_eq!(
        (of(0, "path"), of(3, "path")),
        ("/task/a/b".into(), "/task/empty".into())
    );
    let parts = [0, 1, 2].map(|i| of(i, "content").as_str().unwrap().to_string());
    assert_eq!(parts.concat(), long);
}

#[test]
fn times_are_told_in_minutes_and_hours() {
    assert_eq!(
        [time(1.0), time(3_540.0), time(3_601.0)],
        ["1 min", "59 min", "1 h 1 min"]
    );
}
