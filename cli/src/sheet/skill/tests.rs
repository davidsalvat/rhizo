use super::super::tests::{LEAST, folder};
use super::*;

const ABOUT: &str = "---\nname: mine\ndescription: Does it.\n---\nDo it.\n";

fn put(dir: &Path, about: &str, needs: &str) {
    std::fs::write(dir.join("SKILL.md"), about).unwrap();
    std::fs::write(dir.join("rhizo.toml"), needs).unwrap();
}

#[test]
fn the_skills_rhizo_brings_are_within_the_bounds() {
    for (name, _) in OURS {
        let skill = Skill::ours(name).unwrap();
        assert_eq!(skill.name, *name);
        assert_eq!(skill.fits(&Sheet::parse(LEAST).unwrap()), Ok(()), "{name}");
    }
    assert!(
        Skill::ours("nose")
            .unwrap_err()
            .contains("csv, json, report, text")
    );
}

/// Spec `cell-creator`, "Skills ask and do not give": one letter more
/// anywhere is another skill.
#[test]
fn a_skill_changed_in_any_byte_is_another() {
    let dir = folder("skill-digest");
    put(&dir, ABOUT, "skill = 1\n");
    let digest = || Skill::read(&dir).unwrap().digest();
    let first = digest();
    assert_eq!(digest(), first);
    let tools = dir.join("tools");
    std::fs::create_dir(&tools).unwrap();
    assert_eq!(digest(), first, "an empty folder is no file");
    std::fs::write(tools.join("a"), "1").unwrap();
    let with = digest();
    assert_ne!(with, first);
    std::fs::rename(tools.join("a"), tools.join("b")).unwrap();
    assert_ne!(digest(), with, "another name");
    std::fs::remove_file(tools.join("b")).unwrap();
    put(&dir, &ABOUT.replace("Do it.", "Do it!"), "skill = 1\n");
    assert_ne!(digest(), first, "another word in the instructions");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn only_files_of_the_folder_within_the_bounds_are_a_skill() {
    let dir = folder("skill-bounds");
    let read = || Skill::read(&dir).map(|s| s.files.len());
    let refused = |what: &str, why: &str| {
        let said = read().unwrap_err();
        assert!(said.contains(why), "{what}: {said}");
    };
    refused("nothing", "no SKILL.md");
    put(&dir, ABOUT, "skill = 1\n");
    assert_eq!(read(), Ok(2));
    let more = dir.join("more");
    std::os::unix::fs::symlink("/etc/passwd", &more).unwrap();
    refused("a link", "only files");
    std::fs::remove_file(&more).unwrap();
    std::os::unix::fs::symlink("/etc", &more).unwrap();
    refused("a link to a folder", "only files");
    std::fs::remove_file(&more).unwrap();
    std::fs::write(&more, vec![0; WHOLE_MAX]).unwrap();
    refused("too much", "256 KiB");
    std::fs::remove_file(&more).unwrap();
    std::fs::create_dir_all(more.join("deep")).unwrap();
    refused("a folder in a folder", "one deep");
    std::fs::remove_dir_all(&more).unwrap();
    for n in 2..FILES_MAX {
        std::fs::write(dir.join(format!("f{n}")), "").unwrap();
    }
    assert_eq!(read(), Ok(FILES_MAX));
    std::fs::write(&more, "").unwrap();
    refused("too many", "more than 32");
    std::fs::remove_file(&more).unwrap();
    std::fs::write(dir.join("a b"), "").unwrap();
    refused("a name", "named with");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn what_a_skill_says_of_itself_is_bounded() {
    let dir = folder("skill-about");
    let read = |about: &str, needs: &str| {
        put(&dir, about, needs);
        Skill::read(&dir)
    };
    let with = |d: usize, i: usize| {
        format!(
            "---\nname: a\ndescription: {}\n---\n{}",
            "d".repeat(d),
            "i".repeat(i)
        )
    };
    assert!(read(&with(200, 4096), "").is_ok());
    assert!(read(&with(201, 0), "").is_err());
    assert!(read(&with(1, 4097), "").is_err());
    for bad in [
        "",
        "Do it.",
        "---\nname: a\n---\n",
        "---\nname: ../a\ndescription: d\n---\n",
    ] {
        assert!(read(bad, "").is_err(), "{bad:?}");
    }
    for bad in [
        "skill = 2",
        "files = 3",
        "[tools]",
        "memory = \"x\"",
        "args = [\"a\"]",
    ] {
        assert!(read(ABOUT, bad).is_err(), "{bad:?}");
    }
    std::fs::remove_dir_all(&dir).unwrap();
}

/// Spec `cell-creator`, "A skill that needs more".
#[test]
fn a_skill_gets_only_what_the_sheet_gives() {
    let dir = folder("skill-needs");
    let fits = |needs: &str, more: &str| {
        put(&dir, ABOUT, needs);
        let sheet = Sheet::parse(&format!("{LEAST}{more}")).unwrap();
        Skill::read(&dir).unwrap().fits(&sheet)
    };
    let rule = "network = \"tcp:1.2.3.4:443\"";
    let two = "network = \"tcp:1.2.3.4:443,udp:5.6.7.8:53\"";
    for (needs, more) in [
        ("memory = \"128M\"", ""),
        ("memory = \"256M\"", "memory = \"256M\""),
        ("program = \"python\"\ncpus = 1", ""),
        ("network = \"none\"", ""),
        (rule, two),
        (two, "network = \"full\""),
    ] {
        assert_eq!(fits(needs, more), Ok(()), "{needs} of {more}");
    }
    for (needs, more, what) in [
        ("memory = \"129M\"", "", "`memory`"),
        ("cpus = 1.5", "", "`cpus`"),
        ("program = \"node\"", "", "`program`"),
        (rule, "", "`network`"),
        (two, rule, "`network`"),
        ("network = \"full\"", two, "`network`"),
    ] {
        let said = fits(needs, more).unwrap_err();
        assert!(said.contains("`mine`") && said.contains(what), "{said}");
    }
    std::fs::remove_dir_all(&dir).unwrap();
}
