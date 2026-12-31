//! The JSON reader against anything a server may send, and the writer.

use proptest::prelude::*;
use rhizo_chat::json::{DEPTH, Error, Json, VALUES, WRITTEN, full, parse, parse_start};

fn read(text: &str) -> Json {
    parse(text.as_bytes()).unwrap_or_else(|e| panic!("{text}: {e:?}"))
}

fn written(value: &Json) -> String {
    let mut out = Vec::new();
    value.write(&mut out);
    String::from_utf8(out).expect("ASCII")
}

#[test]
fn it_is_written_as_python_writes_it() {
    for (text, python) in [
        (
            r#" {"a":[1,-0.50e+3,true,null],"b":{}} "#,
            r#"{"a": [1, -0.50e+3, true, null], "b": {}}"#,
        ),
        (
            "\"\u{e9}\u{1f600}\\/\\u001f\u{7f}\"",
            "\"\\u00e9\\ud83d\\ude00/\\u001f\u{7f}\"",
        ),
        (
            r#""\ud83d\ude00\ud83d x\ude00""#,
            r#""\ud83d\ude00\ud83d x\ude00""#,
        ),
        (r#""\ud83d\u0041""#, r#""\ud83dA""#),
        ("[]", "[]"),
    ] {
        assert_eq!(written(&read(text)), python);
    }
    let invalid = parse(b"\"\xff\xc3\xf5\x80\x80\x80\"").expect("its bytes are kept");
    assert_eq!(
        written(&invalid),
        r#""\ufffd\ufffd\ufffd\ufffd\ufffd\ufffd""#
    );
}

#[test]
fn what_is_no_json_is_refused() {
    for text in [
        "",
        " ",
        "{",
        "[1",
        "[1,]",
        "{\"a\"}",
        "{\"a\":}",
        "{a:1}",
        "{\"a\":1,}",
        "\"",
        "\"\\",
        "\"\\x\"",
        "\"\\u12\"",
        "\"\\u12g4\"",
        "\"\n\"",
        "01",
        "1.",
        ".5",
        "-",
        "+1",
        "1e",
        "nul",
        "truee",
        "1 2",
        "NaN",
    ] {
        assert_eq!(parse(text.as_bytes()), Err(Error::Syntax), "{text}");
    }
}

#[test]
fn nesting_and_values_have_a_bound() {
    let nested = |n: usize| "[".repeat(n) + &"]".repeat(n);
    assert!(parse(nested(DEPTH + 1).as_bytes()).is_ok());
    assert_eq!(parse(nested(DEPTH + 2).as_bytes()), Err(Error::Syntax));
    assert_eq!(parse(&vec![b'['; 4 << 20]), Err(Error::Syntax));
    let list = |n: usize| format!("[{}0]", "0,".repeat(n - 1));
    assert!(parse(list(VALUES - 1).as_bytes()).is_ok());
    assert_eq!(parse(list(VALUES).as_bytes()), Err(Error::TooMany));
    let members = format!("{{{}\"\":0}}", "\"\":0,".repeat(VALUES / 2));
    assert_eq!(parse(members.as_bytes()), Err(Error::TooMany));
}

#[test]
fn writing_stops_at_its_bound() {
    let worst = Json::List(vec![Json::Text(vec![0xff; 1 << 20]); 4]);
    let mut out = Vec::new();
    worst.write(&mut out);
    assert!(full(&out) && out.len() < WRITTEN + 1024, "{}", out.len());
}

fn any_json() -> impl Strategy<Value = Json> {
    let text = || {
        prop_oneof![
            any::<String>().prop_map(String::into_bytes),
            "[\\x00-\\x7f]{0,8}".prop_map(String::into_bytes)
        ]
    };
    let leaf = prop_oneof![
        Just(Json::Null),
        any::<bool>().prop_map(Json::Bool),
        "-?(0|[1-9][0-9]{0,20})(\\.[0-9]{1,9})?([eE][+-]?[0-9]{1,3})?"
            .prop_map(|n| Json::Number(n.into_bytes())),
        text().prop_map(Json::Text),
    ];
    leaf.prop_recursive(6, 64, 6, move |inner| {
        prop_oneof![
            prop::collection::vec(inner.clone(), 0..6).prop_map(Json::List),
            prop::collection::vec((text(), inner), 0..6).prop_map(Json::Object),
        ]
    })
}

proptest! {
    #[test]
    fn any_value_written_reads_back(value in any_json()) {
        let text = written(&value);
        prop_assert!(text.is_ascii());
        prop_assert_eq!(parse(text.as_bytes()), Ok(value));
    }

    #[test]
    fn any_bytes_are_read_or_refused(bytes in prop::collection::vec(any::<u8>(), 0..200)) {
        let (found, read) = parse_start(&bytes);
        prop_assert!(read <= bytes.len());
        if parse(&bytes).is_ok() {
            prop_assert!(found.is_some());
        }
    }

    /// Text made of what JSON is made of reaches further into the reader.
    #[test]
    fn near_json_is_read_or_refused(text in "([\\[\\]{},:\"\\\\u0-9a-fnrt. +-]|null|true|\\\\ud83d){0,80}") {
        if let Ok(value) = parse(text.as_bytes()) {
            prop_assert_eq!(parse(written(&value).as_bytes()), Ok(value));
        }
    }

    #[test]
    fn a_damaged_value_is_read_or_refused(
        value in any_json(),
        cut in any::<prop::sample::Index>(),
        hit in any::<prop::sample::Index>(),
        byte in any::<u8>(),
    ) {
        let mut text = written(&value).into_bytes();
        // Cut short, only a number is still a value.
        let short = parse(&text[..cut.index(text.len())]);
        prop_assert!(!matches!(short, Ok(Json::Text(_) | Json::List(_) | Json::Object(_))));
        let at = hit.index(text.len());
        text[at] = byte;
        let _ = parse(&text);
    }
}
