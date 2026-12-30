//! JSON as the model's server writes it and as Python's `json.dumps` does:
//! a strict reader with bounds, and a writer that stops at one.

/// Deepest nesting read.
pub const DEPTH: usize = 64;
/// Most values in one text, the names of members among them.
pub const VALUES: usize = 65_536;
/// Most bytes written: a writer past it stops, and [`full`] says so.
pub const WRITTEN: usize = 4 << 20;

/// A JSON value. Strings are the bytes they decode to: UTF-8, except where
/// the text had an invalid byte or half a surrogate pair. Numbers are kept
/// as they were written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Json {
    Null,
    Bool(bool),
    Number(Vec<u8>),
    Text(Vec<u8>),
    List(Vec<Json>),
    /// Members in their order; of two with one name, [`Json::get`] finds
    /// the first.
    Object(Vec<(Vec<u8>, Json)>),
}

/// Why a text was not read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    /// It is no JSON, or nests deeper than [`DEPTH`].
    Syntax,
    /// It has more than [`VALUES`] values.
    TooMany,
}

impl Json {
    /// Member `name` of an object.
    pub fn get(&self, name: &str) -> Option<&Json> {
        let Json::Object(members) = self else {
            return None;
        };
        let found = members.iter().find(|(n, _)| n == name.as_bytes());
        found.map(|(_, v)| v)
    }

    pub fn text(&self) -> Option<&[u8]> {
        match self {
            Json::Text(t) => Some(t),
            _ => None,
        }
    }

    /// Writes it as `json.dumps` does.
    pub fn write(&self, out: &mut Vec<u8>) {
        match self {
            Json::Null => out.extend(b"null"),
            Json::Bool(true) => out.extend(b"true"),
            Json::Bool(false) => out.extend(b"false"),
            Json::Number(n) => out.extend(n),
            Json::Text(t) => write_text(out, t),
            Json::List(items) => {
                out.push(b'[');
                for (i, item) in items.iter().enumerate() {
                    if full(out) {
                        return;
                    }
                    if i > 0 {
                        out.extend(b", ");
                    }
                    item.write(out);
                }
                out.push(b']');
            }
            Json::Object(members) => {
                out.push(b'{');
                for (i, (name, value)) in members.iter().enumerate() {
                    if full(out) {
                        return;
                    }
                    if i > 0 {
                        out.extend(b", ");
                    }
                    write_text(out, name);
                    out.extend(b": ");
                    value.write(out);
                }
                out.push(b'}');
            }
        }
    }
}

/// Whether more than [`WRITTEN`] bytes were written: what is there is cut
/// short.
pub fn full(out: &[u8]) -> bool {
    out.len() > WRITTEN
}

/// Writes `text` as a JSON string in ASCII, as `json.dumps` does.
pub fn write_text(out: &mut Vec<u8>, text: &[u8]) {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let unit = |out: &mut Vec<u8>, u: u32| {
        out.extend(b"\\u");
        out.extend([12, 8, 4, 0].map(|s| HEX[(u >> s & 15) as usize]));
    };
    out.push(b'"');
    let mut at = 0;
    while at < text.len() && !full(out) {
        match next_char(text, &mut at) {
            0x22 => out.extend(b"\\\""),
            0x5c => out.extend(b"\\\\"),
            0x0a => out.extend(b"\\n"),
            0x0d => out.extend(b"\\r"),
            0x09 => out.extend(b"\\t"),
            0x08 => out.extend(b"\\b"),
            0x0c => out.extend(b"\\f"),
            c @ 0x20..0x80 => out.push(c as u8),
            c @ 0..0x1_0000 => unit(out, c),
            c => {
                unit(out, 0xd800 + ((c - 0x1_0000) >> 10));
                unit(out, 0xdc00 + (c & 0x3ff));
            }
        }
    }
    out.push(b'"');
}

/// What an invalid byte reads as.
pub const INVALID: u32 = 0xfffd;

/// The code point at `*at`, moved past it. An invalid byte reads as
/// [`INVALID`]; half a surrogate pair, as itself.
pub fn next_char(text: &[u8], at: &mut usize) -> u32 {
    let first = text[*at];
    *at += 1;
    let (more, least) = match first {
        0..0x80 => return first.into(),
        0xc2..0xe0 => (1, 0x80),
        0xe0..0xf0 => (2, 0x800),
        0xf0..0xf5 => (3, 0x1_0000),
        _ => return INVALID,
    };
    let mut c = u32::from(first) & (0x3f >> more);
    for k in 0..more {
        match text.get(*at + k) {
            Some(b) if b & 0xc0 == 0x80 => c = c << 6 | u32::from(b & 0x3f),
            _ => return INVALID,
        }
    }
    if c < least || c > 0x10_ffff {
        return INVALID;
    }
    *at += more;
    c
}

/// Appends code point `c`, half a surrogate pair included.
fn push_char(out: &mut Vec<u8>, c: u32) {
    match char::from_u32(c) {
        Some(c) => out.extend(c.encode_utf8(&mut [0; 4]).as_bytes()),
        None => out.extend([
            0xe0 | (c >> 12) as u8,
            0x80 | (c >> 6 & 0x3f) as u8,
            0x80 | (c & 0x3f) as u8,
        ]),
    }
}

/// `text` as one value, spaces around it allowed.
pub fn parse(text: &[u8]) -> Result<Json, Error> {
    let mut r = Reader::new(text);
    let value = r.value(0)?;
    r.space();
    match r.at == text.len() {
        true => Ok(value),
        false => Err(Error::Syntax),
    }
}

/// The value `text` starts with, if any, and how much of it was read to
/// tell.
pub fn parse_start(text: &[u8]) -> (Option<Json>, usize) {
    let mut r = Reader::new(text);
    (r.value(0).ok(), r.at)
}

struct Reader<'a> {
    text: &'a [u8],
    at: usize,
    /// Values it may still read.
    left: usize,
}

impl<'a> Reader<'a> {
    fn new(text: &'a [u8]) -> Self {
        let (at, left) = (0, VALUES);
        Self { text, at, left }
    }

    fn rest(&self) -> &'a [u8] {
        &self.text[self.at..]
    }

    fn eat(&mut self, word: &[u8]) -> bool {
        let found = self.rest().starts_with(word);
        self.at += if found { word.len() } else { 0 };
        found
    }

    fn skip(&mut self, of: impl Fn(&u8) -> bool) -> usize {
        let n = self.rest().iter().take_while(|b| of(b)).count();
        self.at += n;
        n
    }

    fn space(&mut self) {
        self.skip(|b| b" \t\n\r".contains(b));
    }

    fn count(&mut self) -> Result<(), Error> {
        self.left = self.left.checked_sub(1).ok_or(Error::TooMany)?;
        Ok(())
    }

    fn value(&mut self, depth: usize) -> Result<Json, Error> {
        self.space();
        if depth > DEPTH {
            return Err(Error::Syntax);
        }
        self.count()?;
        if self.eat(b"\"") {
            return self.string().map(Json::Text);
        }
        if self.eat(b"[") {
            let mut items = Vec::new();
            self.items(b"]", |r| {
                items.push(r.value(depth + 1)?);
                Ok(())
            })?;
            return Ok(Json::List(items));
        }
        if self.eat(b"{") {
            let mut members = Vec::new();
            self.items(b"}", |r| {
                r.space();
                r.count()?;
                let name = match r.eat(b"\"") {
                    true => r.string()?,
                    false => return Err(Error::Syntax),
                };
                r.space();
                if !r.eat(b":") {
                    return Err(Error::Syntax);
                }
                members.push((name, r.value(depth + 1)?));
                Ok(())
            })?;
            return Ok(Json::Object(members));
        }
        for (word, value) in [
            (&b"null"[..], Json::Null),
            (b"false", Json::Bool(false)),
            (b"true", Json::Bool(true)),
        ] {
            if self.eat(word) {
                return Ok(value);
            }
        }
        self.number()
    }

    /// What `item` reads, between commas and up to `close`.
    fn items(
        &mut self,
        close: &[u8],
        mut item: impl FnMut(&mut Self) -> Result<(), Error>,
    ) -> Result<(), Error> {
        self.space();
        if self.eat(close) {
            return Ok(());
        }
        loop {
            item(self)?;
            self.space();
            if self.eat(close) {
                return Ok(());
            }
            if !self.eat(b",") {
                return Err(Error::Syntax);
            }
        }
    }

    /// The rest of a string, its opening quote read.
    fn string(&mut self) -> Result<Vec<u8>, Error> {
        let mut out = Vec::new();
        loop {
            let from = self.at;
            self.skip(|b| *b >= 0x20 && *b != b'"' && *b != b'\\');
            out.extend(&self.text[from..self.at]);
            if self.eat(b"\"") {
                return Ok(out);
            }
            if !self.eat(b"\\") {
                return Err(Error::Syntax);
            }
            if self.eat(b"u") {
                let mut c = self.hex4().ok_or(Error::Syntax)?;
                let high = self.at;
                if (0xd800..0xdc00).contains(&c) && self.eat(b"\\u") {
                    match self.hex4() {
                        Some(low @ 0xdc00..0xe000) => {
                            c = 0x1_0000 + ((c - 0xd800) << 10) + (low - 0xdc00);
                        }
                        // Half a pair, then whatever this is.
                        _ => self.at = high,
                    }
                }
                push_char(&mut out, c);
                continue;
            }
            let plain = match self.rest().first() {
                Some(b @ (b'"' | b'\\' | b'/')) => *b,
                Some(b'b') => 8,
                Some(b'f') => 12,
                Some(b'n') => b'\n',
                Some(b'r') => b'\r',
                Some(b't') => b'\t',
                _ => return Err(Error::Syntax),
            };
            self.at += 1;
            out.push(plain);
        }
    }

    fn hex4(&mut self) -> Option<u32> {
        let digits = self.rest().get(..4)?;
        let mut c = 0;
        for d in digits {
            c = c << 4 | char::from(*d).to_digit(16)?;
        }
        self.at += 4;
        Some(c)
    }

    /// `-?(0|[1-9][0-9]*)(\.[0-9]+)?([eE][+-]?[0-9]+)?`
    fn number(&mut self) -> Result<Json, Error> {
        let from = self.at;
        self.eat(b"-");
        if !self.eat(b"0") && self.skip(u8::is_ascii_digit) == 0 {
            return Err(Error::Syntax);
        }
        let whole = self.at;
        if self.eat(b".") && self.skip(u8::is_ascii_digit) == 0 {
            self.at = whole;
        }
        let before = self.at;
        if self.eat(b"e") || self.eat(b"E") {
            let _ = self.eat(b"+") || self.eat(b"-");
            if self.skip(u8::is_ascii_digit) == 0 {
                self.at = before;
            }
        }
        Ok(Json::Number(self.text[from..self.at].to_vec()))
    }
}
