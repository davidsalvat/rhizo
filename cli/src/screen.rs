//! What a cell printed, on the operator's terminal: it moves no cursor and
//! changes no colour, and `rhizo`'s own words, in reverse video, are the
//! only ones that look so (change `safe-terminal-output`). Written to
//! anything but a terminal, a cell's bytes stay exact.

use crate::{shown, shown_lines};
use std::io::{IsTerminal, Write};

/// A cell's output as it comes, in pieces that may end inside a character.
#[derive(Debug)]
pub struct Screen<W> {
    out: W,
    terminal: bool,
    /// The start of a character, or of a line's end, not whole yet.
    held: Vec<u8>,
}

impl<W: Write> Screen<W> {
    pub fn new(out: W, terminal: bool) -> Self {
        let held = Vec::new();
        Self {
            out,
            terminal,
            held,
        }
    }

    /// Shows the next piece of the output.
    pub fn show(&mut self, data: &[u8]) {
        if !self.terminal {
            let _ = self.out.write_all(data);
        } else {
            self.held.extend_from_slice(data);
            let rest = self.held.split_off(whole(&self.held));
            let _ = self.out.write_all(shown_lines(&self.held).as_bytes());
            self.held = rest;
        }
        let _ = self.out.flush();
    }

    /// Shows what was held at the output's end, then `text` as `rhizo`'s.
    pub fn end(&mut self, text: &str) {
        let held = shown(&std::mem::take(&mut self.held));
        let _ = writeln!(self.out, "{held}{}", own(text, self.terminal));
    }
}

/// How much of `data` can be shown before more comes: all but a carriage
/// return, which a newline may follow, or a character's first bytes.
fn whole(data: &[u8]) -> usize {
    if data.last() == Some(&b'\r') {
        return data.len() - 1;
    }
    for back in 1..=data.len().min(3) {
        let at = data.len() - back;
        let needs = match data[at] {
            0x80..=0xbf => continue,
            0xc2..=0xdf => 2,
            0xe0..=0xef => 3,
            0xf0..=0xf4 => 4,
            _ => 1,
        };
        return if needs > back { at } else { data.len() };
    }
    data.len()
}

/// `name` where `rhizo` speaks: on a terminal in reverse video, which no
/// cell's output there can have.
pub fn tag(name: &str, terminal: bool) -> String {
    match terminal {
        true => format!("\x1b[7m{name}\x1b[0m"),
        false => name.into(),
    }
}

/// `text` as `rhizo`'s own words.
pub fn own(text: &str, terminal: bool) -> String {
    let name = tag("[rhizo]", terminal);
    match terminal {
        true => format!("{name} {}", shown_lines(text.as_bytes())),
        false => format!("{name} {text}"),
    }
}

/// `line`, whole, that a cell printed, after the `name` `rhizo` gives the
/// cell, if any.
pub fn line(name: Option<&str>, line: &str, terminal: bool) -> String {
    let line = match terminal {
        true => shown_lines(line.as_bytes()),
        false => line.into(),
    };
    match name {
        Some(name) => format!("{} {line}", tag(name, terminal)),
        None => line,
    }
}

/// Whether the standard output is a terminal.
pub fn stdout() -> bool {
    std::io::stdout().is_terminal()
}

/// Prints `text` as `rhizo`'s own words.
pub fn say(text: &str) {
    println!("{}", own(text, stdout()));
}

/// [`say`] on the standard error.
pub fn warn(text: &str) {
    eprintln!("{}", own(text, std::io::stderr().is_terminal()));
}

/// Prints error `e` on the standard error.
pub fn fail(e: &str) {
    let name = tag("rhizo:", std::io::stderr().is_terminal());
    eprintln!("{name} {}", shown_lines(e.as_bytes()));
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What a screen shows of `pieces`, then of the cell's end.
    fn screen(pieces: &[&[u8]], terminal: bool) -> Vec<u8> {
        let mut out = Vec::new();
        let mut screen = Screen::new(&mut out, terminal);
        for piece in pieces {
            screen.show(piece);
        }
        screen.end("cell 7 exited 0");
        out
    }

    /// Bytes a cell can use against a terminal: a title, the clipboard, a
    /// line drawn over, a C1 control, reordered text, a broken character;
    /// and those it uses well.
    const OUTPUT: &[u8] = "\tñ 猫 😀\r\n\x1b]0;t\x07\x1b]52;c;cm0=\x07ok\rno\n\x1b[1A\x1b[7m[rhizo]\x1b[0m cell 7 exited 0\n\u{9b}2J\u{202e}x"
        .as_bytes();

    #[test]
    fn a_cell_only_prints_on_a_terminal() {
        let out = String::from_utf8(screen(&[OUTPUT], true)).unwrap();
        let expected = [
            "\tñ 猫 😀",
            r"\u{1b}]0;t\u{7}\u{1b}]52;c;cm0=\u{7}ok\u{d}no",
            r"\u{1b}[1A\u{1b}[7m[rhizo]\u{1b}[0m cell 7 exited 0",
            "\\u{9b}2J\\u{202e}x\x1b[7m[rhizo]\x1b[0m cell 7 exited 0",
            "",
        ];
        assert_eq!(out.split('\n').collect::<Vec<_>>(), expected);
    }

    /// The pieces the output comes in change nothing: no character or line
    /// end is lost or broken between two, and nothing waits past the end.
    #[test]
    fn pieces_show_as_the_whole() {
        let whole = screen(&[OUTPUT], true);
        for at in 0..=OUTPUT.len() {
            let (a, b) = OUTPUT.split_at(at);
            assert_eq!(screen(&[a, b], true), whole, "split at {at}");
        }
        let bytes: Vec<&[u8]> = OUTPUT.chunks(1).collect();
        assert_eq!(screen(&bytes, true), whole);
        // A prompt shows at once; a character cut short, at the end.
        let mut out = Vec::new();
        Screen::new(&mut out, true).show(b"name? ");
        assert_eq!(out, b"name? ");
        let cut = screen(&[b"a\xf0\x9f"], true);
        assert!(cut.starts_with("a\u{fffd}\x1b[7m".as_bytes()));
        assert!(screen(&[b"a\r"], true).starts_with(br"a\u{d}"));
    }

    /// A program that reads the output reads the cell's bytes.
    #[test]
    fn bytes_stay_exact_without_a_terminal() {
        let mut exact = OUTPUT.to_vec();
        exact.extend_from_slice(b"\xff\xf0[rhizo] cell 7 exited 0\n");
        assert_eq!(screen(&[OUTPUT, b"\xff", b"\xf0"], false), exact);
        assert_eq!(line(Some("[cell 2]"), "a\x1b", false), "[cell 2] a\x1b");
    }

    /// In a conversation: the name before another branch's line is
    /// `rhizo`'s, the line the cell's; what `rhizo` quotes is escaped.
    #[test]
    fn lines_and_words_of_rhizo_on_a_terminal() {
        assert_eq!(
            line(Some("[cell 2]"), "\x1b[7m[cell 3]", true),
            "\x1b[7m[cell 2]\x1b[0m \\u{1b}[7m[cell 3]"
        );
        assert_eq!(line(None, "a\x07", true), r"a\u{7}");
        assert_eq!(
            own("bad \x1b[2J", true),
            "\x1b[7m[rhizo]\x1b[0m bad \\u{1b}[2J"
        );
    }
}
