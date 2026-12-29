//! Host tests of symbolic links (task 1.1 of `add-images`).

use super::view_tests::lock;
use super::*;
use proptest::prelude::*;
use std::format;
use std::string::String;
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
    nofollow: false,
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
    assert_eq!(fs.getcwd().unwrap(), b"/usr/lib");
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
    for path in [&b"/self"[..], b"/self/x", b"/a", b"/b"] {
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
/// whoever gave it too once another cell can write there.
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
    assert_eq!(read(&mut cells[0].0, b"/v/etc/up"), Err(out));
    cells[0].0.unlink(None, b"/v/etc/up", false).unwrap();
    let up = b"passwd";
    cells[0].0.symlink(up, None, b"/v/etc/up").unwrap();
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

/// Spec `files`, "Links of a directory shared to read": they lead where they
/// did, for the cell that shares it and no other, until another can write
/// there, by a view or as a copy of it, and then for good.
#[test]
fn a_shared_directorys_own_links_lead_out_until_another_writes() {
    let shared = || {
        let mut fs = Fs::new();
        fs.put_file(b"/usr/bin/mawk", b"awk").unwrap();
        fs.put_file(b"/usr/share/doc/f", b"in").unwrap();
        fs.put_file(b"/share/f", b"up").unwrap();
        for (target, at) in [
            (&b"/etc/alternatives/awk"[..], &b"/usr/bin/awk"[..]),
            (b"/usr/bin/mawk", b"/etc/alternatives/awk"),
            (b"doc/../../../share", b"/usr/share/up"),
            (b"/usr/share", b"/usr/share/doc/all"),
            (b"/usr/loop", b"/usr/loop"),
            (b"../new", b"/usr/new"),
            (b".", b"/usr/share/here"),
            (b"here/../../share", b"/usr/share/up2"),
        ] {
            if at.starts_with(b"/etc") {
                fs.mkdir(None, b"/etc").unwrap();
                fs.mkdir(None, b"/etc/alternatives").unwrap();
            }
            fs.symlink(target, None, at).unwrap();
        }
        let volume = fs
            .share(b"/usr", |t| Box::new(Mutex::new(Tree::new(t))))
            .unwrap();
        (fs, volume)
    };
    let (mut fs, volume) = shared();
    let mut reader = Fs::new();
    reader.mount_live(b"/m", &volume, false).unwrap();
    reader.symlink(b"/m", None, b"/link").unwrap();
    let out = Err(Error::CrossDevice);
    let leads = |fs: &mut Fs| {
        assert_eq!(read(fs, b"/usr/bin/awk").unwrap(), b"awk");
        assert_eq!(read(fs, b"/usr/share/up/f").unwrap(), b"up");
        assert_eq!(read(fs, b"/usr/share/doc/all/doc/f").unwrap(), b"in");
        assert_eq!(
            read(fs, b"/usr/share/doc/all/up/../share/f").unwrap(),
            b"up"
        );
        assert_eq!(read(fs, b"/usr/share/up2/f").unwrap(), b"up");
        assert_eq!(read(fs, b"/usr/loop"), Err(Error::Loop));
        // `..` of the path itself stays, as in any view.
        assert_eq!(read(fs, b"/usr/../bin/mawk").unwrap(), b"awk");
        // From a directory in it, and one opened there.
        fs.chdir(b"/usr/bin").unwrap();
        assert_eq!(read(fs, b"awk").unwrap(), b"awk");
        assert_eq!(read(fs, b"../share/up/f").unwrap(), b"up");
        let dir = fs.open(None, b"/usr/share", READ, 0).unwrap();
        assert_eq!(fs.stat(Some(dir), b"up/f"), fs.stat(None, b"/share/f"));
        fs.close(dir).unwrap();
        fs.chdir(b"/usr/share/up").unwrap();
        assert_eq!(fs.getcwd().unwrap(), b"/share");
        fs.chdir(b"/").unwrap();
    };
    leads(&mut fs);
    let fd = fs.open(None, b"/usr/new", NEW, 1).unwrap();
    fs.close(fd).unwrap();
    assert_eq!(fs.stat(None, b"/new").unwrap().kind, Kind::File);
    // The reader's do not, nor those of a snapshot.
    assert_eq!(read(&mut reader, b"/m/bin/awk"), out);
    assert_eq!(read(&mut reader, b"/m/share/up/f"), Err(Error::NotFound));

    let stops = |fs: &mut Fs| {
        assert_eq!(read(fs, b"/usr/bin/awk"), out);
        assert_eq!(read(fs, b"/usr/share/up/f"), out);
        assert_eq!(read(fs, b"/usr/share/doc/all/doc/f"), out);
        assert_eq!(read(fs, b"/usr/bin/mawk").unwrap(), b"awk");
    };
    // The cell suspended and back: its volume is mounted again.
    leads(&mut fs.clone());
    let mut writer = Fs::new();
    writer.mount_live(b"/m", &volume, true).unwrap();
    stops(&mut fs);
    writer.unmount_live(&volume).unwrap();
    stops(&mut fs);
    fs.keep_own(&volume, &mut None).unwrap();
    stops(&mut fs);

    let (mut fs, _volume) = shared();
    let mut copy = fs.clone();
    copy.is_a_copy();
    stops(&mut fs);
    stops(&mut copy);
}

/// A link that leads up out of a directory the cell shares, to one whose
/// path is too long to give, fails as that path does.
#[test]
fn a_link_up_to_a_path_too_long_is_refused() {
    let name = [b'd'; NAME_MAX];
    for (down, up) in [(15, Ok(b"up".to_vec())), (16, Err(Error::NameTooLong))] {
        let mut fs = Fs::new();
        for _ in 0..down {
            fs.mkdir(None, &name).unwrap();
            fs.chdir(&name).unwrap();
        }
        fs.mkdir(None, b"v").unwrap();
        let fd = fs.open(None, b"f", NEW, 1).unwrap();
        fs.write(fd, b"up", None).unwrap();
        fs.close(fd).unwrap();
        fs.symlink(b"../f", None, b"v/up").unwrap();
        fs.share(b"v", beside(|_| ())).unwrap();
        assert_eq!(read(&mut fs, b"v/up"), up);
    }
}

/// Spec `files`, "Programs of a shared directory": none starts from one the
/// cell shares live, by its name or by a link; with a snapshot given in its
/// place they go on starting, in the cell and in its copy.
#[test]
fn a_program_starts_from_a_directory_given_as_a_snapshot_only() {
    let mut fs = Fs::new();
    fs.put_file(b"/usr/bin/mawk", b"awk").unwrap();
    fs.put_file(b"/opt/tool", b"tool").unwrap();
    fs.mkdir(None, b"/etc").unwrap();
    fs.symlink(b"/usr/bin/mawk", None, b"/etc/awk").unwrap();
    fs.symlink(b"/etc/awk", None, b"/usr/bin/awk").unwrap();
    fs.symlink(b"/opt/tool", None, b"/usr/bin/tool").unwrap();
    let names = [&b"/usr/bin/mawk"[..], b"/usr/bin/awk", b"/usr/bin/tool"];
    let mut other = Fs::new();
    let view = fs.snapshot(b"/usr").unwrap();
    other.mount_snapshot(b"/m", &view).unwrap();
    let copy = fs.clone();
    copy.is_a_copy();
    for (fs, name) in [&fs, &copy].into_iter().flat_map(|f| names.map(|n| (f, n))) {
        assert!(fs.held_file(None, name).is_ok());
    }
    let volume = fs.share(b"/usr", beside(|_| ())).unwrap();
    let starts = |fs: &Fs| names.map(|n| fs.held_file(None, n).err());
    let no = Some(Error::NoDevice);
    // The last leads out, to a file of the cell's own.
    assert_eq!(starts(&fs), [no, no, None]);
    Fs::new().mount_live(b"/m", &volume, true).unwrap();
    let out = Some(Error::CrossDevice);
    assert_eq!(starts(&fs), [no, out, out]);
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
    let volume = fs.share(b"/v", beside(|_| ())).unwrap();
    assert_eq!(fs.rhizo_entry(None, b"/k"), Ok(Kept::Socket(3)));
    assert_eq!(fs.rhizo_entry(None, b"/v/k"), Ok(Kept::Socket(3)));
    Fs::new().mount_live(b"/m", &volume, true).unwrap();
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
                        prop_assert!(fs.getcwd().unwrap().starts_with(b"/m"));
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

/// A call made on a cell's files and on this host's.
#[derive(Clone)]
enum Call {
    Link(Vec<u8>, Vec<u8>),
    Create(Vec<u8>, bool),
    Dir(Vec<u8>),
    Remove(Vec<u8>, bool),
    Rename(Vec<u8>, Vec<u8>),
    Look(Vec<u8>),
}

impl core::fmt::Debug for Call {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        let p = |b: &Vec<u8>| String::from_utf8_lossy(b).into_owned();
        match self {
            Call::Link(a, b) => write!(f, "symlink {} {}", p(a), p(b)),
            Call::Create(a, only) => write!(f, "create {} exclusive={only}", p(a)),
            Call::Dir(a) => write!(f, "mkdir {}", p(a)),
            Call::Remove(a, dir) => write!(f, "unlink {} dir={dir}", p(a)),
            Call::Rename(a, b) => write!(f, "rename {} {}", p(a), p(b)),
            Call::Look(a) => write!(f, "stat {}", p(a)),
        }
    }
}

fn calls() -> impl Strategy<Value = Vec<Call>> {
    // One `..` a path at most, so 40 links and a path climb fewer than the
    // directories the test is under.
    let part = || prop::sample::select(vec!["a", "b", "c", "d", "."]);
    let parts = (
        prop::collection::vec(part(), 0..3),
        prop::bool::weighted(0.3),
        prop::collection::vec(part(), 0..2),
        prop::bool::weighted(0.15),
    );
    let path = parts.prop_map(|(mut before, up, after, slash)| {
        before.extend(up.then_some(".."));
        before.extend(after);
        let mut path = before.join("/");
        if path.is_empty() {
            path.push('a');
        }
        path.push_str(if slash { "/" } else { "" });
        path.into_bytes()
    });
    let name = prop::sample::select(vec![&b"a"[..], b"b", b"c", b"a/a", b"a/b", b"b/c"]);
    let call = (0u8..8, path.clone(), path, name).prop_map(|(kind, a, b, name)| match kind {
        0..=2 => Call::Link(a, name.to_vec()),
        3 => Call::Create(a, b.len() % 2 == 0),
        4 => Call::Dir(a),
        5 => Call::Remove(a, b.len() % 2 == 0),
        6 => Call::Rename(a, b),
        _ => Call::Look(a),
    });
    // Not what has nothing to do with links: the error for removing or
    // moving `.` and `..`, which is `EBUSY` in a cell.
    let named = |p: &[u8]| !p.ends_with(b".") && !p.ends_with(b"./");
    prop::collection::vec(
        call.prop_filter("a name", move |c| match c {
            Call::Remove(at, _) => named(at),
            Call::Rename(from, to) => named(from) && named(to),
            _ => true,
        }),
        1..24,
    )
}

type Did = core::result::Result<(), i32>;

/// Directories down a path that no `..` of [`calls`] climbs.
const DEEP: usize = 48;

fn on_cell(fs: &mut Fs, call: &Call) -> Did {
    match call {
        Call::Link(target, at) => fs.symlink(target, None, at),
        Call::Create(at, exclusive) => fs
            .open(
                None,
                at,
                OpenFlags {
                    exclusive: *exclusive,
                    ..NEW
                },
                1,
            )
            .and_then(|fd| fs.close(fd)),
        Call::Dir(at) => fs.mkdir(None, at),
        Call::Remove(at, dir) => fs.unlink(None, at, *dir),
        Call::Rename(from, to) => fs.rename(None, from, None, to),
        Call::Look(at) => fs.stat(None, at).map(|_| ()),
    }
    .map_err(|e| e.errno() as i32)
}

#[cfg(target_os = "linux")]
fn on_linux(root: &std::path::Path, call: &Call) -> Did {
    use std::os::unix::ffi::OsStrExt;
    let at = |p: &[u8]| {
        let whole = [root.as_os_str().as_bytes(), b"/", p].concat();
        std::path::PathBuf::from(std::ffi::OsStr::from_bytes(&whole))
    };
    let made = |exclusive| {
        let mut o = std::fs::OpenOptions::new();
        o.write(true).create(true).create_new(exclusive);
        o
    };
    match call {
        Call::Link(target, name) => {
            std::os::unix::fs::symlink(std::ffi::OsStr::from_bytes(target), at(name))
        }
        Call::Create(p, exclusive) => made(*exclusive).open(at(p)).map(|_| ()),
        Call::Dir(p) => std::fs::create_dir(at(p)),
        Call::Remove(p, true) => std::fs::remove_dir(at(p)),
        Call::Remove(p, false) => std::fs::remove_file(at(p)),
        Call::Rename(from, to) => std::fs::rename(at(from), at(to)),
        Call::Look(p) => std::fs::metadata(at(p)).map(|_| ()),
    }
    .map_err(|e| e.raw_os_error().unwrap())
}

/// Every name under `at`, a path from the working directory, and its kind.
fn tree_of_cell(fs: &mut Fs, at: &str, out: &mut Vec<(String, Kind)>) {
    for (name, kind) in listed(fs, at.as_bytes()) {
        let path = format!("{at}/{}", String::from_utf8(name).unwrap());
        out.push((path.clone(), kind));
        if kind == Kind::Dir {
            tree_of_cell(fs, &path, out);
        }
    }
}

#[cfg(target_os = "linux")]
fn tree_of_linux(root: &std::path::Path, at: &str, out: &mut Vec<(String, Kind)>) {
    let mut found: Vec<_> = std::fs::read_dir(root.join(at))
        .unwrap()
        .map(|e| e.unwrap())
        .collect();
    found.sort_by_key(|e| e.file_name());
    for e in found {
        let path = format!("{at}/{}", e.file_name().into_string().unwrap());
        let kind = match e.file_type().unwrap() {
            t if t.is_dir() => Kind::Dir,
            t if t.is_symlink() => Kind::Link,
            _ => Kind::File,
        };
        out.push((path.clone(), kind));
        if kind == Kind::Dir {
            tree_of_linux(root, &path, out);
        }
    }
}

/// Whether both did the same. Which of two faults is told first is not
/// compared where there may be two: the names of a `rename`, and a file to
/// make through a target that ends in `/` (`EISDIR`) and leads nowhere.
fn same(call: &Call, cell: &Did, linux: &Did) -> bool {
    cell == linux
        || match call {
            Call::Rename(..) => cell.is_err() && linux.is_err(),
            Call::Create(..) => cell.is_err() && linux == &Err(21),
            _ => false,
        }
}

#[cfg(target_os = "linux")]
proptest! {
    #![proptest_config(ProptestConfig::with_cases(600))]

    /// Each call on paths through links does what it does on this host's
    /// Linux, and fails with the same number; they leave the same names.
    #[test]
    fn paths_through_links_lead_where_linux_leads(calls in calls()) {
        static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let top = std::env::temp_dir().join(format!("rhizo-links-{}-{n}", std::process::id()));
        let root = top.join("deep/".repeat(DEEP));
        std::fs::create_dir_all(&root).unwrap();
        let mut fs = Fs::new();
        for i in 1..=DEEP {
            fs.mkdir(None, &b"/deep".repeat(i)).unwrap();
        }
        fs.chdir(&b"/deep".repeat(DEEP)).unwrap();
        let mut both = Vec::new();
        for call in &calls {
            both.push((call, on_cell(&mut fs, call), on_linux(&root, call)));
            let (_, cell, linux) = both.last().unwrap();
            if !same(call, cell, linux) {
                break;
            }
        }
        let mut trees = [Vec::new(), Vec::new()];
        tree_of_cell(&mut fs, ".", &mut trees[0]);
        tree_of_linux(&root, ".", &mut trees[1]);
        std::fs::remove_dir_all(&top).unwrap();
        let (call, cell, linux) = both.last().unwrap();
        prop_assert!(same(call, cell, linux), "cell, Linux: {:?}", both);
        prop_assert_eq!(&trees[0], &trees[1], "{:?}", both);
        // And the files a snapshot keeps are these.
        let bytes = encoded(&fs);
        let mut back = Fs::decode(&bytes).unwrap();
        prop_assert_eq!(encoded(&back), bytes);
        prop_assert_eq!(back.charged(), fs.charged());
        let mut tree = Vec::new();
        tree_of_cell(&mut back, ".", &mut tree);
        prop_assert_eq!(&tree, &trees[0]);
    }
}

fn encoded(fs: &Fs) -> Vec<u8> {
    let mut bytes = Vec::new();
    fs.encode(&mut bytes);
    assert_eq!(bytes.len(), fs.encoded_len());
    bytes
}

/// Spec `snapshots`, "Across suspend and a file": links read back as they
/// were, of the longest target too, a view's among them, and count alike.
#[test]
fn links_are_encoded() {
    let mut fs = Fs::new();
    fs.put_file(b"/usr/bin/sh", b"dash").unwrap();
    fs.symlink(b"usr/bin", None, b"/bin").unwrap();
    fs.symlink(&[b'a'; TARGET_MAX], None, b"/usr/long").unwrap();
    let view = fs.snapshot(b"/usr").unwrap();
    fs.mount_snapshot(b"/v", &view).unwrap();
    let bytes = encoded(&fs);
    let mut back = Fs::decode(&bytes).unwrap();
    assert_eq!(encoded(&back), bytes, "one encoding");
    assert_eq!(back.charged(), fs.charged());
    assert_eq!(read(&mut back, b"/bin/sh").unwrap(), b"dash");
    for at in [&b"/usr"[..], b"/v"] {
        assert_eq!(listed(&mut back, at), listed(&mut fs, at));
    }
    back.unlink(None, b"/usr/long", false).unwrap();
    assert!(back.charged() + TARGET_MAX as u64 <= fs.charged());
}

/// Files read back beside a template's count their links as they did: with
/// the template's whole table, with some of its links and one of their own,
/// and with one of its links gone.
#[test]
fn links_count_alike_beside_a_template() {
    let mut template = Fs::new();
    template.symlink(b"usr/bin", None, b"/bin").unwrap();
    template.symlink(b"usr/lib", None, b"/lib").unwrap();
    let base = Base::new(template.clone());
    let mut more = template.clone();
    more.symlink(b"/etc/mine", None, b"/mine").unwrap();
    let mut fewer = template.clone();
    fewer.unlink(None, b"/lib", false).unwrap();
    for fs in [template, more, fewer] {
        let back = Fs::decode_trusted_sharing(&encoded(&fs), &base).unwrap();
        assert_eq!(back.charged(), fs.charged());
        assert_eq!(encoded(&back), encoded(&fs));
    }
}

/// Spec `snapshots`, "A forged target": refused, as is a link held open.
#[test]
fn forged_links_are_refused() {
    let mut fs = Fs::new();
    fs.symlink(b"/target", None, b"/l").unwrap();
    let bytes = encoded(&fs);
    let at = bytes.windows(7).position(|w| w == b"/target").unwrap();
    let with = |target: &[u8]| {
        let len = &(target.len() as u16).to_le_bytes()[..];
        Fs::decode(&[&bytes[..at - 2], len, target, &bytes[at + 7..]].concat()).map(drop)
    };
    assert_eq!(with(&[b'a'; TARGET_MAX]), Ok(()));
    let corrupt = Err(DecodeError::Corrupt);
    for bad in [&b""[..], &[b'a'; TARGET_MAX + 1], &[b'a'; 5000], b"a\0b"] {
        assert_eq!(with(bad), corrupt);
    }
    // A link's kind given to a file that a descriptor holds.
    let mut fs = Fs::new();
    let fd = fs.open(None, b"/f", NEW, 1).unwrap();
    fs.write(fd, b"x", Some(0)).unwrap();
    let mut open = encoded(&fs);
    // Its present byte, kind and links, then size and blocks: a target of
    // one byte in the place of the first three of its size, and no more.
    let file = open
        .windows(6)
        .position(|w| w == [1, 1, 1, 0, 0, 0])
        .unwrap();
    let rest = open.split_off(file + 6 + 8 + 4 + 1 + BLOCK);
    open.truncate(file);
    open.extend_from_slice(&[1, 7, 1, 0, 0, 0, 1, 0, b'a']);
    open.extend_from_slice(&rest);
    assert_eq!(Fs::decode(&open).map(drop), corrupt);
}

/// Spec `snapshots`, "Links another cell may have made": a directory the
/// cell shares, written by another, stays one whose links do not lead out
/// when it is saved and loaded, however often, and in a copy.
#[test]
fn what_another_wrote_stays_marked_in_a_snapshot() {
    let out = Err(Error::CrossDevice);
    let saved = |writes: bool| {
        let mut fs = Fs::new();
        fs.put_file(b"/secret", b"mine").unwrap();
        fs.put_file(b"/work/in", b"in").unwrap();
        let volume = fs.share(b"/work", lock).unwrap();
        let mut other = Fs::new();
        other.mount_live(b"/v", &volume, writes).unwrap();
        let by = if writes {
            (&mut other, &b"/v"[..])
        } else {
            (&mut fs, &b"/work"[..])
        };
        for (target, name) in [(&b"/secret"[..], &b"/out"[..]), (b"in", b"/own")] {
            by.0.symlink(target, None, &[by.1, name].concat()).unwrap();
        }
        encoded(&fs)
    };
    // Its own links go on leading out: the directory is as any other.
    let mut fs = Fs::decode(&saved(false)).unwrap();
    assert!(fs.marked().is_empty());
    fs.forget_detached(lock);
    assert_eq!(read(&mut fs, b"/work/out").unwrap(), b"mine");
    assert!(fs.held_file(None, b"/work/in").is_ok());

    let mut bytes = saved(true);
    for _ in 0..3 {
        let mut fs = Fs::decode(&bytes).unwrap();
        assert_eq!(encoded(&fs), bytes, "as decoded");
        assert_eq!(fs.marked(), [0]);
        let mut left = fs.clone();
        left.keep_detached(&[0]);
        assert_eq!(encoded(&left), bytes, "kept");
        let charged = fs.charged();
        fs.forget_detached(lock);
        assert_eq!(fs.charged(), charged);
        assert!(!fs.has_detached());
        let mut copy = fs.clone();
        copy.is_a_copy();
        for fs in [&mut fs, &mut copy] {
            assert_eq!(read(fs, b"/work/out"), out);
            assert_eq!(read(fs, b"/work/own").unwrap(), b"in");
            // No program starts there, until it is copied elsewhere.
            let no = Some(Error::NoDevice);
            assert_eq!(fs.held_file(None, b"/work/in").err(), no);
        }
        bytes = encoded(&fs);
    }
    // Without a link left, there is nothing to refuse.
    let mut fs = Fs::decode(&bytes).unwrap();
    fs.forget_detached(lock);
    for name in [&b"/work/out"[..], b"/work/own"] {
        fs.unlink(None, name, false).unwrap();
    }
    let mut fs = Fs::decode(&encoded(&fs)).unwrap();
    assert!(fs.marked().is_empty());
    fs.forget_detached(lock);
    assert!(fs.held_file(None, b"/work/in").is_ok());
}

/// The mark in a file is one of three values, and is its cell's own to say:
/// a volume marked in a snapshot stays marked where it is mounted again.
#[test]
fn a_forged_mark_is_refused() {
    let mut fs = Fs::new();
    fs.mkdir(None, b"/w").unwrap();
    let volume = fs.share(b"/w", lock).unwrap();
    fs.symlink(b"/f", None, b"/w/l").unwrap();
    fs.put_file(b"/f", b"f").unwrap();
    let mut bytes = encoded(&fs);
    // `/w` is inode 1 and ends in its write and owner bytes.
    let mut r = codec::Reader(&bytes[8..]);
    for _ in 0..2 {
        codec::skip_inode(&mut r, &mut 0).unwrap();
    }
    let at = bytes.len() - r.0.len() - 1;
    assert_eq!(bytes[at - 1..=at], [1, 1]);
    for owner in 0..=255 {
        bytes[at] = owner;
        // 0 is another's volume, which holds nothing here.
        assert_eq!(
            Fs::decode(&bytes).is_ok(),
            matches!(owner, 1 | 2),
            "{owner}"
        );
    }
    bytes[at] = 2;
    let mut back = Fs::decode(&bytes).unwrap();
    back.attach(0, &volume, true).unwrap();
    assert_eq!(read(&mut back, b"/w/l"), Err(Error::CrossDevice));
}

/// A link itself, opened with `O_PATH` and not followed, in a cell's own
/// files, in a snapshot view and in a live one: described and read as a link,
/// also once its name is gone, and kept by a snapshot; without `O_PATH` a file
/// that says one is open is refused.
#[test]
fn a_link_is_opened_itself() {
    let mut other = Fs::new();
    other.put_file(b"/d/f", b"").unwrap();
    other.symlink(b"f", None, b"/d/l").unwrap();
    let view = other.snapshot(b"/d").unwrap();
    let lock = |t| -> Box<dyn Lock> { Box::new(Mutex::new(Tree::new(t))) };
    let volume = other.share(b"/d", lock).unwrap();
    let mut fs = Fs::new();
    fs.symlink(b"/none", None, b"/l").unwrap();
    fs.mount_snapshot(b"/s", &view).unwrap();
    fs.mount_live(b"/v", &volume, true).unwrap();
    let itself = OpenFlags {
        nofollow: true,
        ..READ
    };
    let mut open = Vec::new();
    for (path, target) in [("/l", &b"/none"[..]), ("/s/l", b"f"), ("/v/l", b"f")] {
        let path = path.as_bytes();
        assert_eq!(fs.open(None, path, itself, 0), Err(Error::Loop));
        let fd = fs.open(None, path, itself, O_PATH_FLAG).unwrap();
        let stat = fs.fstat(fd).unwrap().unwrap();
        assert_eq!((stat.kind, stat.size), (Kind::Link, target.len() as u64));
        assert_eq!(fs.lstat(None, path), Ok(stat));
        assert_eq!(fs.readlink(None, path), Ok(target.to_vec()));
        assert_eq!(fs.readlink(Some(fd), b""), Ok(target.to_vec()));
        open.push((fd, target));
    }
    fs.unlink(None, b"/l", false).unwrap();
    fs.unlink(None, b"/v/l", false).unwrap();
    for &(fd, target) in &open {
        assert_eq!(fs.readlink(Some(fd), b""), Ok(target.to_vec()));
    }
    let bytes = encoded(&fs);
    let back = Fs::decode(&bytes).unwrap();
    for &(fd, target) in &open[..2] {
        assert_eq!(back.readlink(Some(fd), b""), Ok(target.to_vec()));
    }
    let flags = O_PATH_FLAG.to_le_bytes();
    let at = bytes.windows(4).position(|w| w == flags).unwrap();
    let mut forged = bytes;
    forged[at..at + 4].fill(0);
    assert!(Fs::decode(&forged).is_err());
    for (fd, _) in open {
        fs.close(fd).unwrap();
    }
    assert!(fs.readlink(None, b"/s/l").is_ok());
}
