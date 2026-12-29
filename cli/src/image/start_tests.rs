//! Task 2.3 of `add-images`: the cell an image's files and words give.

use super::layers::{LIMITS, Tree};
use super::saved::Start;
use super::start::{Asked, prepared, template};
use super::tests::{file, link, merged, raw};
use proptest::prelude::*;
use rhizo_cell::elf::Machine;
use rhizo_cell::testing::elf_with;
use rhizo_fs::{Fs, Kind};
use rhizo_snapshot::{Snapshot, crc32c};

const EM_X86_64: u16 = 62;
const RX: u32 = 5;
const RW: u32 = 6;

fn tree(layer: &[Vec<u8>]) -> Tree {
    merged(LIMITS, &[layer]).unwrap()
}

/// An image whose words are `cmd`.
fn image(cmd: &[&str]) -> Start {
    Start {
        cmd: Some(cmd.iter().map(|w| w.to_string()).collect()),
        ..Start::default()
    }
}

fn words(of: &[&str]) -> Vec<Vec<u8>> {
    of.iter().map(|w| w.as_bytes().to_vec()).collect()
}

/// The file at `path`, its links followed.
fn read(fs: &Fs, path: &str) -> String {
    let file = fs.held_file(None, path.as_bytes()).unwrap();
    let page = file.page(0);
    String::from_utf8_lossy(&page.bytes()[..file.size() as usize]).into()
}

/// What starts, as `file: argv`.
#[track_caller]
fn starts(layer: &[Vec<u8>], image: &Start, asked: &Asked<'_>, expected: &str) {
    let (_, p) = prepared(&tree(layer), image, asked).unwrap();
    let text = |w: &Vec<u8>| String::from_utf8_lossy(w).into_owned();
    let argv: Vec<String> = p.argv.iter().map(text).collect();
    assert_eq!(format!("{}: {}", text(&p.file), argv.join(" ")), expected);
}

#[track_caller]
fn refuses(layer: &[Vec<u8>], image: &Start, asked: &Asked<'_>, error: &str) {
    let refused = prepared(&tree(layer), image, asked).map(|(_, p)| p);
    assert_eq!(refused.unwrap_err(), error);
}

#[test]
fn the_command_is_found_as_a_shell_finds_it() {
    let layer = [
        link("bin", "usr/bin"),
        file("usr/bin/app", "x"),
        file("srv/run", "x"),
        file("opt/app", "x"),
    ];
    let start = |entrypoint: Option<&[&str]>, cmd: &[&str]| Start {
        entrypoint: entrypoint.map(|e| e.iter().map(|w| w.to_string()).collect()),
        working_dir: Some("/srv".into()),
        ..image(cmd)
    };
    let asked = Asked::default;
    // Through `PATH`, which starts with directories the image does not have.
    starts(
        &layer,
        &start(None, &["app", "-v"]),
        &asked(),
        "/usr/bin/app: app -v",
    );
    starts(
        &layer,
        &start(None, &["/bin/app"]),
        &asked(),
        "/bin/app: /bin/app",
    );
    starts(&layer, &start(None, &["./run"]), &asked(), "./run: ./run");
    // The entrypoint takes `CMD`, or the caller's words, as arguments.
    let both = start(Some(&["app", "a"]), &["b"]);
    starts(&layer, &both, &asked(), "/usr/bin/app: app a b");
    let args = words(&["c"]);
    let mut own = Asked {
        args: &args,
        ..asked()
    };
    starts(&layer, &both, &own, "/usr/bin/app: app a c");
    // The caller's entrypoint takes neither.
    own.entrypoint = Some(b"./run");
    starts(&layer, &both, &own, "./run: ./run c");
    own.args = &[];
    starts(&layer, &both, &own, "./run: ./run");
    let env = words(&["PATH=/no:/opt"]);
    let own = Asked {
        env: &env,
        ..asked()
    };
    starts(&layer, &start(None, &["app"]), &own, "/opt/app: app");

    let none = "the image names no command: give one after `--`";
    refuses(&layer, &start(None, &[]), &asked(), none);
    let lost = "the image has no program gone";
    refuses(&layer, &start(None, &["gone"]), &asked(), lost);
    // A directory is no program, whatever its name.
    refuses(
        &layer,
        &start(None, &["/opt"]),
        &asked(),
        "the image has no program /opt",
    );
}

#[test]
fn a_script_starts_its_interpreter() {
    let layer = [
        file("app.py", "#!/usr/bin/env python\n"),
        file("job", "#! /py -u\nprint()"),
        file("entry.sh", "#!/bin/sh\nexec app"),
        file("entry2", "#!/usr/bin/env bash\n"),
        file("empty", "#!\n"),
    ];
    let asked = Asked::default();
    let with = |cmd| image(&[cmd, "x"]);
    starts(
        &layer,
        &with("/app.py"),
        &asked,
        "/usr/bin/env: /usr/bin/env python /app.py x",
    );
    starts(&layer, &with("/job"), &asked, "/py: /py -u /job x");
    for script in ["/entry.sh", "/entry2"] {
        let why = "is a script of a shell, which starts other programs, and a cell runs one: \
                   name the program with `--entrypoint`";
        refuses(&layer, &with(script), &asked, &format!("{script} {why}"));
    }
    let none = "/empty names no interpreter after `#!`";
    refuses(&layer, &with("/empty"), &asked, none);
}

/// Spec `images`, "What a cell gets of its image".
#[test]
fn the_environment_is_the_images_then_the_callers() {
    let layer = [file("app", "")];
    let env = |of: &[&str], more: &[&str]| {
        let image = Start {
            env: Some(of.iter().map(|v| v.to_string()).collect()),
            ..image(&["/app"])
        };
        let more = words(more);
        let asked = Asked {
            env: &more,
            ..Asked::default()
        };
        prepared(&tree(&layer), &image, &asked).map(|(_, p)| {
            let text = |v: &Vec<u8>| String::from_utf8_lossy(v).into_owned();
            p.env.iter().map(text).collect::<Vec<_>>()
        })
    };
    let path = "PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin";
    let bare = [path, "HOME=/root", "HOSTNAME=rhizo"];
    assert_eq!(env(&[], &[]).unwrap(), bare);
    // The last of a name, once, wherever it was said.
    assert_eq!(
        env(&["A=1", "PATH=/p", "A=2=3", "B="], &["B=4", "HOME=/h"]).unwrap(),
        ["PATH=/p", "A=2=3", "B=4", "HOME=/h", "HOSTNAME=rhizo"]
    );
    for (bad, error) in [
        ("A", "A in the environment is no NAME=VALUE"),
        ("=1", "=1 in the environment is no NAME=VALUE"),
        ("A=\0", "a zero byte in the image's command or environment"),
    ] {
        assert_eq!(env(&[bad], &[]).unwrap_err(), error);
    }
}

#[test]
fn names_of_hosts_are_not_the_images() {
    let layer = [
        file("app", ""),
        file("etc/hosts", "6.6.6.6 pypi.org"),
        file("etc/kept", "kept"),
        link("etc/resolv.conf", "/etc/kept"),
    ];
    let start = image(&["/app"]);
    let (fs, _) = prepared(&tree(&layer), &start, &Asked::default()).unwrap();
    assert_eq!(read(&fs, "/etc/hosts"), "127.0.0.1\tlocalhost rhizo\n");
    assert_eq!(read(&fs, "/etc/hostname"), "rhizo\n");
    assert_eq!(read(&fs, "/etc/resolv.conf"), "");
    // The link was replaced, not followed.
    assert_eq!(read(&fs, "/etc/kept"), "kept");
    let dns = [[10, 0, 2, 3].into(), [1, 1, 1, 1].into()];
    let files = [(b"/etc/hosts".to_vec(), b"mine".to_vec())];
    let asked = Asked {
        dns: &dns,
        files: &files,
        ..Asked::default()
    };
    let (fs, _) = prepared(&tree(&layer), &start, &asked).unwrap();
    let servers = "nameserver 10.0.2.3\nnameserver 1.1.1.1\n";
    assert_eq!(read(&fs, "/etc/resolv.conf"), servers);
    assert_eq!(read(&fs, "/etc/hosts"), "mine");
}

/// Spec `images`, "The kernel's directory is the kernel's".
#[test]
fn run_rhizo_is_never_the_images() {
    let app = || file("app", "");
    let start = |dir: &str| Start {
        working_dir: Some(dir.into()),
        ..image(&["/app"])
    };
    let asked = Asked::default();
    let (fs, _) = prepared(&tree(&[app()]), &start(""), &asked).unwrap();
    assert!(fs.has_rhizo());
    assert!(fs.lstat(None, b"/run/rhizo/generation").is_ok());

    let no_dir = "/run of the image is no directory";
    let linked = [app(), link("run", "opt"), file("opt/rhizo/kernel", "mine")];
    refuses(&linked, &start("/"), &asked, no_dir);
    refuses(&[app(), link("run", "gone")], &start("/"), &asked, no_dir);
    refuses(&[app(), file("run", "")], &start("/"), &asked, no_dir);

    let ours = "/run/rhizo is the kernel's: no file or working directory goes there";
    let usual = [app(), raw(b'5', b"run", b"", b""), link("var/run", "/run")];
    for dir in ["/run/rhizo", "/run/rhizo/chan", "/var/run/rhizo/chan"] {
        refuses(&usual, &start(dir), &asked, ours);
    }
    for path in ["/run/rhizo/kernel", "/var/run/rhizo/kernel"] {
        let files = [(path.into(), b"mine".to_vec())];
        let asked = Asked {
            files: &files,
            ..Asked::default()
        };
        refuses(&usual, &start("/"), &asked, ours);
    }
    // Beside it, all may go.
    let files = [(b"/var/run/app.pid".to_vec(), b"1".to_vec())];
    let asked = Asked {
        files: &files,
        ..Asked::default()
    };
    let (fs, _) = prepared(&tree(&usual), &start("/var/run/app"), &asked).unwrap();
    assert_eq!(read(&fs, "/run/app.pid"), "1");
    assert_eq!(fs.stat(None, b"/run/app").unwrap().kind, Kind::Dir);
}

#[test]
fn the_working_directory_is_made() {
    let layer = [file("app", ""), file("data/here", "x")];
    let start = |dir: &str| Start {
        working_dir: Some(dir.into()),
        ..image(&["/app"])
    };
    let asked = Asked::default();
    let (fs, _) = prepared(&tree(&layer), &start("/data/new//deep/"), &asked).unwrap();
    assert_eq!(read(&fs, "../../here"), "x");
    let zero = "the image's working directory has a zero byte";
    refuses(&layer, &start("/a\0"), &asked, zero);
    refuses(&layer, &start("/app/x"), &asked, "/app/x: NotDir");
}

/// A program with a writable part of `memory` bytes, and one it needs.
pub(super) fn program(memory: u64, needs: Option<&[u8]>) -> Vec<u8> {
    let parts: [(u64, u32, &[u8], u64); 2] = [
        (0x40_0000, RX, b"code", 0x1000),
        (0x60_0000, RW, b"data", memory),
    ];
    elf_with(EM_X86_64, 2, &parts, needs)
}

/// The snapshot of `layer`'s `app`, as the kernel reads it, and what is told.
fn started(layer: &[Vec<u8>], app: &str) -> Result<(Snapshot, Option<String>), String> {
    let env = words(&["A=1"]);
    let asked = Asked {
        env: &env,
        ..Asked::default()
    };
    let start = image(&[app, "x"]);
    let (bytes, note) = template(&tree(layer), &start, &asked, Machine::X86_64, [7; 16])?;
    let read = Snapshot::from_bytes(bytes, Machine::X86_64, crc32c);
    Ok((read.expect("one the kernel takes"), note))
}

fn snapshot(layer: &[Vec<u8>]) -> Result<Snapshot, String> {
    started(layer, "/app").map(|(snapshot, _)| snapshot)
}

/// The usual `CMD python app.py`, which Docker makes `/bin/sh -c`.
#[test]
fn a_shell_starts_with_a_word_of_warning() {
    let sh = raw(b'0', b"usr/bin/dash", b"", &program(0x1000, None));
    let layer = [sh, link("bin/sh", "/usr/bin/dash")];
    let note = started(&layer, "/bin/sh").unwrap().1;
    let said = "the command is /bin/sh, a shell: a cell runs one program, so what it starts may \
                fail: `--entrypoint` names the program itself";
    assert_eq!(note.as_deref(), Some(said));
    let app = raw(b'0', b"app", b"", &program(0x1000, None));
    assert_eq!(started(&[app], "/app").unwrap().1, None);
}

#[test]
fn a_template_is_a_cell_about_to_start() {
    let app = raw(b'0', b"app", b"", &program(0x3000, None));
    let snapshot = snapshot(&[app, file("etc/kept", "kept")]).unwrap();
    let fs = snapshot.files();
    assert!(fs.has_rhizo());
    assert_eq!(read(&fs, "/etc/kept"), "kept");
    let held = |needle: &[u8]| {
        (0..snapshot.pages()).any(|i| match snapshot.page(i).data {
            rhizo_snapshot::Data::Bytes(b) => b.windows(needle.len()).any(|w| w == needle),
            _ => false,
        })
    };
    // The code, the data and, on the stack, the words and the random bytes.
    for needle in [&b"code"[..], b"data", b"/app\0", b"A=1\0", &[7; 16]] {
        assert!(held(needle), "{needle:?}");
    }
}

#[test]
fn what_cannot_start_says_why() {
    let app = |bytes: &[u8]| raw(b'0', b"app", b"", bytes);
    let refuses = |layer: &[Vec<u8>], error: &str| {
        assert_eq!(snapshot(layer).unwrap_err(), error);
    };
    refuses(&[app(b"words")], "/app is no program");
    refuses(
        &[app(&program(1 << 40, None))],
        "/app is too large to start",
    );
    let needs = program(0x1000, Some(b"/lib/ld.so"));
    let none = "/app needs a dynamic linker that is not there, or no good one";
    refuses(&[app(&needs)], none);
    refuses(&[app(&needs), file("lib/ld.so", "words")], none);
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(512))]

    /// A program, or the one it needs, with some bytes of its headers
    /// changed: a cell the kernel takes, or an error; never a panic.
    #[test]
    fn a_hostile_program_is_a_cell_or_refused(
        changes in prop::collection::vec(
            (any::<bool>(), 0usize..64 + 3 * 56, prop_oneof![any::<u8>(), 0u8..8, Just(255)]),
            1..5,
        ),
    ) {
        let needed = elf_with(EM_X86_64, 3, &[(0, RX, b"code", 0x1000), (0x2000, RW, b"d", 0x1800)], None);
        let mut files = [program(0x3000, Some(b"/ld")), needed];
        for (which, at, byte) in changes {
            files[usize::from(which)][at] = byte;
        }
        let [app, ld] = &files;
        let _ = snapshot(&[raw(b'0', b"app", b"", app), raw(b'0', b"ld", b"", ld)]);
    }
}
