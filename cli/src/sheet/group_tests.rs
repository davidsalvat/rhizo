use super::super::tests::folder;
use super::*;
use proptest::prelude::*;

const RULES: &str =
    "rhizo-rules = 1\nname = \"team\"\nmemory = \"256M\"\nprograms = [\"python\"]\n";

fn rules(more: &str) -> Rules {
    Rules::parse(&format!("{RULES}{more}")).unwrap()
}

fn sheet(more: &str) -> Resolved {
    let source = format!("rhizo-cell = 1\nprogram = \"python\"\n{more}");
    let nowhere = Path::new("/nowhere");
    let sheet = Sheet::parse(&source).unwrap();
    sheet.resolve(nowhere, &Dir(nowhere.into())).unwrap()
}

/// What `rules` do not give, by name.
fn outside(rules: &str, of: &str) -> Vec<&'static str> {
    let rules = self::rules(rules);
    rules.outside(&sheet(of)).iter().map(|o| o.what).collect()
}

/// Spec `cell-creator`, "Rules once, then exceptions": only the lines outside.
#[test]
fn only_what_is_outside_is_asked() {
    for (rules, of, asked) in [
        ("", "", &[][..]),
        ("", "memory = \"200M\"", &["memory"]),
        ("each-memory = \"200M\"", "memory = \"200M\"", &[]),
        // Never more than all of it.
        ("each-memory = \"1G\"", "memory = \"512M\"", &["memory"]),
        ("", "cpus = 1.001", &["CPUs"]),
        ("", "cpu-time = \"11m\"", &["CPU time"]),
        ("", "sockets = 17", &["sockets"]),
        ("", "ends = \"25h\"", &["ends after"]),
        ("each-ends = \"25h\"", "ends = \"25h\"", &[]),
        ("", "network = \"tcp:1.2.3.4:443\"", &["network"]),
        ("", "[[skill]]\nname = \"csv\"", &["skill"]),
        ("", "cpus = 2\nnetwork = \"full\"", &["CPUs", "network"]),
    ] {
        assert_eq!(outside(rules, of), asked, "{rules} | {of}");
    }
    let none = Rules::parse("rhizo-rules = 1\nname = \"team\"").unwrap();
    let asked = none.outside(&sheet(""));
    assert_eq!(asked.len(), 1);
    assert_eq!(said(&asked).matches("none").count(), 1, "{}", said(&asked));
}

#[test]
fn a_network_is_within_another() {
    let net = |rules: &str, of: &str| {
        let (rules, of) = (
            format!("network = \"{rules}\""),
            format!("network = \"{of}\""),
        );
        outside(&rules, &of).is_empty()
    };
    assert!(net("full", "full") && net("full", "tcp:1.2.3.4:443") && net("full", "none"));
    assert!(net(
        "tcp:10.0.0.0/8:1-1024",
        "tcp:10.9.0.0/16:80,tcp:10.1.2.3:443"
    ));
    for of in [
        "full",
        "udp:10.9.0.0/16:80",
        "any:10.9.0.0/16:80",
        "tcp:11.0.0.1:80",
        "tcp:0.0.0.0/0:80",
        "tcp:10.0.0.1:1025",
        "tcp:10.0.0.1:80,tcp:11.0.0.1:80",
    ] {
        assert!(!net("tcp:10.0.0.0/8:1-1024", of), "{of}");
        assert!(!net("none", of), "{of}");
    }
}

/// Spec `cell-creator`, "What is always asked".
#[test]
fn a_file_of_the_owner_is_always_asked() {
    let dir = folder("group-file");
    std::fs::write(dir.join("data"), "x").unwrap();
    let source = |network: &str| {
        format!(
            "rhizo-cell = 1\nprogram = \"python\"\nnetwork = \"{network}\"\n\
             [[file]]\nfrom = \"data\"\nat = \"/data\"\n"
        )
    };
    let rules = rules("network = \"full\"");
    for (network, warned) in [("none", false), ("full", true)] {
        let sheet = Sheet::parse(&source(network)).unwrap();
        let asked = rules.outside(&sheet.resolve(&dir, &Dir(dir.clone())).unwrap());
        assert_eq!(asked.len(), 1);
        assert_eq!(said(&asked).contains("leave this computer"), warned);
    }
    // No rule has a word for it.
    for line in ["files = [\"/home\"]", "keys = [\"a\"]", "volumes = [\"v\"]"] {
        let why = Rules::parse(&format!("{RULES}{line}")).unwrap_err();
        assert!(why.contains("is not known"), "{why}");
    }
    std::fs::remove_dir_all(&dir).unwrap();
}

/// Rules allow what a name was when they were approved.
#[test]
fn names_become_digests() {
    use crate::image::saved_tests::one;
    let dir = folder("group-names");
    let bun = dir.join("bun:1.5");
    std::fs::write(&bun, one().bytes()).unwrap();
    let state = Dir(dir.clone());
    let named = rules(&format!(
        "skills = [\"csv\"]\nimages = [{}]",
        quoted(bun.to_str().unwrap())
    ));
    let named = named.resolve(&state).unwrap();
    assert!(named.card().contains("csv@") && named.card().contains("sha256:"));
    let again = Rules::parse(&named.text())
        .unwrap()
        .resolve(&state)
        .unwrap();
    assert_eq!((again.code(), &again), (named.code(), &named));
    let sheet = "rhizo-cell = 1\nimage = \"bun:1.5\"\n[[skill]]\nname = \"csv\"\n";
    let sheet = Sheet::parse(sheet).unwrap().resolve(&dir, &state).unwrap();
    assert_eq!(named.outside(&sheet), []);
    assert!(rules("skills = [\"gone\"]").resolve(&state).is_err());
    assert!(rules("images = [\"gone\"]").resolve(&state).is_err());
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn rules_that_are_not_clear_are_refused() {
    for (more, why) in [
        ("memory = \"1G\"", "twice"),
        ("cells = 0", "1 to 64"),
        ("cells = 65", "1 to 64"),
        ("each-network = \"full\"", "is not known"),
        ("each-name = \"x\"", "is not known"),
        ("[[file]]", "is not known"),
        ("each-memory = \"lots\"", "line 5: "),
    ] {
        let said = Rules::parse(&format!("{RULES}{more}")).unwrap_err();
        assert!(said.contains(why), "{more}: {said}");
    }
    assert!(Rules::parse("name = \"team\"").is_err());
    assert!(Rules::parse("rhizo-rules = 1").is_err());
    for name in ["", ".", "..", ".x", "a/b", "../a"] {
        assert!(files(&Dir("/s".into()), name).is_err(), "{name}");
    }
}

#[test]
fn a_groups_cell_holds_the_totals() {
    let run = rules("cells = 7\ncpus = 2\nsockets = 9\nnetwork = \"tcp:1.2.3.4:443\"").run();
    let place = &run.place;
    assert_eq!(run.template, "idle");
    assert_eq!(
        (place.cells, place.cpu_max, place.sockets),
        (Some(7), Some(2000), Some(9))
    );
    assert_eq!(place.memory, Some((256 << 20) + OWN.0));
    assert_eq!((place.deadline, place.parent), (None, None));
    assert!(
        place
            .egress
            .as_ref()
            .is_some_and(|e| !e.full && e.rules.len() == 1)
    );
}

proptest! {
    /// A sheet that is not asked is within the rules line by line.
    #[test]
    fn what_is_not_asked_is_within(
        all in (1u64..1 << 34, 1u32..4000, 1u64..1 << 40, 0u32..64),
        each in (1u64..1 << 34, 1u32..4000, 1u64..1 << 40, 0u32..64, 1u64..1 << 50),
        of in (1u64..1 << 34, 1u32..4000, 1u64..1 << 40, 0u32..64, 1u64..1 << 50),
    ) {
        let mut rules = rules("");
        let a = &mut rules.all;
        (a.memory, a.cpus, a.cpu_ns, a.sockets) = all;
        let e = &mut rules.each;
        (e.memory, e.cpus, e.cpu_ns, e.sockets, e.ends) = each;
        let mut asked = sheet("");
        let s = &mut asked.sheet;
        (s.memory, s.cpus, s.cpu_ns, s.sockets, s.ends) = of;
        let past = [
            of.0 > all.0.min(each.0),
            of.1 > all.1.min(each.1),
            of.2 > all.2.min(each.2),
            of.3 > all.3.min(each.3),
            of.4 > each.4,
        ];
        let past = past.iter().filter(|p| **p).count();
        prop_assert_eq!(rules.outside(&asked).len(), past);
    }
}

/// "Yes, always" allows what was asked and nothing else, and no total grows.
#[test]
fn a_rule_is_widened_by_what_was_asked() {
    let of = |more: &str| sheet(more);
    let asked = of("memory = \"200M\"\nends = \"30h\"\n[[skill]]\nname = \"csv\"");
    let before = rules("");
    let after = before.widened(&asked).unwrap();
    assert!(after.outside(&asked).is_empty());
    assert_eq!(after.all, before.all);
    assert_eq!(after.cells, before.cells);
    assert_eq!(after.programs, before.programs);
    let more = after.outside(&of("memory = \"201M\"\ncpu-time = \"11m\""));
    assert_eq!(
        more.iter().map(|o| o.what).collect::<Vec<_>>(),
        ["memory", "CPU time"]
    );
    // It is read again as it was approved.
    assert_eq!(Rules::parse(&after.text()).unwrap(), after);
    for (asks, why) in [
        ("memory = \"300M\"", "total of the group"),
        ("network = \"tcp:1.2.3.4:443\"", "total of the group"),
    ] {
        let said = before.widened(&of(asks)).unwrap_err();
        assert!(said.contains(why), "{said}");
    }
}

/// An agent on a model of the rules is not asked; on another, or one of
/// another computer, it is.
#[test]
fn an_agent_has_a_model_of_the_rules() {
    let agent = |name: &str, server: &str| {
        let (name, server) = (quoted(name), quoted(server));
        let source = format!("rhizo-cell = 1\n[model]\nname = {name}\nserver = {server}\n");
        let sheet = Sheet::parse(&source).unwrap();
        sheet
            .resolve(Path::new("/"), &Dir("/nowhere".into()))
            .unwrap()
    };
    let here = "http://127.0.0.1:11434";
    let some = rules("models = [\"q:7b http://127.0.0.1:11434\"]");
    let asked = |rules: &Rules, of: &Resolved| -> Vec<_> {
        rules.outside(of).iter().map(|o| o.what).collect()
    };
    assert_eq!(asked(&some, &agent("q:7b", here)), [""; 0]);
    assert_eq!(asked(&some, &agent("big", here)), ["model"]);
    let wider = some.widened(&agent("big", here)).unwrap();
    assert_eq!(asked(&wider, &agent("big", here)), [""; 0]);
    let run = some.run();
    assert!(run.place.egress.unwrap().model && run.llm.is_some());

    // Its cell reaches no model, so none of its cells can.
    let none = rules("");
    assert!(!none.run().place.egress.unwrap().model);
    let why = none.widened(&agent("q:7b", here)).unwrap_err();
    assert!(why.contains("a total of the group"), "{why}");

    let far = "http://10.1.2.3:80";
    let listed = rules(&format!("models = [\"q:7b {far}\"]"));
    assert_eq!(asked(&listed, &agent("q:7b", far)), ["model"]);
    let why = listed.widened(&agent("q:7b", far)).unwrap_err();
    assert!(why.contains("always asked"), "{why}");

    for bad in ["q:7b", "q http://x:1", "q 7b http://127.0.0.1:1", ""] {
        let source = format!("{RULES}models = [{}]", quoted(bad));
        assert!(Rules::parse(&source).is_err(), "{bad}");
    }
}
