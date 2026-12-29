//! Task 2.4 of `add-images`: what the operator sees, answers and finds in
//! the audit log.

use super::run::{Allowed, Image};
use super::saved_tests::{Layout, OCI, tar};
use super::tests::raw;
use crate::args::{FileValue, Run};
use crate::audit;
use crate::state::{Dir, Info};
use crate::tree::parse_rule;
use rhizo_cell::elf::Machine;
use rhizo_control::{Egress, Placement};
use rhizo_snapshot::{Snapshot, crc32c};
use serde_json::{Value, json};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

/// A state directory with an image's file beside it.
struct Host(Dir, Image);

impl Drop for Host {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0.0);
    }
}

/// The bytes of an image of one program, whose configuration says `more`.
fn saying(more: &Value) -> Vec<u8> {
    let app = raw(b'0', b"bin/python3", b"", b"code");
    let mut layout = Layout::default();
    let image = layout.image_saying("amd64", &[(OCI, tar(&[app]))], more);
    layout.index(&[image]);
    layout.bytes()
}

impl Host {
    fn new(name: &str, image: &[u8]) -> Self {
        let dir = std::env::temp_dir().join(format!("rhizo-ask-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let file = dir.join("a.tar");
        fs::write(&file, image).unwrap();
        let image = Image {
            file,
            ..Image::default()
        };
        Self(Dir(dir), image)
    }

    /// Lets the image run, `ask` answering.
    fn run(
        &self,
        run: &Run,
        egress: Egress,
        ask: impl FnOnce(&str) -> Option<bool>,
    ) -> Result<Vec<u8>, String> {
        let info = Info {
            pid: 1,
            vmm_pid: 0,
            vmm: "qemu-microvm".into(),
            arch: "x86_64".into(),
            memory_mib: 256,
            cpus: 1,
            boot_ms: 1,
            protocol: Some(rhizo_control::VERSION),
            floor: None,
            unseen: None,
            pinned: false,
            production: false,
            leave_free: false,
            store: None,
        };
        let at = Placement {
            egress,
            ..Placement::root()
        };
        let request = rhizo_control::Run {
            placement: at,
            ..rhizo_control::Run::default()
        };
        Allowed::new(&self.0, &info, &self.1, run, &request, |q| Ok(ask(q)))?.file()
    }

    /// What the audit log says of images: each record's part `key`.
    fn audited(&self, key: &str) -> Vec<Value> {
        let mut out = Vec::new();
        for file in fs::read_dir(audit::dir(&self.0.0)).into_iter().flatten() {
            let text = fs::read_to_string(file.unwrap().path()).unwrap();
            let records = text.lines().filter_map(|l| serde_json::from_str(l).ok());
            out.extend(records.filter_map(|r: Value| Some(r.get("host")?.get(key)?.clone())));
        }
        out
    }
}

fn unasked(question: &str) -> Option<bool> {
    panic!("asked: {question}")
}

#[cfg(target_arch = "x86_64")]
#[test]
fn an_answer_is_kept_for_one_image() {
    let mut host = Host::new("kept", &saying(&json!({})));
    let run = Run::default();
    let none = || Egress::None;
    // Nobody to ask, or a no: nothing is kept, and nothing started.
    let refused = "is new here, and there is no terminal to ask at: `--yes` lets it run";
    assert_eq!(host.run(&run, none(), |_| None).unwrap_err(), refused);
    let refused = "not approved: nothing started";
    assert_eq!(
        host.run(&run, none(), |_| Some(false)).unwrap_err(),
        refused
    );
    assert_eq!(host.audited("answer"), Vec::<Value>::new());
    assert!(host.run(&run, none(), |_| Some(true)).is_ok());
    assert!(host.run(&run, none(), unasked).is_ok());
    // Another image at the same path is another question.
    fs::write(&host.1.file, saying(&json!({"WorkingDir": "/opt"}))).unwrap();
    let mut asked = false;
    let no = |_: &str| {
        asked = true;
        None
    };
    assert!(host.run(&run, none(), no).is_err());
    assert!(asked);
    host.1.yes = true;
    assert!(host.run(&run, none(), unasked).is_ok());
    assert_eq!(host.audited("answer"), ["asked", "kept", "--yes"]);
    let digests = host.audited("digest");
    assert!(digests[0] == digests[1] && digests[1] != digests[2]);
    // Its owner's alone.
    let mode = |p: &Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;
    let kept = host.0.0.join("images");
    assert_eq!(mode(&kept), 0o700);
    let files = fs::read_dir(&kept).unwrap().map(|f| f.unwrap().path());
    assert_eq!(files.map(|f| mode(&f)).collect::<Vec<_>>(), [0o600; 2]);
}

/// Spec `images`, "A file that changes between two readings".
#[cfg(target_arch = "x86_64")]
#[test]
fn a_file_replaced_during_the_question_does_not_run() {
    let host = Host::new("replaced", &saying(&json!({})));
    let other = saying(&json!({"WorkingDir": "/opt"}));
    let replace = |_: &str| {
        fs::write(&host.1.file, &other).unwrap();
        Some(true)
    };
    let bytes = host.run(&Run::default(), Egress::None, replace).unwrap();
    let cell = Snapshot::from_bytes(bytes, Machine::X86_64, crc32c).unwrap();
    assert_eq!(cell.files().getcwd().unwrap(), b"/srv");
    // What is there now was never answered for.
    let mut asked = false;
    let no = |_: &str| {
        asked = true;
        Some(false)
    };
    assert!(host.run(&Run::default(), Egress::None, no).is_err());
    assert!(asked);
}

#[cfg(target_arch = "x86_64")]
#[test]
fn the_operator_sees_the_image_and_what_it_is_given() {
    let image = json!({
        "Cmd": ["python3", "a b", "\u{1b}[2J"],
        "Env": ["PATH=/bin", "KEY\r=hidden"],
        "User": "app\u{202e}",
        "ExposedPorts": {"80/tcp": {}, "443/tcp": {}},
        "Volumes": {"/data": {}},
        "Healthcheck": {"Test": ["CMD", "x"]},
    });
    let mut host = Host::new("seen", &saying(&image));
    host.1.dns = vec![[1, 1, 1, 1].into()];
    let run = Run {
        env: vec!["TOKEN=secret".into()],
        files: vec![("/etc/x".into(), FileValue::Host("/home/me/x".into()))],
        ..Run::default()
    };
    let egress = Egress::Rules(vec![parse_rule("tcp:1.1.1.1:443").unwrap()]);
    let mut seen = String::new();
    let see = |q: &str| {
        seen = q.into();
        Some(true)
    };
    let size = crate::size(host.run(&run, egress, see).unwrap().len());
    // A long text goes on in rows of its own.
    let text = seen.replace(&format!("\n{:15}", ""), "");
    let digest = host.audited("digest")[0].as_str().unwrap().to_string();
    for row in [
        format!("  digest:      {digest}\n"),
        "  for:         x86_64\n".into(),
        "  command:     python3 \"a b\" \\u{1b}[2J\n".into(),
        "  in:          /srv\n".into(),
        "  env:         PATH, KEY\\u{d}\n".into(),
        "  not kept:    user app\\u{202e}, port 443/tcp, port 80/tcp, volume /data, health check\n"
            .into(),
        format!("it takes {size} of the VM's memory while it is loaded, "),
        "  network:     tcp:1.1.1.1/32:443\n".into(),
        "  DNS:         1.1.1.1\n".into(),
        "  files:       /etc/x from /home/me/x\n".into(),
        "  env:         TOKEN\n".into(),
        "  memory:      unlimited\n".into(),
    ] {
        assert!(text.contains(&row), "no {row:?} in {text}");
    }
    assert!(!seen.contains(|c: char| c.is_control() && c != '\n'));
    // Nor a value of the environment, there or in the log.
    let given = host.audited("given")[0].clone();
    assert_eq!(given["network"], "tcp:1.1.1.1/32:443");
    assert_eq!(given["env"], "TOKEN");
    let kept = fs::read_dir(host.0.0.join("images")).unwrap().next();
    let kept = fs::read_to_string(kept.unwrap().unwrap().path()).unwrap();
    for text in [&seen, &given.to_string(), &kept] {
        assert!(!text.contains("secret") && !text.contains("hidden"));
    }
}
