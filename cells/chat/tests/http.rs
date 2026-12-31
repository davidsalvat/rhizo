//! The HTTP reader against anything a server may send, however it is split.

use proptest::prelude::*;
use rhizo_chat::http::{BODY, Failure, HEAD, Head, head};
use std::io::{self, BufRead, BufReader, Read};

/// Gives `bytes` in pieces of the sizes `cuts` names in turn, then the end.
struct Pieces<'a> {
    bytes: &'a [u8],
    cuts: Vec<usize>,
    next: usize,
}

impl Read for Pieces<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let cut = self.cuts[self.next % self.cuts.len()];
        self.next += 1;
        let n = cut.min(self.bytes.len()).min(buf.len());
        buf[..n].copy_from_slice(&self.bytes[..n]);
        self.bytes = &self.bytes[n..];
        Ok(n)
    }
}

/// An answer read whole.
#[derive(Debug, PartialEq, Eq)]
struct Answer {
    head: Head,
    body: Vec<u8>,
}

fn read(from: &mut impl BufRead) -> Result<Answer, Failure> {
    let (head, mut rest) = head(from)?;
    let mut body = Vec::new();
    while rest.more(from, &mut body)? {}
    Ok(Answer { head, body })
}

fn answer(bytes: &[u8]) -> Result<Answer, Failure> {
    read(&mut { bytes })
}

fn body(bytes: &[u8]) -> Vec<u8> {
    answer(bytes).expect("an answer").body
}

fn bad(bytes: &[u8]) -> String {
    match answer(bytes) {
        Err(Failure::Bad(why)) => String::from_utf8(why).expect("text"),
        other => panic!("not refused: {:?}", other.map(|a| a.body.len())),
    }
}

fn lost(bytes: &[u8]) -> bool {
    answer(bytes) == Err(Failure::Lost(b"the model closed the connection".into()))
}

#[test]
fn both_forms_are_read() {
    let sized = b"HTTP/1.1 200 OK\r\nno colon\r\ncontent-LENGTH: \t5 \r\n\r\nhelloHTTP/1.1";
    let whole = answer(sized).expect("an answer");
    assert!(whole.head.ok());
    assert_eq!(
        (&whole.head.status[..], &whole.body[..]),
        (&b"HTTP/1.1 200 OK"[..], &b"hello"[..])
    );
    let chunks = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: Chunked\r\n\r\n3;x=y\r\nhel\r\n0002 \r\nlo\r\n0\r\nT: 1\r\n\r\nrest";
    assert_eq!(body(chunks), b"hello");
    let none = answer(b"HTTP/1.1 503 Busy\r\n\r\n").expect("an answer");
    assert!(!none.head.ok() && none.body.is_empty());
}

#[test]
fn a_wrong_size_is_refused() {
    for size in ["", "-1", "5x", "0x5", "5, 5"] {
        let text = format!("HTTP/1.1 200 OK\r\nContent-Length: {size}\r\n\r\nhello");
        assert_eq!(
            bad(text.as_bytes()),
            "the answer has a size that is no number",
            "{size}"
        );
        let text = format!(
            "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n{size}\r\nhello\r\n0\r\n\r\n"
        );
        if size != "5, 5" {
            assert_eq!(
                bad(text.as_bytes()),
                "the answer has a size that is no number",
                "{size}"
            );
        }
    }
    for size in ["2", "9"] {
        let text = format!(
            "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n{size}\r\nhello\r\n0\r\n\r\n\r\n"
        );
        assert_eq!(
            bad(text.as_bytes()),
            "the answer has a chunk of another size",
            "{size}"
        );
    }
}

#[test]
fn a_body_has_a_bound() {
    let sized = |n: &str| format!("HTTP/1.1 200 OK\r\nContent-Length: {n}\r\n\r\n").into_bytes();
    let most = [sized(&BODY.to_string()), vec![b'x'; BODY]].concat();
    assert_eq!(body(&most).len(), BODY);
    for n in [(BODY + 1).to_string(), "9".repeat(60)] {
        assert_eq!(bad(&sized(&n)), "the answer is longer than 1 MiB");
    }
    let head = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n";
    let chunk = [&b"10000\r\n"[..], &[b'x'; 65536], b"\r\n"].concat();
    let most = [&head[..], &chunk.repeat(BODY >> 16)].concat();
    assert_eq!(body(&[&most[..], b"0\r\n\r\n"].concat()).len(), BODY);
    assert_eq!(
        bad(&[&most[..], b"1\r\nx\r\n"].concat()),
        "the answer is longer than 1 MiB"
    );
}

/// A server that sends one more byte whenever it is asked.
#[test]
fn an_answer_without_end_is_refused() {
    struct Endless(&'static [u8], &'static [u8], usize);
    impl Read for Endless {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            for b in &mut *buf {
                if let Some((first, rest)) = self.0.split_first() {
                    (*b, self.0) = (*first, rest);
                } else {
                    *b = self.1[self.2 % self.1.len()];
                    self.2 += 1;
                }
            }
            Ok(buf.len())
        }
    }
    let headers = "the answer has more than 64 KiB of headers";
    let chunked = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n";
    for (start, again, why) in [
        (&b""[..], &b"x"[..], headers),
        (b"HTTP/1.1 200 OK\r\n", b"A: b\r\n", headers),
        (chunked, b"0", headers),
        (
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n0\r\n",
            b"A: b\r\n",
            headers,
        ),
        (chunked, b"1\r\nx\r\n", "the answer is longer than 1 MiB"),
    ] {
        let mut from = BufReader::new(Endless(start, again, 0));
        let got = read(&mut from).expect_err("refused");
        assert_eq!(got, Failure::Bad(why.into()), "{again:?}");
    }
}

#[test]
fn headers_have_a_bound() {
    let of = |n: usize| {
        let (start, end) = ("HTTP/1.1 200 OK\r\nA: ", "\r\n\r\n");
        format!("{start}{}{end}", "x".repeat(n - start.len() - end.len()))
    };
    assert!(answer(of(HEAD).as_bytes()).is_ok());
    assert_eq!(
        bad(of(HEAD + 1).as_bytes()),
        "the answer has more than 64 KiB of headers"
    );
}

proptest! {
    #[test]
    fn however_it_is_split_it_reads_the_same(
        body in prop::collection::vec(any::<u8>(), 0..300),
        sizes in prop::collection::vec(1usize..40, 1..8),
        cuts in prop::collection::vec(1usize..30, 1..8),
        chunked in any::<bool>(),
        room in 1usize..64,
        end in any::<prop::sample::Index>(),
    ) {
        let mut text = b"HTTP/1.1 200 OK\r\n".to_vec();
        if chunked {
            text.extend(b"Transfer-Encoding: chunked\r\n\r\n");
            let (mut rest, mut sizes) = (&body[..], sizes.iter().cycle());
            while !rest.is_empty() {
                let (chunk, after) = rest.split_at(sizes.next().map_or(1, |s| *s).min(rest.len()));
                text.extend(format!("{:x}\r\n", chunk.len()).bytes());
                text.extend(chunk);
                text.extend(b"\r\n");
                rest = after;
            }
            text.extend(b"0\r\n\r\n");
        } else {
            text.extend(format!("Content-Length: {}\r\n\r\n", body.len()).bytes());
            text.extend(&body);
        }
        let pieces = Pieces { bytes: &text, cuts, next: 0 };
        let got = read(&mut BufReader::with_capacity(room, pieces)).expect("an answer");
        prop_assert_eq!(got.body, body);
        // Cut short anywhere, the connection is gone.
        prop_assert!(lost(&text[..end.index(text.len())]));
    }

    #[test]
    fn any_bytes_are_read_or_refused(
        head in "(HTTP/1.1 200 OK\r\n)?((Content-Length|Transfer-Encoding|a)?:?( ?chunked|[0-9]{0,4})\r\n){0,4}\r\n",
        rest in prop::collection::vec(prop_oneof![Just(b'\r'), Just(b'\n'), Just(b'1'), any::<u8>()], 0..200),
    ) {
        let text = [head.as_bytes(), &rest].concat();
        if let Ok(a) = answer(&text) {
            prop_assert!(a.body.len() <= text.len());
        }
    }
}
