//! Host tests of symbolic links (task 1.1 of `add-images`).

use super::*;
use proptest::prelude::*;
use std::format;
use std::sync::Mutex;
use std::vec::Vec;

const READ: OpenFlags = OpenFlags {
    read: true,
    write: false,
    create: false,
    exclusive: false,
    truncate: false,
    append: false,
    directory: false,
};
const NEW: OpenFlags = OpenFlags {
    write: true,
    create: true,
    ..READ
};

fn read(fs: &mut Fs, path: &[u8]) -> Result<Vec<u8>> {
    let fd = fs.open(None, path, READ, 0)?;
    let mut buf = [0; 64];
    let n = fs.read(fd, &mut buf, None);
    fs.close(fd)?;
    Ok(buf[..n?].to_vec())
}

fn listed(fs: &mut Fs, path: &[u8]) -> Vec<(Vec<u8>, Kind)> {
    let flags = OpenFlags {
        directory: true,
        ..READ
    };
    let fd = fs.open(None, path, flags, 0).unwrap();
    let mut out = Vec::new();
    fs.read_dir(fd, |e| {
        out.push((e.name.clone(), e.kind));
        true
    })
    .unwrap();
    fs.close(fd).unwrap();
    out.split_off(2)
}

/// A lock that runs what a writer does each time before it is taken: it
/// changes the volume between any two holds of a reader.
struct Beside<F>(Mutex<(Tree, F)>);

impl<F: FnMut(&mut Tables) + Send> view::Lock for Beside<F> {
    fn with(&self, f: &mut dyn FnMut(&mut Tables)) {
        let mut both = self.0.try_lock().expect("a volume is never locked twice");
        let (tree, writer) = &mut *both;
        writer(tree.tables());
        f(tree.tables());
    }
}

fn beside(
    writer: impl FnMut(&mut Tables) + Send + 'static,
) -> impl FnOnce(Tables) -> Box<dyn Lock> {
    |tree| Box::new(Beside(Mutex::new((Tree::new(tree), writer))))
}

/// Spec `files`, "A linked directory".
#[test]
fn a_linked_directory_leads_to_its_files() {
    let mut fs = Fs::new();
    fs.put_file(b"/usr/lib/a.so", b"code").unwrap();
    fs.symlink(b"usr/lib", None, b"/lib").unwrap();
    fs.symlink(b"/lib", None, b"/usr/abs").unwrap();
    fs.symlink(b"../lib/a.so", None, b"/usr/lib/up").unwrap();
    for path in [&b"/lib/a.so"[..], b"/usr/abs/a.so", b"/lib//up", b"lib/up"] {
        assert_eq!(read(&mut fs, path).unwrap(), b"code", "{path:?}");
        assert_eq!(fs.stat(None, path), fs.stat(None, b"/usr/lib/a.so"));
        assert_eq!(fs.file_at(path), fs.file_at(b"/usr/lib/a.so"));
    }
    // A working directory and a descriptor are those of the directory.
    fs.chdir(b"/usr/abs").unwrap();
    assert_eq!(fs.getcwd(), b"/usr/lib");
    let dir = fs.open(None, b"/lib/", READ, 0).unwrap();
    assert_eq!(fs.stat(Some(dir), b"up"), fs.stat(None, b"/usr/lib/a.so"));
    // Made, removed and moved through it.
    fs.mkdir(None, b"/lib/x").unwrap();
    fs.write_file(b"/lib/x/f", b"1").unwrap();
    fs.rename(None, b"/lib/x/f", None, b"/usr/abs/g").unwrap();
    assert_eq!(read(&mut fs, b"/usr/lib/g").unwrap(), b"1");
    fs.unlink(None, b"/lib/x", true).unwrap();
    fs.bind_name(None, b"/lib/sock", 7).unwrap();
    fs.symlink(b"lib/sock", None, b"/usr/s").unwrap();
    assert_eq!(fs.socket_name(None, b"/usr/s"), Ok(7));
    let names: Vec<_> = listed(&mut fs, b"/lib").into_iter().map(|e| e.0).collect();
    assert_eq!(names, [&b"a.so"[..], b"g", b"sock", b"up"]);
    assert_eq!(read(&mut fs, b"/lib/a.so/x"), Err(Error::NotDir));
}

/// Spec `files`, "A loop", and the 40 links Linux follows for one path.
#[test]
fn a_path_follows_at_most_40_links() {
    let mut fs = Fs::new();
    fs.symlink(b"self", None, b"/self").unwrap();
    fs.symlink(b"/b", None, b"/a").unwrap();
    fs.symlink(b"/a/x", None, b"/b").unwrap();
    for path in [&b"/self"[..], b"/self/x", b"/a", b"/b/"] {
        assert_eq!(read(&mut fs, path), Err(Error::Loop), "{path:?}");
        assert_eq!(fs.stat(None, path), Err(Error::Loop));
        assert_eq!(fs.open(None, path, NEW, 1), Err(Error::Loop));
        assert_eq!(fs.write_file(path, b"x"), Err(Error::Loop));
    }
    assert_eq!(Error::Loop.errno(), 40);
    fs.put_file(b"/l0", b"end").unwrap();
    for i in 1..=41 {
        let (to, name) = (format!("l{}", i - 1), format!("/l{i}"));
        fs.symlink(to.as_bytes(), None, name.as_bytes()).unwrap();
    }
    assert_eq!(read(&mut fs, b"/l40").unwrap(), b"end");
    assert_eq!(read(&mut fs, b"/l41"), Err(Error::Loop));
    // One directory's link, met 41 times on one path.
    fs.symlink(b".", None, b"/dot").unwrap();
    let times = |n| [&b"/dot".repeat(n)[..], b"/l0"].concat();
    assert_eq!(read(&mut fs, &times(40)).unwrap(), b"end");
    assert_eq!(read(&mut fs, &times(41)), Err(Error::Loop));
}

/// However long the targets of the links on a path, following them ends
/// after 16 KiB of them.
#[test]
fn long_targets_are_followed_up_to_a_bound() {
    let mut fs = Fs::new();
    fs.put_file(b"/f", b"end").unwrap();
    let long = [&b"./".repeat(2047)[..], b"f"].concat();
    assert_eq!(long.len(), TARGET_MAX);
    let to = |next: &[u8]| [&long[..TARGET_MAX - next.len()], next].concat();
    fs.symlink(&long, None, b"/1").unwrap();
    for i in 2..=5u8 {
        let next = to(&[b'/', b'0' + i - 1]);
        fs.symlink(&next, None, &[b'/', b'0' + i]).unwrap();
    }
    assert_eq!(read(&mut fs, b"/4").unwrap(), b"end");
    assert_eq!(read(&mut fs, b"/5"), Err(Error::NameTooLong));
}

#[test]
fn operations_on_a_link_leave_what_it_names() {
    let mut fs = Fs::new();
    fs.put_file(b"/d/f", b"data").unwrap();
    fs.symlink(b"f", None, b"/d/l").unwrap();
    fs.symlink(b"d", None, b"/dir").unwrap();
    fs.symlink(b"gone", None, b"/none").unwrap();
    let exists = Err(Error::Exists);
    assert_eq!(
        listed(&mut fs, b"/d"),
        [(b"f".to_vec(), Kind::File), (b"l".to_vec(), Kind::Link)]
    );
    // What makes a new name does not follow one that is taken by a link.
    for path in [&b"/d/l"[..], b"/none"] {
        let only = OpenFlags {
            exclusive: true,
            ..NEW
        };
        assert_eq!(fs.open(None, path, only, 1), Err(Error::Exists));
        assert_eq!(fs.mkdir(None, path), exists);
        assert_eq!(fs.symlink(b"x", None, path), exists);
        assert_eq!(fs.bind_name(None, path, 1), exists);
        assert_eq!(fs.unlink(None, path, true), Err(Error::NotDir));
    }
    for slash in [true, false] {
        assert_eq!(fs.unlink(None, b"/dir/", slash), Err(Error::NotDir));
    }
    // Moved, over another link too: each keeps its own target.
    fs.rename(None, b"/d/l", None, b"/none").unwrap();
    assert_eq!(read(&mut fs, b"/none"), Err(Error::NotFound));
    assert_eq!(read(&mut fs, b"/d/l"), Err(Error::NotFound));
    fs.rename(None, b"/none", None, b"/d/l").unwrap();
    assert_eq!(read(&mut fs, b"/d/l").unwrap(), b"data");
    fs.rename(None, b"/dir", None, b"/dir2").unwrap();
    assert_eq!(read(&mut fs, b"/dir2/f").unwrap(), b"data");
    fs.unlink(None, b"/d/l", false).unwrap();
    fs.unlink(None, b"/dir2", false).unwrap();
    assert_eq!(read(&mut fs, b"/d/f").unwrap(), b"data");
    // Opened to be made, a link that leads nowhere makes what it names.
    fs.symlink(b"d/new", None, b"/to").unwrap();
    let fd = fs.open(None, b"/to", NEW, 1).unwrap();
    fs.close(fd).unwrap();
    assert_eq!(fs.stat(None, b"/d/new").unwrap().kind, Kind::File);
}

/// A target counts against the cell's memory while its link exists, in a
/// volume and in views too, and a refusal changes nothing.
#[test]
fn a_target_counts_while_its_link_exists() {
    let mut fs = Fs::new();
    fs.put_file(b"/v/f", b"data").unwrap();
    let before = fs.charged();
    let long = [b'x'; TARGET_MAX + 1];
    let bad: [(&[u8], &[u8], Error); 7] = [
        (b"", b"/v/l", Error::NotFound),
        (&long, b"/v/l", Error::NameTooLong),
        (b"a\0b", b"/v/l", Error::Invalid),
        (b"f", b"/v/f", Error::Exists),
        (b"f", b"/v/l/", Error::NotFound),
        (b"f", b"/no/l", Error::NotFound),
        (b"f", b"/dev/l", Error::ReadOnly),
    ];
    for (target, path, error) in bad {
        assert_eq!(fs.symlink(target, None, path), Err(error));
    }
    assert_eq!(fs.charged(), before);
    fs.symlink(&long[1..], None, b"/v/l").unwrap();
    let linked = before + NAME_COST + 1 + TARGET_MAX as u64;
    assert_eq!(fs.charged(), linked);

    let mut other = Fs::new();
    let empty = other.charged();
    let view = fs.snapshot(b"/v").unwrap();
    other.mount_snapshot(b"/m", &view).unwrap();
    // `/m` and `/v` have names as long.
    assert_eq!(other.charged() - empty, linked);
    other.unmount(b"/m").unwrap();
    assert_eq!(other.charged() - empty, NAME_COST + 1);

    let volume = fs.share(b"/v", beside(|_| ())).unwrap();
    assert_eq!(fs.charged(), linked);
    // It holds all but the name of `/v`, and has room for one like it.
    volume.set_limit(linked);
    assert_eq!(fs.symlink(b"ab", None, b"/v/2"), Err(Error::NoSpace));
    assert_eq!(fs.charged(), linked);
    fs.symlink(b"a", None, b"/v/2").unwrap();
    for name in [&b"/v/2"[..], b"/v/l"] {
        fs.unlink(None, name, false).unwrap();
    }
    assert_eq!(fs.charged(), before);
}

/// Without room for the directory it would copy, nothing is made.
#[test]
fn a_link_is_refused_without_memory_for_its_directory() {
    let mut parent = Fs::new();
    parent.put_file(b"/d/f", b"data").unwrap();
    let mut fs = parent.clone();
    fs.own();
    let before = fs.charged();
    assert_eq!(fs.symlink(b"f", None, b"/d/l"), Err(Error::NoMemory));
    assert_eq!(fs.charged(), before);
    assert_eq!(listed(&mut fs, b"/d").len(), 1);
    fs.grant();
    fs.symlink(b"f", None, b"/d/l").unwrap();
    assert_eq!(read(&mut fs, b"/d/l").unwrap(), b"data");
    assert_eq!(read(&mut parent, b"/d/l"), Err(Error::NotFound));
}

/// Spec `files`, "A link in a view": of a snapshot and of a live one, for
/// whoever gave it too.
#[test]
fn a_link_does_not_lead_out_of_its_view() {
    let mut owner = Fs::new();
    owner.put_file(b"/etc/passwd", b"owner").unwrap();
    owner.put_file(b"/v/etc/passwd", b"view").unwrap();
    owner.symlink(b"/etc/passwd", None, b"/v/abs").unwrap();
    owner.symlink(b"/", None, b"/v/etc/root").unwrap();
    owner
        .symlink(b"../../../etc/passwd", None, b"/v/etc/up")
        .unwrap();
    let mut has = Fs::new();
    has.put_file(b"/etc/passwd", b"mine").unwrap();
    let hasnt = Fs::new();
    let view = owner.snapshot(b"/v").unwrap();
    let volume = owner.share(b"/v", beside(|_| ())).unwrap();
    let mut cells = vec![(owner, &b"/v"[..])];
    for fs in [has, hasnt] {
        for live in [true, false] {
            let mut fs = fs.clone();
            match live {
                true => fs.mount_live(b"/m", &volume, true).unwrap(),
                false => fs.mount_snapshot(b"/m", &view).unwrap(),
            }
            cells.push((fs, b"/m"));
        }
    }
    let out = Error::CrossDevice;
    for (fs, at) in &mut cells {
        fs.symlink(at, None, b"/in").unwrap();
        for at in [*at, b"/in"] {
            let path = |name: &[u8]| [at, name].concat();
            let abs = path(b"/abs");
            assert_eq!(read(fs, &abs), Err(out));
            assert_eq!(fs.stat(None, &abs), Err(out));
            assert_eq!(fs.open(None, &abs, NEW, 1), Err(out));
            assert_eq!(fs.chdir(&path(b"/etc/root")), Err(out));
            assert_eq!(fs.mkdir(None, &path(b"/etc/root/d")), Err(out));
            let there = path(b"/etc/passwd");
            let moved = path(b"/etc/root/p");
            assert_eq!(fs.rename(None, &there, None, &moved), Err(out));
            assert_eq!(read(fs, &path(b"/etc/up")).unwrap(), b"view");
        }
        // From a working directory inside it.
        fs.chdir(&[at, &b"/etc"[..]].concat()).unwrap();
        assert_eq!(read(fs, b"root/passwd"), Err(out));
        assert_eq!(read(fs, b"up").unwrap(), b"view");
        assert_eq!(read(fs, b"../abs"), Err(out));
    }
}

/// Spec `files`, "Into the kernel's directory".
#[test]
fn only_a_cells_own_link_leads_to_the_kernels_directory() {
    let mut fs = Fs::new();
    fs.rhizo_put(Place::Kernel, Kept::Socket(3)).unwrap();
    fs.put_file(b"/v/f", b"").unwrap();
    fs.symlink(b"/run/rhizo/kernel", None, b"/v/k").unwrap();
    fs.symlink(b"/run/rhizo/kernel", None, b"/k").unwrap();
    let mut other = Fs::new();
    other.rhizo_put(Place::Kernel, Kept::Socket(4)).unwrap();
    let view = fs.snapshot(b"/v").unwrap();
    other.mount_snapshot(b"/m", &view).unwrap();
    fs.share(b"/v", beside(|_| ())).unwrap();
    assert_eq!(fs.rhizo_entry(None, b"/k"), Ok(Kept::Socket(3)));
    assert_eq!(
        fs.open(None, b"/k", READ, 0),
        fs.open(None, b"/run/rhizo/kernel", READ, 0)
    );
    assert!(fs.rhizo_entry(None, b"/v/k").is_err());
    assert_eq!(fs.open(None, b"/v/k", READ, 0), Err(Error::CrossDevice));
    assert_eq!(other.rhizo_entry(None, b"/m/k"), Err(Error::CrossDevice));
    assert_eq!(other.open(None, b"/m/k", READ, 0), Err(Error::CrossDevice));
    // The kernel's directory is never made where a cell's link leads.
    let mut fs = Fs::new();
    fs.mkdir(None, b"/tmp").unwrap();
    fs.symlink(b"tmp", None, b"/run").unwrap();
    assert!(fs.rhizo_put(Place::Kernel, Kept::Socket(3)).is_err());
    assert_eq!(listed(&mut fs, b"/tmp"), []);
}

/// What a path is made of: names that are files, directories and links, and
/// the ways up.
fn paths() -> impl Strategy<Value = Vec<u8>> {
    let part = prop::sample::select(vec!["a", "b", "c", "f", "..", ".", "secret", "m"]);
    (any::<bool>(), prop::collection::vec(part, 1..7)).prop_map(|(absolute, parts)| {
        let slash = if absolute { "/" } else { "" };
        [slash, &parts.join("/")].concat().into_bytes()
    })
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(400))]

    /// Spec `files`, "A link replaced while it is followed": the writer
    /// replaces a name with another link each time the volume is let go,
    /// and no path through it gives a file outside the view. The same for a
    /// snapshot of the view.
    #[test]
    fn no_path_through_links_leaves_a_view(
        links in prop::collection::vec((0usize..6, paths()), 1..12),
        paths in prop::collection::vec(paths(), 1..12),
        cwd in 0usize..3,
    ) {
        const AT: [&[u8]; 6] = [b"/a", b"/b", b"/d/a", b"/d/b", b"/d/e/a", b"/d/e/c"];
        let mut owner = Fs::new();
        owner.put_file(b"/secret", b"out").unwrap();
        for f in [&b"/v/f"[..], b"/v/d/f", b"/v/d/e/f"] {
            owner.put_file(f, b"in").unwrap();
        }
        for (at, target) in &links {
            let _ = owner.symlink(target, None, &[b"/v", AT[*at]].concat());
        }
        let snapshot = owner.snapshot(b"/v").unwrap();
        let mut turn = links.into_iter().cycle();
        let volume = owner.share(b"/v", beside(move |t| {
            let (at, target) = turn.next().unwrap();
            let _ = t.unlink(None, AT[at], false);
            t.symlink(&target, None, AT[at]).unwrap();
        })).unwrap();
        for live in [true, false] {
            let mut fs = Fs::new();
            for f in [&b"/secret"[..], b"/a/secret", b"/f", b"/a/f", b"/b/f", b"/d/f"] {
                fs.put_file(f, b"out").unwrap();
            }
            match live {
                true => fs.mount_live(b"/m", &volume, true).unwrap(),
                false => fs.mount_snapshot(b"/m", &snapshot).unwrap(),
            }
            let base = [&b"/m"[..], b"/m/d", b"/m/d/e"][cwd];
            fs.chdir(base).unwrap();
            for path in &paths {
                let inside = path.iter().position(|&b| b != b'/').unwrap();
                let whole = [base, b"/", &path[inside..]].concat();
                for path in [&path[inside..], &whole] {
                    if let Ok(data) = read(&mut fs, path) {
                        prop_assert_eq!(data, b"in", "{:?}", path);
                    }
                    if let Ok(stat) = fs.stat(None, path) {
                        prop_assert_ne!(stat.size, 3);
                    }
                    let new = [path, b"/new"].concat();
                    if let Ok(fd) = fs.open(None, &new, NEW, 1) {
                        fs.close(fd).unwrap();
                    }
                    if fs.chdir(path).is_ok() {
                        prop_assert!(fs.getcwd().starts_with(b"/m"));
                        fs.chdir(base).unwrap();
                    }
                }
            }
            // Nothing was made outside the view.
            for dir in [&b"/"[..], b"/a", b"/b", b"/d"] {
                prop_assert!(listed(&mut fs, dir).iter().all(|e| e.0 != b"new"));
            }
        }
    }
}
