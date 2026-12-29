//! Task 2.1 of `add-images`: each row of the table of design D4, each limit,
//! and archives of any bytes.

use super::layers::{Dir, LIMITS, Limits, Tree, What};
use proptest::prelude::*;
use std::io::{Read, repeat};
use std::rc::Rc;

/// A header with `kind`, whose size need not be `data`'s.
fn header(kind: u8, path: &[u8], target: &[u8], size: usize) -> Vec<u8> {
    let mut h = vec![0; 512];
    h[..path.len()].copy_from_slice(path);
    h[124..135].copy_from_slice(format!("{size:011o}").as_bytes());
    h[156] = kind;
    h[157..157 + target.len()].copy_from_slice(target);
    h[257..265].copy_from_slice(b"ustar\x0000");
    summed(h)
}

fn summed(mut h: Vec<u8>) -> Vec<u8> {
    h[148..156].copy_from_slice(b"        ");
    let sum: u32 = h.iter().map(|&b| u32::from(b)).sum();
    h[148..156].copy_from_slice(format!("{sum:06o}\0 ").as_bytes());
    h
}

pub fn raw(kind: u8, path: &[u8], target: &[u8], data: &[u8]) -> Vec<u8> {
    let mut entry = header(kind, path, target, data.len());
    entry.extend_from_slice(data);
    entry.resize(entry.len().next_multiple_of(512), 0);
    entry
}

pub fn file(path: &str, data: &str) -> Vec<u8> {
    raw(b'0', path.as_bytes(), b"", data.as_bytes())
}

fn dir(path: &str) -> Vec<u8> {
    raw(b'5', path.as_bytes(), b"", b"")
}

pub fn link(path: &str, target: &str) -> Vec<u8> {
    raw(b'2', path.as_bytes(), target.as_bytes(), b"")
}

fn hard(path: &str, target: &str) -> Vec<u8> {
    raw(b'1', path.as_bytes(), target.as_bytes(), b"")
}

/// Records of a `pax` header before an entry.
fn pax(records: &[(&str, &[u8])]) -> Vec<u8> {
    let mut data = Vec::new();
    for (key, value) in records {
        let rest = key.len() + value.len() + 3;
        let len = (rest..).find(|len| rest + len.to_string().len() == *len);
        data.extend_from_slice(format!("{} {key}=", len.unwrap()).as_bytes());
        data.extend_from_slice(value);
        data.push(b'\n');
    }
    raw(b'x', b"pax", b"", &data)
}

pub fn merged(limits: Limits, layers: &[&[Vec<u8>]]) -> Result<Tree, String> {
    let mut tree = Tree::new(limits);
    for layer in layers {
        let mut bytes = layer.concat();
        bytes.resize(bytes.len() + 1024, 0);
        tree.add(&bytes[..])?;
    }
    Ok(tree)
}

/// Every path of the tree: a directory ends in `/`, a file shows its data, a
/// link its target.
pub fn shown(dir: &Dir, at: &str, out: &mut Vec<String>) {
    for (name, node) in &dir.names {
        let path = format!("{at}{}", String::from_utf8_lossy(name));
        match &node.what {
            What::Dir(below) => {
                out.push(format!("{path}/"));
                shown(below, &format!("{path}/"), out);
            }
            What::File(data) => out.push(format!("{path}={}", String::from_utf8_lossy(data))),
            What::Link(to) => out.push(format!("{path}->{}", String::from_utf8_lossy(to))),
        }
    }
}

#[track_caller]
fn gives(layers: &[&[Vec<u8>]], expected: &[&str]) {
    let tree = merged(LIMITS, layers).unwrap();
    let mut out = Vec::new();
    shown(tree.root(), "", &mut out);
    assert_eq!(out, expected);
}

#[track_caller]
fn refuses(layers: &[&[Vec<u8>]], error: &str) {
    assert_eq!(merged(LIMITS, layers).unwrap_err(), error);
}

#[test]
fn names_are_relative_to_the_root() {
    gives(
        &[&[
            dir("./"),
            dir("/etc/"),
            file("./etc//motd", "hi"),
            file("usr/./bin/ls", "ls"),
            link("bin", "usr/bin"),
        ]],
        &[
            "bin->usr/bin",
            "etc/",
            "etc/motd=hi",
            "usr/",
            "usr/bin/",
            "usr/bin/ls=ls",
        ],
    );
}

#[test]
fn paths_that_climb_or_break_are_refused() {
    refuses(
        &[&[file("../../root/.ssh/authorized_keys", "k")]],
        "layer 1: ../../root/.ssh/authorized_keys: a path with a \"..\"",
    );
    refuses(
        &[&[file("a/..", "")]],
        "layer 1: a/..: a path with a \"..\"",
    );
    refuses(
        &[&[pax(&[("path", b"a\0b")]), file("a", "")]],
        "layer 1: a\\u{0}b: a path with a zero byte",
    );
    let long = |name: &str, times| pax(&[("path", name.repeat(times).as_bytes())]);
    for (records, error) in [
        (long("a", 256), "a name too long"),
        (long("aaaaaaa/", 512), "a path too long"),
        (long("a/", 129), "a path too deep"),
    ] {
        let all = merged(LIMITS, &[&[records, file("x", "")]]).unwrap_err();
        assert!(all.ends_with(&format!(": {error}")), "{all}");
        assert!(all.len() < 300, "{all}");
    }
    let most = [long("a", 255), file("x", ""), long("b/", 128), dir("x")];
    assert!(merged(LIMITS, &[&most]).is_ok());
}

/// Spec `images`, "Through a link".
#[test]
fn nothing_goes_below_a_link_or_a_file() {
    let error = |entry: &str| format!("layer 2: {entry}: a is no directory");
    for first in [link("a", "/etc"), file("a", "")] {
        for (entry, path) in [
            (file("a/passwd", "x"), "a/passwd"),
            (dir("a/b/c"), "a/b/c"),
            (file("a/.wh.passwd", ""), "a/.wh.passwd"),
        ] {
            refuses(&[std::slice::from_ref(&first), &[entry]], &error(path));
        }
    }
    let etc = [
        file("etc/passwd", "x"),
        link("a", "etc"),
        hard("b", "a/passwd"),
    ];
    refuses(
        &[&etc],
        "layer 1: b: a hard link to a/passwd, no file before it",
    );
}

#[test]
fn a_later_entry_replaces_all_but_a_directory() {
    let first = [file("a/b", "1"), file("c", "2"), link("d", "c")];
    gives(
        &[
            &first,
            &[dir("a"), dir("c"), file("d", "3"), file("d", "4")],
        ],
        &["a/", "a/b=1", "c/", "d=4"],
    );
    gives(&[&first, &[link("a", "c")]], &["a->c", "c=2", "d->c"]);
    refuses(&[&[file(".", "")]], "layer 1: .: the root is no directory");
}

/// Spec `images`, "A whiteout", wherever it is in its layer.
#[test]
fn a_whiteout_takes_what_earlier_layers_left() {
    let first = [
        file("etc/motd", "1"),
        file("etc/d/old", "1"),
        file("etc/x", "1"),
    ];
    let new = [file("etc/motd", "2"), file("etc/d/new", "2")];
    let gone = [
        file("etc/.wh.motd", ""),
        file("etc/.wh.d", ""),
        file("etc/.wh.no", ""),
    ];
    for second in [[new.concat(), gone.concat()], [gone.concat(), new.concat()]] {
        gives(
            &[&first, &second],
            &["etc/", "etc/d/", "etc/d/new=2", "etc/motd=2", "etc/x=1"],
        );
    }
    gives(&[&first, &gone], &["etc/", "etc/x=1"]);
    let opaque = file("etc/.wh..wh..opq", "");
    for second in [
        [new.concat(), opaque.clone()],
        [opaque.clone(), new.concat()],
    ] {
        gives(
            &[&first, &second],
            &["etc/", "etc/d/", "etc/d/new=2", "etc/motd=2"],
        );
        // The next layer's takes what this one gave.
        gives(&[&first, &second, &[opaque.clone(), dir("etc")]], &["etc/"]);
    }
}

#[test]
fn other_whiteouts_are_refused() {
    for (path, error) in [
        (".wh.", "a whiteout of no name"),
        ("a/.wh..", "a whiteout of no name"),
        (".wh...", "a whiteout of no name"),
        (".wh..wh.plnk", "an unknown whiteout"),
        (".wh.a/b", "is below a whiteout"),
    ] {
        refuses(&[&[file(path, "")]], &format!("layer 1: {path}: {error}"));
    }
    for entry in [file(".wh.a", "data"), dir(".wh.a"), link(".wh.a", "b")] {
        refuses(&[&[entry]], "layer 1: .wh.a: a whiteout is an empty file");
    }
}

#[test]
fn links_are_kept_and_not_followed() {
    gives(
        &[&[link("a", "../../etc/passwd"), link("b", "/no")]],
        &["a->../../etc/passwd", "b->/no"],
    );
    let bad = "layer 1: a: a link to an empty, broken or too long path";
    refuses(&[&[link("a", "")]], bad);
    let target = |t: &[u8]| [pax(&[("linkpath", t)]), link("a", "short")];
    refuses(&[&target(b"a\0b")], bad);
    refuses(&[&target(&[b'a'; 4096])], bad);
    assert!(merged(LIMITS, &[&target(&[b'a'; 4095])]).is_ok());
}

/// Names of one file share its data, which counts once and until the last
/// goes.
#[test]
fn a_hard_link_is_a_second_name() {
    let limits = Limits {
        data: 8192,
        ..LIMITS
    };
    let data = "x".repeat(4097);
    let first = [file("a", &data), hard("d/b", "./a"), hard("a", "a")];
    let tree = merged(limits, &[&first, &[file(".wh.a", "")]]).unwrap();
    let mut out = Vec::new();
    shown(tree.root(), "", &mut out);
    assert_eq!(out, ["d/".into(), format!("d/b={data}")]);

    let full = merged(limits, &[&first, &[file(".wh.a", "")], &[file("c", "1")]]);
    assert!(full.is_err());
    let room = [
        file(".wh.a", ""),
        file("d/.wh..wh..opq", ""),
        file("c", &data),
    ];
    assert!(merged(limits, &[&first, &room]).is_ok());

    for (entries, to) in [
        (vec![hard("b", "no")], "no"),
        (vec![dir("d"), hard("b", "d")], "d"),
        (vec![link("l", "a"), hard("b", "l")], "l"),
        (vec![hard("b", "a"), file("a", "")], "a"),
    ] {
        let error = format!("layer 1: b: a hard link to {to}, no file before it");
        refuses(&[&entries], &error);
    }
    refuses(&[&[hard("b", "../a")]], "layer 1: b: a path with a \"..\"");
}

#[test]
fn devices_and_sparse_files_are_refused() {
    for (kind, what) in [
        (b'3', "a device"),
        (b'4', "a device"),
        (b'6', "a FIFO"),
        (b'S', "a sparse file"),
        (b'Z', "an entry of an unknown kind"),
    ] {
        refuses(
            &[&[raw(kind, b"a", b"", b"")]],
            &format!("layer 1: a: is {what}"),
        );
    }
    let sparse = [pax(&[("GNU.sparse.major", b"1")]), file("a", "")];
    refuses(&[&sparse], "layer 1: a: is a sparse file");
}

#[test]
fn what_the_kernel_keeps_is_left_out_or_refused() {
    let dev = [
        dir("dev"),
        raw(b'3', b"dev/null", b"", b""),
        file("dev/x", "data"),
        file("a", ""),
    ];
    gives(&[&dev], &["a="]);
    assert!(merged(LIMITS, &[&dev]).unwrap().left_out_dev());
    assert!(!merged(LIMITS, &[&[dir("a/dev")]]).unwrap().left_out_dev());
    gives(&[&[dir("run/lock")]], &["run/", "run/lock/"]);
    for path in ["run/rhizo", "./run//rhizo/chan", "run/.wh.rhizo"] {
        refuses(
            &[&[file(path, "")]],
            &format!("layer 1: {path}: is the kernel's"),
        );
    }
}

/// Spec `images`, "A decompression bomb", and the other limits, each at what
/// it lets through and one past it.
#[test]
fn an_image_is_refused_past_each_limit() {
    let files = |n: usize| {
        (0..n)
            .map(|i| file(&format!("d/{i}"), ""))
            .collect::<Vec<_>>()
    };
    let limits = Limits { names: 5, ..LIMITS };
    assert!(merged(limits, &[&files(4)]).is_ok());
    let error = merged(limits, &[&files(5)]).unwrap_err();
    assert_eq!(error, "layer 1: d/4: the image has more than 5 files");
    let deep = merged(limits, &[&[dir("1/2/3/4/5/6")]]).unwrap_err();
    assert_eq!(
        deep,
        "layer 1: 1/2/3/4/5/6: the image has more than 5 files"
    );

    let limits = Limits {
        entries: 4,
        ..LIMITS
    };
    assert!(merged(limits, &[&files(2), &files(2)]).is_ok());
    let error = merged(limits, &[&files(2), &files(3)]).unwrap_err();
    assert_eq!(error, "layer 2: has too many entries");

    let limits = Limits {
        layers: 2,
        ..LIMITS
    };
    assert!(merged(limits, &[&[], &[]]).is_ok());
    let error = merged(limits, &[&[], &[], &[]]).unwrap_err();
    assert_eq!(error, "the image has more than 2 layers");

    // A replaced file makes room for the next, in blocks and not in bytes read.
    let limits = Limits {
        data: 1 << 20,
        ..LIMITS
    };
    let half = "x".repeat(1 << 19);
    let two = [file("a", &half), file("b", &half)];
    assert!(merged(limits, &[&two, &two]).is_ok());
    let error = merged(limits, &[&two, &[file("c", "1")]]).unwrap_err();
    assert_eq!(error, "layer 2: c: the files take more than 1 MiB");
    let limits = Limits {
        bytes: 2 << 20,
        ..LIMITS
    };
    assert!(merged(limits, &[&two]).is_ok());
    let error = merged(limits, &[&two, &two]).unwrap_err();
    assert_eq!(error, "layer 2: b: takes too many bytes unpacked");

    // Archives without an end: of zeros, and of one file's data.
    let mut tree = Tree::new(limits);
    let error = "layer 1: takes too many bytes unpacked";
    assert_eq!(tree.add(repeat(0)).unwrap_err(), error);
    let endless = header(b'0', b"dev/x", b"", 0o77777777777);
    let error = Tree::new(limits).add(endless.chain(repeat(1))).unwrap_err();
    assert_eq!(error, "layer 1: dev/x: takes too many bytes unpacked");
}

/// What a header says is not believed: the memory taken follows the bytes.
#[test]
fn a_lying_size_is_refused() {
    let data = LIMITS.data as usize;
    for (size, error) in [
        (1, "ends inside an entry's data"),
        (data, "ends inside an entry's data"),
        (data + 1, "the files take more than 256 MiB"),
    ] {
        let mut tree = Tree::new(LIMITS);
        let layer = header(b'0', b"a", b"", size);
        assert_eq!(
            tree.add(&layer[..]).unwrap_err(),
            format!("layer 1: a: {error}")
        );
    }
    refuses(
        &[&[pax(&[("size", b"9")]), file("a", "data")]],
        "layer 1: two sizes for one entry",
    );
    let long = [header(b'L', b"", b"", (1 << 20) + 1)];
    refuses(
        &[&long],
        "layer 1: records of 1048577 bytes before an entry",
    );
    for kind in *b"125" {
        let entry = raw(kind, b"b", b"a", b"data");
        refuses(&[&[entry]], "layer 1: data after a link or a directory");
    }
}

/// Bytes two readers could take for different entries.
#[test]
fn an_archive_of_two_readings_is_refused() {
    let long = |kind, name: &[u8]| raw(kind, b"././@LongLink", b"", &[name, b"\0"].concat());
    let name = "n".repeat(150);
    gives(
        &[&[
            long(b'L', name.as_bytes()),
            long(b'K', b"to"),
            link("n", "t"),
        ]],
        &[&format!("{name}->to")],
    );
    let two = "layer 1: two names or sizes for one entry";
    refuses(&[&[long(b'L', b"a"), long(b'L', b"b"), file("c", "")]], two);
    refuses(
        &[&[long(b'L', b"a"), pax(&[("path", b"b")]), file("c", "")]],
        two,
    );
    refuses(
        &[&[pax(&[("path", b"a"), ("path", b"b")]), file("c", "")]],
        two,
    );

    let mut all = pax(&[("path", b"a")]);
    all[156] = b'g';
    let all = summed(all[..512].to_vec())
        .into_iter()
        .chain(all[512..].iter().copied());
    let error = "layer 1: one path, target or size for all its entries";
    refuses(&[&[all.collect(), file("c", "")]], error);

    let zeros = vec![0; 512];
    let behind = [file("a", ""), zeros, file("b", "")];
    refuses(&[&behind], "layer 1: holds more after its end");
    let alone = [pax(&[("path", b"a")])];
    refuses(&[&alone], "layer 1: ends after a long name or its records");
    let mut wrong = file("a", "");
    wrong[0] = b'b';
    refuses(&[&[wrong]], "layer 1: is no tar archive, or a damaged one");
    for broken in [
        "9999 path=a\n",
        "10 path=ab",
        "x path=a\n",
        "8 patha\n",
        "0 a=b\n",
        "3 a=b\n",
    ] {
        let records = raw(b'x', b"", b"", broken.as_bytes());
        refuses(
            &[&[records, file("a", "")]],
            "layer 1: broken records before an entry",
        );
    }
}

/// What an error quotes of an image cannot steer the terminal, nor fill it.
#[test]
fn an_error_shows_a_name_escaped() {
    refuses(
        &[&[file("\x1b[2J/..", "")]],
        "layer 1: \\u{1b}[2J/..: a path with a \"..\"",
    );
}

#[derive(Clone, Debug)]
struct Made {
    kind: u8,
    path: String,
    target: String,
    size: usize,
}

/// Paths and kinds that mostly go together, and now and then what is refused.
fn entries() -> impl Strategy<Value = Vec<Made>> {
    let good = prop::sample::select(vec!["a", "b", "c", "d", ".", "", "a\\", " "]);
    let odd = prop::sample::select(vec![
        "..",
        "dev",
        "run",
        "rhizo",
        ".wh.",
        ".wh...",
        ".wh..wh.x",
        ".wh.a",
    ]);
    let last = prop_oneof![
        8 => good.clone(),
        2 => prop::sample::select(vec![".wh.a", ".wh.b", ".wh..wh..opq"]),
        1 => odd.clone(),
    ];
    let above = prop::collection::vec(prop_oneof![40 => good, 1 => odd], 0..3);
    let path = (above, last).prop_map(|(mut p, last)| {
        p.push(last);
        p.join("/")
    });
    let kind = prop_oneof![
        40 => prop::sample::select(b"0005552".to_vec()),
        4 => Just(b'1'),
        1 => prop::sample::select(b"36SLx".to_vec()),
    ];
    let made = (
        kind,
        path.clone(),
        path,
        prop::sample::select(vec![1, 600, 5000]),
    );
    let made = made.prop_map(|(kind, path, target, size)| Made {
        kind,
        size: if kind == b'0' && !path.contains(".wh.") {
            size
        } else {
            0
        },
        path,
        target,
    });
    prop::collection::vec(made, 0..8)
}

/// What a tree must be, whatever it was made of.
fn sound(dir: &Dir, depth: usize, names: &mut usize, files: &mut Vec<Rc<Vec<u8>>>) {
    assert!(depth <= 128);
    for (name, node) in &dir.names {
        *names += 1;
        assert!(!matches!(&name[..], b"" | b"." | b".."), "{name:?}");
        assert!(!name.contains(&b'/') && !name.contains(&0), "{name:?}");
        assert!(name.len() <= 255 && !name.starts_with(b".wh."), "{name:?}");
        match &node.what {
            What::Dir(below) => sound(below, depth + 1, names, files),
            What::File(file) if files.iter().any(|f| Rc::ptr_eq(f, file)) => {}
            What::File(file) => files.push(file.clone()),
            What::Link(to) => assert!((1..=4095).contains(&to.len()) && !to.contains(&0)),
        }
    }
}

fn check(tree: &Tree, limits: Limits) {
    let (mut names, mut files) = (0, Vec::new());
    sound(tree.root(), 0, &mut names, &mut files);
    assert!(names <= limits.names);
    let blocks = files.iter().map(|f| f.len().next_multiple_of(4096) as u64);
    assert!(blocks.sum::<u64>() <= limits.data);
    assert!(!tree.root().names.contains_key(&b"dev"[..]));
    if let Some(What::Dir(run)) = tree.root().names.get(&b"run"[..]).map(|n| &n.what) {
        assert!(!run.names.contains_key(&b"rhizo"[..]));
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(2000))]

    /// Required by decision 8 of `add-images`: a tree that is accepted holds
    /// plain names only, within the limits, whatever the layers were. Whole
    /// entries, some at odds with each other, and some bytes changed.
    #[test]
    fn a_tree_has_plain_names_only(
        layers in prop::collection::vec(entries(), 1..4),
        noise in prop::option::weighted(0.2, (any::<prop::sample::Index>(), any::<u8>(), any::<bool>())),
    ) {
        let limits = Limits { names: 12, data: 32768, ..LIMITS };
        let mut tree = Tree::new(limits);
        for (i, layer) in layers.iter().enumerate() {
            let mut bytes: Vec<u8> = (layer.iter())
                .flat_map(|m| {
                    raw(m.kind, m.path.as_bytes(), m.target.as_bytes(), &vec![b'z'; m.size])
                })
                .collect();
            if let Some((at, byte, sum)) = noise && i == 0 && !bytes.is_empty() {
                let at = at.index(bytes.len());
                bytes[at] = byte;
                let start = at / 512 * 512;
                if sum {
                    let whole = summed(bytes[start..start + 512].to_vec());
                    bytes[start..start + 512].copy_from_slice(&whole);
                }
            }
            if tree.add(&bytes[..]).is_err() {
                return Ok(());
            }
            check(&tree, limits);
        }
    }

    /// Any bytes at all, as a layer.
    #[test]
    fn any_bytes_are_refused_or_a_tree(bytes in prop::collection::vec(any::<u8>(), 0..2048)) {
        let mut tree = Tree::new(LIMITS);
        if tree.add(&bytes[..]).is_ok() {
            check(&tree, LIMITS);
        }
    }
}
