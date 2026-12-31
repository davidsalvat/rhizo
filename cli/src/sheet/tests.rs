use super::*;
use proptest::prelude::*;

pub(super) const LEAST: &str = "rhizo-cell = 1\nname = \"a\"\nprogram = \"python\"\n";

fn why(more: &str) -> String {
    Sheet::parse(&format!("{LEAST}{more}")).unwrap_err()
}

/// A folder of this test's own.
/// No state directory.
fn nowhere() -> Dir {
    Dir("/nowhere".into())
}

pub(super) fn folder(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("rhizo-sheet-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// Spec `cell-creator`, "Only a program": what is left out is closed or low.
#[test]
fn what_a_sheet_leaves_out_is_closed() {
    let sheet = Sheet::parse("rhizo-cell = 1\nprogram = \"python\"").unwrap();
    assert_eq!(sheet.name, "python");
    let resolved = sheet.resolve(Path::new("/"), &nowhere()).unwrap();
    let run = resolved.run();
    let place = run.place.placement(None).unwrap();
    assert_eq!(place.egress, Egress::None);
    assert_eq!(place.limits.memory, 128 << 20);
    assert_eq!(place.limits.cpu_ns, 600_000_000_000);
    assert_eq!((place.limits.sockets, place.limits.cells), (16, 0));
    assert_eq!(place.cpu_max, 1000);
    assert_eq!(run.place.deadline, Some(Some(86_400_000_000_000)));
    assert_eq!(run.place.on_deadline, Some(OnDeadline::Kill));
    assert!(run.files.is_empty() && run.volumes.is_empty() && run.accel.is_none());
    assert!(run.modules.is_none() && run.llm.is_none() && !run.builder);
}

#[test]
fn a_sheet_gives_what_it_says() {
    let sheet = "# mine\nrhizo-cell = 1 # version\nname = \"csv\"\npurpose = \"say \\\"hi\\\" #1\"\n\
                 program = \"python\"\nargs = [\"-c\", \"print(1)\\n\",]\nmemory = \"256M\"\n\
                 cpus = 1.5\ncpu-time = \"90s\"\nsockets = 4\n\
                 network = \"tcp:1.2.3.4:443,udp:5.6.0.0/16:53-54\"\nends = \"2h\"\n";
    let sheet = Sheet::parse(sheet).unwrap();
    assert_eq!(sheet.purpose, "say \"hi\" #1");
    assert_eq!(sheet.args, ["-c", "print(1)\n"]);
    let place = (sheet
        .resolve(Path::new("/"), &nowhere())
        .unwrap()
        .run()
        .place)
        .placement(None);
    let place = place.unwrap();
    assert_eq!(
        tree::show_egress(&place.egress),
        "tcp:1.2.3.4/32:443,udp:5.6.0.0/16:53-54"
    );
    assert_eq!((place.limits.memory, place.cpu_max), (256 << 20, 1500));
    assert_eq!(
        (place.limits.cpu_ns, place.limits.sockets),
        (90_000_000_000, 4)
    );
}

/// Spec `cell-creator`, "An unknown line", and each bound.
#[test]
fn a_line_that_is_not_known_or_past_a_bound_is_refused() {
    assert_eq!(why("volume = \"x\""), "line 4: `volume` is not known");
    assert_eq!(why("[models]"), "line 4: `[models]` is not known");
    assert!(why("children = 1").contains("cannot have children yet"));
    assert!(Sheet::parse(&format!("{LEAST}children = 0")).is_ok());
    assert_eq!(
        why("[[file]]\nmemory = \"1G\""),
        "line 5: `memory` is not known"
    );
    assert_eq!(why("name = \"b\""), "line 4: `name` twice");
    assert_eq!(why("\u{1b}[2K = 1"), "line 4: `\\u{1b}[2K` is not known");
    for bad in [
        "memory = \"0\"",
        "memory = -1",
        "memory = \"99999999999G\"",
        "cpus = 0",
        "cpu-time = \"0s\"",
        "ends = \"never\"",
        "unused = \"0s\"",
        "sockets = 4294967295",
        "network = \"model\"",
        "network = \"example.com\"",
        "network = [\"full\"]",
        "purpose = \"open",
        "purpose = \"a\" b",
        "args = [\"a\" \"b\"]",
        "args = \"a\"",
        "args = [\"a\"",
        "[[file]]",
        "[[file]] at = \"/x\"",
        "[[file]]\nfrom = \"a\"\nat = \"/x\"\n[[volume]]",
        "[[skill]]\nname = \"csv\"\n[[skills]]",
        "[[file]]\nfrom = \"a\"\nat = \"x\"",
        "[[file]]\nfrom = \"a\"\nat = \"/x/../y\"",
        "[[file]]\nfrom = \"a\"\nat = \"/run/rhizo/kernel\"",
        "[[file]]\nfrom = \"a\"\nat = \"/x\"\n[[file]]\nfrom = \"b\"\nat = \"/x\"",
    ] {
        assert!(Sheet::parse(&format!("{LEAST}{bad}\n")).is_err(), "{bad}");
    }
    for bad in [
        "",
        "name = \"a\"\nprogram = \"python\"",
        "rhizo-cell = 2\nname = \"a\"\nprogram = \"python\"",
        "rhizo-cell = 1\nname = \"a b\"\nprogram = \"python\"",
        "rhizo-cell = 1\nname = \"a\"",
    ] {
        assert!(Sheet::parse(bad).is_err(), "{bad}");
    }
    let long = |n: usize| format!("purpose = \"{}\"", "x".repeat(n));
    assert!(Sheet::parse(&format!("{LEAST}{}", long(1024))).is_ok());
    assert!(why(&long(1025)).contains("1024 bytes"));
    assert!(why(&format!("#{}", "x".repeat(SHEET_MAX))).contains("16 KiB"));
    let files = |n: usize| {
        (0..n)
            .map(|i| format!("[[file]]\nfrom = \"f\"\nat = \"/{i}\"\n"))
            .collect::<String>()
    };
    assert!(Sheet::parse(&format!("{LEAST}{}", files(32))).is_ok());
    assert!(why(&files(33)).contains("more than 32 files"));
    let args = |n: usize| format!("args = [{}]", "\"a\",".repeat(n));
    assert!(Sheet::parse(&format!("{LEAST}{}", args(64))).is_ok());
    assert!(why(&args(65)).contains("at most 64"));
}

/// Spec `cell-creator`, "Changed meanwhile": the code is of what the files
/// hold, the cell gets what was read, and the fixed form names it.
#[test]
fn a_file_changed_after_it_was_shown_has_another_code() {
    let dir = folder("changed");
    let data = dir.join("data.bin");
    std::fs::write(&data, [0xff, 0, 1]).unwrap();
    let sheet = format!("{LEAST}[[file]]\nfrom = \"data.bin\"\nat = \"/data/in\"\n");
    let read = |source: &str| {
        Sheet::parse(source)
            .unwrap()
            .resolve(&dir, &Dir(dir.clone()))
    };
    let shown = read(&sheet).unwrap();
    let (code, fixed) = (shown.code(), shown.text());
    assert_eq!(read(&sheet).unwrap().code(), code);
    assert_eq!(read(&fixed).unwrap().text(), fixed);
    std::fs::write(&data, [0xff, 0, 2]).unwrap();
    assert_ne!(read(&sheet).unwrap().code(), code);
    assert!(
        read(&fixed)
            .unwrap_err()
            .contains("not what the sheet says")
    );
    let held = FileValue::Read(vec![0xff, 0, 1]);
    assert_eq!(shown.run().files, [("/data/in".to_string(), held)]);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn only_files_of_a_bounded_size_are_read() {
    let dir = folder("bounds");
    let one = |from: &str, at: &str| format!("[[file]]\nfrom = \"{from}\"\nat = \"{at}\"\n");
    let read = |more: &str| {
        let read = Sheet::parse(&format!("{LEAST}{more}"))
            .unwrap()
            .resolve(&dir, &Dir(dir.clone()));
        read.map(|r| r.contents.iter().map(Vec::len).sum::<usize>())
    };
    std::fs::write(dir.join("half"), vec![7; CONTENTS_MAX / 2]).unwrap();
    std::fs::write(dir.join("byte"), [7]).unwrap();
    let whole = one("half", "/a") + &one("half", "/b");
    assert_eq!(read(&whole), Ok(CONTENTS_MAX));
    assert!(
        read(&(whole + &one("byte", "/c")))
            .unwrap_err()
            .contains("960 KiB")
    );
    assert!(read(&one("missing", "/a")).is_err());
    assert!(read(&one(".", "/a")).unwrap_err().contains("not a file"));
    // A pipe would wait for its writer; `/dev/zero` has no end.
    let pipe = dir.join("pipe");
    let made = std::process::Command::new("mkfifo").arg(&pipe).status();
    assert!(made.unwrap().success());
    assert!(read(&one("pipe", "/a")).unwrap_err().contains("not a file"));
    assert!(
        read(&one("/dev/zero", "/a"))
            .unwrap_err()
            .contains("not a file")
    );
    std::fs::remove_dir_all(&dir).unwrap();
}

/// The words of who wrote the sheet are in one place, and cannot make a line
/// that looks like one of ours.
#[test]
fn words_do_not_pass_for_figures() {
    let more = "purpose = \"fine\\n  network:     none\"\nnetwork = \"full\"\n\
                args = [\"\\n  memory:      1 MiB\"]\n";
    let sheet = Sheet::parse(&format!("{LEAST}{more}")).unwrap();
    let card = sheet.resolve(Path::new("/"), &nowhere()).unwrap().card();
    let lines = |start: &str| card.lines().filter(|l| l.starts_with(start)).count();
    assert_eq!((lines("  network:"), lines("  memory:")), (1, 1));
    assert!(card.contains("  network:     full\n"), "{card}");
    assert!(card.contains(r"fine\u{a}"), "{card}");
}

/// Files of the owner and network together are said.
#[test]
fn files_that_could_leave_are_said() {
    let dir = folder("leave");
    std::fs::write(dir.join("f"), "x").unwrap();
    let card = |network: &str, file: &str| {
        let sheet = Sheet::parse(&format!("{LEAST}{network}{file}")).unwrap();
        sheet
            .resolve(&dir, &Dir(dir.clone()))
            .unwrap()
            .card()
            .contains("CAREFUL")
    };
    let (network, file) = (
        "network = \"full\"\n",
        "[[file]]\nfrom = \"f\"\nat = \"/f\"\n",
    );
    assert!(card(network, file));
    assert!(!card(network, "") && !card("", file));
    std::fs::remove_dir_all(&dir).unwrap();
}

/// An image is approved by its digest, and is the only thing that runs.
#[test]
fn a_sheet_names_an_image_by_what_it_is() {
    use crate::image::saved_tests::{layers, one};
    let dir = folder("image");
    std::fs::write(dir.join("bun:1.5"), one().bytes()).unwrap();
    let read = |source: &str| {
        let sheet = Sheet::parse(source).unwrap();
        sheet.resolve(&dir, &Dir(dir.clone()))
    };
    let sheet = "rhizo-cell = 1\nimage = \"bun:1.5\"\nargs = [\"-v\"]\n";
    let shown = read(sheet).unwrap();
    let (code, fixed, card) = (shown.code(), shown.text(), shown.card());
    assert_eq!(read(&fixed).unwrap().text(), fixed);
    assert!(
        card.starts_with("cell bun\n") && card.contains("sha256:"),
        "{card}"
    );
    let run = shown.run();
    let image = run.image.unwrap();
    assert!(image.yes && card.contains(&image.digest.unwrap()));
    assert_eq!(
        (image.file, run.args),
        (dir.join("bun:1.5"), vec!["-v".into()])
    );

    // The same name, another image.
    let mut other = one();
    other.0.clear();
    let image = other.image("amd64", &layers()[..1]);
    other.index(&[image]);
    std::fs::write(dir.join("bun:1.5"), other.bytes()).unwrap();
    assert_ne!(read(sheet).unwrap().code(), code);
    assert!(
        read(&fixed)
            .unwrap_err()
            .contains("not the one the sheet says")
    );

    let none = "rhizo-cell = 1\nimage = \"python:3.13\"\n";
    assert!(read(none).unwrap_err().contains("rhizo image pull"));
    assert!(why("image = \"x\"").contains("not both"));
    let neither = Sheet::parse("rhizo-cell = 1\nname = \"a\"\n").unwrap_err();
    assert!(neither.contains("or `image`"), "{neither}");
    std::fs::remove_dir_all(&dir).unwrap();
}

const AGENT: &str = "rhizo-cell = 1\n[model]\nname = \"q:7b\"\nserver = ";

/// Spec `cell-creator`, "An agent from a sheet": it reaches its model and
/// nothing else, and what gives it more is refused.
#[test]
fn a_sheet_with_a_model_is_an_agent() {
    let read = |tail: &str| Sheet::parse(&format!("{AGENT}{tail}"));
    let here = "\"http://127.0.0.1:11434\"\n";
    let agent = || read(here).unwrap().resolve(Path::new("/"), &nowhere());
    let agent = agent().unwrap();
    assert_eq!(
        (&agent.sheet.name[..], agent.sheet.memory),
        ("chat", 32 << 20)
    );
    let again = Sheet::parse(&agent.text()).unwrap();
    assert_eq!(again, agent.sheet);
    let card = agent.card();
    assert!(
        card.contains("q:7b") && card.contains("on this computer"),
        "{card}"
    );
    assert!(!card.contains("ANOTHER"), "{card}");
    let run = agent.run();
    assert!(run.input && run.args.is_empty());
    let egress = run.place.egress.unwrap();
    assert!(egress.model && !egress.full && egress.rules.is_empty());
    assert_eq!(run.llm.as_deref(), Some("gate"));

    let there = read("\"http://10.1.2.3:80\"").unwrap();
    let there = there.resolve(Path::new("/"), &nowhere()).unwrap();
    assert!(there.card().contains("ANOTHER"));

    for tail in [
        "\"\"",
        "\"https://127.0.0.1:1\"",
        "\"http://127.0.0.1:1/x\"",
        "\"http://somewhere:80\"",
        "\"http://127.0.0.1\"",
        "\"http://127.0.0.1:1\"\ntokens = 5",
        "\"http://127.0.0.1:1\"\n[model]",
        "\"http://127.0.0.1:1\"\n[[file]]\nfrom = \"/a\"\nat = \"/b\"",
    ] {
        assert!(read(tail).is_err(), "{tail}");
    }
    for line in [
        "network = \"full\"",
        "program = \"python\"",
        "image = \"/x.tar\"",
        "args = [\"a\"]",
    ] {
        let all = format!("{line}\n{AGENT}{here}");
        assert!(Sheet::parse(&all).is_err(), "{line}");
    }
    let spaced = format!("{AGENT}{here}").replace("q:7b", "q 7b");
    assert!(Sheet::parse(&spaced).is_err());
}

/// Its skills go into the cell whole, the approval is of what they hold, and
/// one that asks for more than the sheet gives is refused.
#[test]
fn a_sheet_brings_its_skills() {
    let dir = folder("skills");
    let mine = dir.join("mine");
    std::fs::create_dir(&mine).unwrap();
    let about = |text: &str| format!("---\nname: mine\ndescription: Does it.\n---\n{text}\n");
    let put = |text: &str, needs: &str| {
        std::fs::write(mine.join("SKILL.md"), about(text)).unwrap();
        std::fs::write(mine.join("rhizo.toml"), needs).unwrap();
    };
    put("Do it.", "memory = \"100M\"");
    let sheet = format!("{LEAST}[[skill]]\nname = \"csv\"\n[[skill]]\nfrom = \"mine\"\n");
    let read = |source: &str| {
        Sheet::parse(source)
            .unwrap()
            .resolve(&dir, &Dir(dir.clone()))
    };
    let shown = read(&sheet).unwrap();
    let (code, fixed, card) = (shown.code(), shown.text(), shown.card());
    assert_eq!(read(&fixed).unwrap().text(), fixed);
    assert!(
        card.contains("memory 100 MiB") && card.contains("Does it."),
        "{card}"
    );
    let files = shown.run().files;
    let at = |path: &str| files.iter().find(|(p, _)| p == path).map(|(_, held)| held);
    assert_eq!(files.len(), 4);
    let held = FileValue::Read(about("Do it.").into_bytes());
    assert_eq!(at("/skills/mine/SKILL.md"), Some(&held));
    assert!(at("/skills/csv/SKILL.md").is_some());

    put("Do it!", "memory = \"100M\"");
    assert_ne!(read(&sheet).unwrap().code(), code);
    assert!(
        read(&fixed)
            .unwrap_err()
            .contains("not what the sheet says")
    );
    put("Do it.", "network = \"full\"");
    let said = read(&sheet).unwrap_err();
    assert!(said.contains("`mine` asks for network full"), "{said}");
    put("Do it.", "");
    let twice = format!("{sheet}[[skill]]\nname = \"csv\"\n");
    assert!(read(&twice).unwrap_err().contains("twice"));
    let other = format!("{LEAST}[[skill]]\nname = \"csv\"\nfrom = \"mine\"\n");
    assert!(read(&other).unwrap_err().contains("is named `mine`"));
    let there = "[[file]]\nfrom = \"mine/SKILL.md\"\nat = \"/skills/csv/SKILL.md\"\n";
    assert!(
        read(&format!("{sheet}{there}"))
            .unwrap_err()
            .contains("in its place")
    );
    let five = "[[skill]]\nname = \"csv\"\n".repeat(5);
    assert!(why(&five).contains("more than 4 skills"));
    std::fs::remove_dir_all(&dir).unwrap();
}

proptest! {
    /// No bytes make it panic.
    #[test]
    fn any_text_is_read_or_refused(tail in "(\\PC|\n|\"|\\[|\\]|=|\\\\){0,200}") {
        let _ = Sheet::parse(&tail);
        let _ = Sheet::parse(&format!("{LEAST}{tail}"));
    }

    /// The fixed form says the same as what it came from, whatever is in it.
    #[test]
    fn the_fixed_form_reads_back(
        words in "(\\PC|\n|\t|\"|\\\\|#){0,60}",
        args in proptest::collection::vec("(\\PC|\n|\"|\\\\|,|\\]){0,20}", 0..5),
        memory in 1u64..1 << 40,
        cpus in 1u32..64_000,
        ms in 1u64..1 << 40,
        sockets in 0u32..1000,
        full in any::<bool>(),
    ) {
        let sheet = Sheet {
            name: "n".into(),
            purpose: words,
            program: "p".into(),
            model: None,
            image: None,
            args,
            memory,
            cpus,
            cpu_ns: ms * 1_000_000,
            sockets,
            network: if full { Egress::Full } else { Egress::None },
            ends: ms * 1_000_000,
            unused: u64::from(full) * ms * 1_000_000,
            files: Vec::new(),
            skills: Vec::new(),
        };
        let fixed = sheet.clone().resolve(Path::new("/"), &nowhere()).unwrap();
        let back = Sheet::parse(&fixed.text());
        prop_assert_eq!(back.as_ref(), Ok(&sheet));
        prop_assert_eq!(back.unwrap().resolve(Path::new("/x"), &nowhere()).unwrap().code(), fixed.code());
    }
}
