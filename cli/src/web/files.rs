//! The files of a task's cell, and what changed since the task began
//! (design D8 of `add-web-chat`).

use crate::{shown, shown_lines};
use rhizo_control::{Body, FileKind, Request};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::time::{Duration, Instant};

/// Most names read of a cell, and most bytes of its files.
const MAX_NAMES: usize = 1000;
const MAX_BYTES: u64 = 16 << 20;
/// Longest that the files a task began with are read: its messages wait.
pub const MAX_TIME: Duration = Duration::from_secs(10);
/// Most of a file that the page shows.
const MAX_SHOWN: usize = 256 << 10;

/// Asks the kernel.
pub type Ask<'a> = &'a mut dyn FnMut(&Request) -> Result<Body, String>;

/// What is under each path of a cell, in the order of the paths.
type Names = BTreeMap<Vec<u8>, FileKind>;

/// The files a task began with.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Held(BTreeMap<Vec<u8>, Was>);

impl Held {
    #[cfg(test)]
    pub fn of(path: &str, data: Vec<u8>) -> Self {
        Self([(path.into(), Was::File(data))].into())
    }

    /// The bytes of the files.
    pub fn size(&self) -> usize {
        let sizes = self.0.values().map(|was| match was {
            Was::File(was) => was.len(),
            Was::Other(_) => 0,
        });
        sizes.sum()
    }
}

/// One of them.
#[derive(Debug, PartialEq, Eq)]
enum Was {
    File(Vec<u8>),
    Other(FileKind),
}

/// The files of `cell` with what is in them, read by `end`, or why they cannot
/// be compared.
pub fn held(ask: Ask, cell: u32, end: Instant) -> Result<Held, String> {
    let ask: Ask = &mut |request| match Instant::now() < end {
        true => ask(request),
        false => Err("the files it began with took too long to read".into()),
    };
    let (names, more) = names(ask, cell)?;
    if more {
        return Err(format!("it began with more than {MAX_NAMES} files"));
    }
    if bytes(&names) > MAX_BYTES {
        return Err("it began with more than 16 MiB of files".into());
    }
    let mut left = MAX_BYTES as usize;
    let mut held = BTreeMap::new();
    for (path, kind) in names {
        let was = match kind {
            FileKind::File(_) => {
                let read = whole(ask, cell, &path, left)?;
                left -= read.len();
                Was::File(read)
            }
            other => Was::Other(other),
        };
        held.insert(path, was);
    }
    Ok(Held(held))
}

fn bytes(names: &Names) -> u64 {
    let sizes = names.values().map(|kind| match kind {
        FileKind::File(size) => *size,
        _ => 0,
    });
    sizes.fold(0, u64::saturating_add)
}

/// The names in all directories of `cell`, and whether there are more.
fn names(ask: Ask, cell: u32) -> Result<(Names, bool), String> {
    let mut names = Names::new();
    let mut dirs = vec![b"/".to_vec()];
    while let Some(dir) = dirs.pop() {
        let mut after = Vec::new();
        loop {
            let path = dir.clone();
            let Body::Files { rows, more } = ask(&Request::Files { cell, path, after })? else {
                return Err("unexpected reply to `files`".into());
            };
            after = rows.last().map(|r| r.name.clone()).unwrap_or_default();
            for row in rows {
                if names.len() == MAX_NAMES {
                    return Ok((names, true));
                }
                let mut path = dir.clone();
                if path != b"/" {
                    path.push(b'/');
                }
                path.extend(&row.name);
                if row.kind == FileKind::Dir {
                    dirs.push(path.clone());
                }
                names.insert(path, row.kind);
            }
            // One that gives no name has none after it.
            if !more || after.is_empty() {
                break;
            }
        }
    }
    Ok((names, false))
}

/// What is in file `path` of `cell`, at most `most` bytes.
pub fn whole(ask: Ask, cell: u32, path: &[u8], most: usize) -> Result<Vec<u8>, String> {
    let mut whole = Vec::new();
    loop {
        let read = Request::ReadFile {
            cell,
            path: path.to_vec(),
            at: whole.len() as u64,
            len: (most - whole.len()).try_into().unwrap_or(u32::MAX),
        };
        let Body::File { size, data } = ask(&read)? else {
            return Err("unexpected reply to `read-file`".into());
        };
        let end = data.is_empty();
        whole.extend(data);
        whole.truncate(most);
        if end || whole.len() == most || whole.len() as u64 >= size {
            return Ok(whole);
        }
    }
}

/// The files of `cell` for the page, each with what became of it since they
/// were as `was`, or why that is not known.
pub fn list(ask: Ask, cell: u32, was: Result<&Held, &str>) -> Result<Value, String> {
    let (names, more) = names(ask, cell)?;
    let was = match was {
        Ok(_) if more => Err("it has too many files"),
        was => was,
    };
    let mut rows = Vec::new();
    for (path, kind) in &names {
        let before = was.map(|held| held.0.get(path));
        let change = match (before, kind) {
            (Err(_), _) => None,
            (Ok(None), FileKind::Dir) => None,
            (Ok(None), _) => Some("added"),
            (Ok(Some(Was::Other(was))), is) => (was != is).then_some("changed"),
            (Ok(Some(Was::File(was))), FileKind::File(size)) => {
                let same =
                    *size == was.len() as u64 && whole(ask, cell, path, was.len() + 1)? == *was;
                (!same).then_some("changed")
            }
            (Ok(Some(Was::File(_))), _) => Some("changed"),
        };
        rows.push(row(path, *kind, change));
    }
    if let Ok(held) = was {
        let gone = held.0.iter().filter(|(path, _)| !names.contains_key(*path));
        rows.extend(gone.map(|(path, was)| match was {
            Was::File(was) => row(path, FileKind::File(was.len() as u64), Some("removed")),
            Was::Other(kind) => row(path, *kind, Some("removed")),
        }));
    }
    let mut list = json!({ "files": rows, "more": more });
    if let Err(why) = was {
        list["why"] = why.into();
    }
    Ok(list)
}

fn row(path: &[u8], kind: FileKind, change: Option<&str>) -> Value {
    let (kind, size) = match kind {
        FileKind::File(size) => ("file", Some(size)),
        FileKind::Dir => ("directory", None),
        FileKind::Link => ("link", None),
        FileKind::Other => ("other", None),
        FileKind::Mount => ("mount", None),
    };
    json!({
        "path": shown(path),
        "at": path.iter().map(|b| format!("{b:02x}")).collect::<String>(),
        "kind": kind,
        "size": size,
        "change": change,
    })
}

/// The path that a row has as `at`.
pub fn path(at: &str) -> Option<Vec<u8>> {
    let digits = at.as_bytes().chunks(2);
    let bytes = digits.map(|d| match d {
        [a, b] => {
            let digit = |d: &u8| (*d as char).to_digit(16);
            Some((digit(a)? * 16 + digit(b)?) as u8)
        }
        _ => None,
    });
    bytes
        .collect::<Option<Vec<u8>>>()
        .filter(|p| p.first() == Some(&b'/'))
}

/// The text of file `path` of `cell` now, and as it was when it began with
/// `held` or `null`, each with why there is none in place of a text.
pub fn both(ask: Ask, cell: u32, path: &[u8], held: Option<&Held>) -> Value {
    let is = match whole(ask, cell, path, MAX_SHOWN + 1) {
        Ok(is) => text(&is),
        Err(why) => json!({ "why": why }),
    };
    let was = match held.and_then(|h| h.0.get(path)) {
        Some(Was::File(was)) => text(was),
        _ => Value::Null,
    };
    json!({ "is": is, "was": was })
}

fn text(bytes: &[u8]) -> Value {
    if bytes.len() > MAX_SHOWN {
        return json!({ "why": "it is larger than 256 KiB" });
    }
    match std::str::from_utf8(bytes) {
        Ok(text) if !text.contains('\0') => {
            json!({ "text": shown_lines(text.as_bytes()) })
        }
        _ => json!({ "why": "it is no text" }),
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// Time enough for any of these.
    fn soon() -> Instant {
        Instant::now() + Duration::from_secs(600)
    }

    /// A cell with `files`; those whose name ends in `/` are directories.
    /// Its kernel gives two names, or three bytes, at a time.
    pub fn kernel(files: &[(&str, &[u8])]) -> impl FnMut(&Request) -> Result<Body, String> + use<> {
        let files: BTreeMap<Vec<u8>, Vec<u8>> = (files.iter())
            .map(|(path, data)| (path.as_bytes().to_vec(), data.to_vec()))
            .collect();
        move |request| match request {
            Request::Files {
                cell: 7,
                path,
                after,
            } => {
                let mut under = path.clone();
                if under != b"/" {
                    under.push(b'/');
                }
                let mut rows: Vec<_> = (files.iter())
                    .filter_map(|(path, data)| {
                        let name = path.strip_prefix(&under[..])?;
                        let dir = name.strip_suffix(b"/");
                        let name = dir.unwrap_or(name);
                        let kind = match dir {
                            Some(_) => FileKind::Dir,
                            None if data == b"-> x" => FileKind::Link,
                            None => FileKind::File(data.len() as u64),
                        };
                        let here = !name.is_empty() && !name.contains(&b'/') && name > &after[..];
                        let name = name.to_vec();
                        here.then_some(rhizo_control::FileInfo { name, kind })
                    })
                    .collect();
                rows.sort_by(|a, b| a.name.cmp(&b.name));
                let more = rows.len() > 2;
                rows.truncate(2);
                Ok(Body::Files { rows, more })
            }
            Request::ReadFile {
                cell: 7,
                path,
                at,
                len,
            } => {
                let file = files.get(path).ok_or("no such file")?;
                let rest = &file[(*at as usize).min(file.len())..];
                Ok(Body::File {
                    size: file.len() as u64,
                    data: rest[..rest.len().min(*len as usize).min(3)].to_vec(),
                })
            }
            other => panic!("{other:?}"),
        }
    }

    fn changes(list: &Value) -> Vec<(&str, Option<&str>)> {
        let rows = list["files"].as_array().unwrap().iter();
        rows.map(|r| (r["path"].as_str().unwrap(), r["change"].as_str()))
            .collect()
    }

    /// Spec `web-chat`, "A file changed in a copy".
    #[test]
    fn what_changed_is_told() {
        let before: &[(&str, &[u8])] = &[
            ("/a", b"the same"),
            ("/b", b"as long"),
            ("/c", b"gone"),
            ("/d/", b""),
            ("/d/e", b"longer now"),
            ("/d/f/", b""),
            ("/d/f/g", b"deep"),
            ("/l", b"-> x"),
        ];
        let held = held(&mut kernel(before), 7, soon()).unwrap();
        let same = list(&mut kernel(before), 7, Ok(&held)).unwrap();
        let said = changes(&same);
        assert_eq!(said.len(), before.len());
        assert!(said.iter().all(|(_, change)| change.is_none()), "{same}");

        let mut now = kernel(&[
            ("/a", b"the same"),
            ("/b", b"AS LONG"),
            ("/d/", b""),
            ("/d/e", b"longer now than before"),
            ("/d/f/", b""),
            ("/d/f/g", b"deep"),
            ("/l", b"a file"),
            ("/n/", b""),
            ("/n/o", b"new"),
        ]);
        let is = list(&mut now, 7, Ok(&held)).unwrap();
        assert_eq!(
            changes(&is),
            [
                ("/a", None),
                ("/b", Some("changed")),
                ("/d", None),
                ("/d/e", Some("changed")),
                ("/d/f", None),
                ("/d/f/g", None),
                ("/l", Some("changed")),
                ("/n", None),
                ("/n/o", Some("added")),
                ("/c", Some("removed")),
            ]
        );
        assert_eq!(is["why"], Value::Null);
        assert_eq!(
            both(&mut now, 7, b"/b", Some(&held)),
            json!({ "is": { "text": "AS LONG" }, "was": { "text": "as long" } })
        );
        assert_eq!(
            both(&mut now, 7, b"/c", Some(&held)),
            json!({ "is": { "why": "no such file" }, "was": { "text": "gone" } })
        );
        assert_eq!(both(&mut now, 7, b"/n/o", Some(&held))["was"], Value::Null);

        let is = list(&mut now, 7, Err("not known")).unwrap();
        assert!(changes(&is).iter().all(|(_, change)| change.is_none()));
        assert_eq!(is["why"], "not known");
    }

    /// Spec `web-chat`, "Too much to compare": the files are listed, and that
    /// they cannot be compared is said.
    #[test]
    fn too_much_is_not_compared() {
        let names: Vec<_> = (0..=MAX_NAMES).map(|i| format!("/{i:04}")).collect();
        let files: Vec<(&str, &[u8])> = names.iter().map(|n| (&n[..], &b""[..])).collect();
        let most = held(&mut kernel(&files[1..]), 7, soon()).unwrap();
        let mut many = kernel(&files);
        assert!(
            held(&mut many, 7, soon())
                .unwrap_err()
                .contains("1000 files")
        );
        let is = list(&mut many, 7, Ok(&most)).unwrap();
        assert_eq!(changes(&is).len(), MAX_NAMES);
        assert_eq!(is["more"], true);
        assert!(is["why"].is_string());

        // Nor what takes long: no more is asked.
        let why = held(&mut kernel(&files[..1]), 7, Instant::now()).unwrap_err();
        assert!(why.contains("too long"), "{why}");

        // Of the size alone: nothing of it is read.
        let sizes = |sizes: &'static [u64]| {
            move |request: &Request| match request {
                Request::Files { .. } => Ok(Body::Files {
                    rows: (0..)
                        .zip(sizes)
                        .map(|(i, &size)| rhizo_control::FileInfo {
                            name: vec![b'a' + i],
                            kind: FileKind::File(size),
                        })
                        .collect(),
                    more: false,
                }),
                other => Err(format!("asked {other:?}")),
            }
        };
        for large in [&[MAX_BYTES, 1][..], &[u64::MAX, u64::MAX]] {
            let why = held(&mut sizes(large), 7, soon()).unwrap_err();
            assert!(why.contains("16 MiB"), "{why}");
        }
        let why = held(&mut sizes(&[MAX_BYTES]), 7, soon()).unwrap_err();
        assert!(why.starts_with("asked ReadFile"), "{why}");
    }

    #[test]
    fn only_text_is_shown() {
        let large = vec![b'a'; MAX_SHOWN + 1];
        let odd = "one\n\x1b[2Jtwo\u{202e}\tthree\n".to_string();
        let mut cell = kernel(&[
            ("/bytes", b"\xff\xfe"),
            ("/zero", b"a\0b"),
            ("/large", &large),
            ("/most", &large[1..]),
            ("/odd", odd.as_bytes()),
        ]);
        let mut is = |path: &str| both(&mut cell, 7, path.as_bytes(), None)["is"].take();
        assert_eq!(is("/bytes"), json!({ "why": "it is no text" }));
        assert_eq!(is("/zero"), json!({ "why": "it is no text" }));
        assert_eq!(is("/large"), json!({ "why": "it is larger than 256 KiB" }));
        assert_eq!(is("/most")["text"].as_str().unwrap().len(), MAX_SHOWN);
        let odd = "one\n\\u{1b}[2Jtwo\\u{202e}\tthree\n";
        assert_eq!(is("/odd"), json!({ "text": odd }));
    }

    #[test]
    fn a_row_leads_to_its_file() {
        let odd = b"/a\xff\n<b>";
        let row = row(odd, FileKind::File(1), None);
        assert_eq!(row["path"], "/a\u{fffd}\\u{a}<b>");
        assert_eq!(path(row["at"].as_str().unwrap()).unwrap(), odd);
        for wrong in ["", "2", "2f6", "zz", "61", "\u{e9}"] {
            assert_eq!(path(wrong), None, "{wrong}");
        }
    }
}
