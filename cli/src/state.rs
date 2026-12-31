//! The small local state that lets later commands find the VM `rhizo up`
//! started: a directory with the state file, the control socket and logs.
//! Once the VM is down only the console log stays, the last VM's, until the
//! next `rhizo up` replaces it, and, for good, the audit log (`audit/`) and
//! what the model gate gave to agents (`gate/`, `gate.port`).

use std::fs;
use std::path::{Path, PathBuf};

/// The state directory and the files in it.
#[derive(Debug, Clone)]
pub struct Dir(pub PathBuf);

impl Dir {
    /// `--state`, else `$RHIZO_STATE`, else `~/.rhizo`.
    pub fn resolve(given: Option<PathBuf>) -> Self {
        let dir = given
            .or_else(|| std::env::var_os("RHIZO_STATE").map(PathBuf::from))
            .or_else(|| std::env::var_os("HOME").map(|h| Path::new(&h).join(".rhizo")))
            .unwrap_or_else(|| PathBuf::from("/tmp/rhizo"));
        Dir(dir)
    }

    /// Creates the directory if it is missing, and makes it reachable by
    /// its user alone (mode `0700`), as it holds the control socket, which
    /// controls every cell (change `authenticate-control-channel`).
    pub fn create(&self) -> Result<(), String> {
        use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&self.0)
            .and_then(|()| fs::set_permissions(&self.0, fs::Permissions::from_mode(0o700)))
            .map_err(|e| format!("cannot create {}: {e}", self.0.display()))
    }

    pub fn state(&self) -> PathBuf {
        self.0.join("state")
    }
    /// The control socket: in the state directory, or in the system's
    /// temporary directory when that path is too long for a Unix socket.
    pub fn socket(&self) -> PathBuf {
        xtask::control::socket_in(&self.0)
    }
    /// The kernel's console text.
    pub fn console(&self) -> PathBuf {
        self.0.join("console.log")
    }
    /// The background server's own output.
    pub fn log(&self) -> PathBuf {
        self.0.join("server.log")
    }
    /// The key of the link between the kernel and its accelerator broker
    /// (`crate::accel::key`).
    pub fn broker_key(&self) -> PathBuf {
        self.0.join("broker.key")
    }
    /// The published ports, as the server lists them for `ps`
    /// (`crate::publish`).
    pub fn ports(&self) -> PathBuf {
        self.0.join("ports")
    }
    /// The model gate's own files (`crate::gate`).
    pub fn gate(&self) -> PathBuf {
        self.0.join("gate")
    }
    /// The port the model gate listens on, the same for every VM: agents
    /// saved with one find it in the next.
    pub fn gate_port(&self) -> PathBuf {
        self.0.join("gate.port")
    }
    /// The VM's cells that are suspended when nobody uses them
    /// (`crate::sheet::unused`).
    pub fn sheets(&self) -> PathBuf {
        self.0.join("sheets")
    }

    /// The programs that agents wrote for cells of the page, each by its digest
    /// and kept once its checks passed (`crate::sheet::write`).
    pub fn programs(&self) -> PathBuf {
        self.0.join("programs")
    }

    /// The cells that their owner kept (`crate::web::kept`).
    pub fn kept(&self) -> PathBuf {
        self.0.join("kept")
    }

    /// The programs that agents wrote for those.
    pub fn kept_programs(&self) -> PathBuf {
        self.kept().join("programs")
    }

    /// The model gate's socket, for the commands that start agents: beside
    /// that of control, as a VM nobody asks for a model leaves no `gate/`.
    pub fn gate_socket(&self) -> PathBuf {
        self.socket().with_extension("gate")
    }
    /// The kernel image the VM booted (a copy: later builds replace the
    /// original).
    pub fn kernel(&self) -> PathBuf {
        self.0.join("kernel")
    }

    /// Removes what a VM leaves here but the console log, the state file
    /// last (`rhizo down` waits for it to go). Files that are not there
    /// are fine.
    pub fn clean(&self) {
        for file in [
            self.0.join("state.new"),
            self.0.join("ports.new"),
            self.ports(),
            self.socket(),
            self.gate_socket(),
            self.sheets(),
            self.kernel(),
            self.log(),
            self.broker_key(),
            self.state(),
        ] {
            let _ = fs::remove_file(file);
        }
        // The locks of who makes the warm tools, and of who changes tools.
        for locks in ["tools-warm", "tools"] {
            let _ = fs::remove_dir_all(self.0.join(locks));
        }
        let _ = fs::remove_dir_all(self.programs());
    }
}

/// What `rhizo up` records about the VM.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Info {
    /// The background server's process.
    pub pid: u32,
    /// The VMM's process.
    pub vmm_pid: u32,
    pub vmm: String,
    pub arch: String,
    pub memory_mib: u32,
    pub cpus: u32,
    /// Milliseconds from launching the VMM to the kernel's hello.
    pub boot_ms: u64,
    /// The control protocol the kernel's hello named; `None` in the state
    /// of a server older than version 4, whose kernel speaks version 3 at
    /// most.
    pub protocol: Option<u8>,
    /// The deny floor the kernel holds (`None`: a kernel of protocol 3, or
    /// a server that sent none).
    pub floor: Option<crate::floor::Floor>,
    /// The speculation protections the kernel said at its start that it does
    /// not see, in its words.
    pub unseen: Option<String>,
    /// Whether each vCPU has a host core of its own (`up --pin`).
    pub pinned: bool,
    /// Whether the VM is for tenants that do not trust each other
    /// (`up --production`).
    pub production: bool,
    /// Whether cells without a memory limit leave memory free (not with
    /// `up --unlimited`, nor under a server older than the rule).
    pub leave_free: bool,
    /// The volumes' file (`None` too under a server that did not write it).
    pub store: Option<PathBuf>,
}

impl Info {
    pub fn encode(&self) -> String {
        let mut text = format!(
            "pid={}\nvmm_pid={}\nvmm={}\narch={}\nmemory_mib={}\ncpus={}\nboot_ms={}\n",
            self.pid, self.vmm_pid, self.vmm, self.arch, self.memory_mib, self.cpus, self.boot_ms
        );
        if let Some(p) = self.protocol {
            text += &format!("protocol={p}\n");
        }
        if let Some(u) = &self.unseen {
            text += &format!("unseen={u}\n");
        }
        if let Some(s) = &self.store {
            // A path with no control characters (`volume::store`).
            text += &format!("store={}\n", s.display());
        }
        for (name, on) in [
            ("pinned", self.pinned),
            ("production", self.production),
            ("leave_free", self.leave_free),
        ] {
            if on {
                text += &format!("{name}=1\n");
            }
        }
        if let Some(f) = &self.floor {
            text += &f.encode();
        }
        text
    }

    pub fn decode(text: &str) -> Option<Self> {
        let field = |name: &str| {
            text.lines()
                .find_map(|l| l.strip_prefix(name)?.strip_prefix('='))
        };
        Some(Info {
            pid: field("pid")?.parse().ok()?,
            vmm_pid: field("vmm_pid")?.parse().ok()?,
            vmm: field("vmm")?.into(),
            arch: field("arch")?.into(),
            memory_mib: field("memory_mib")?.parse().ok()?,
            cpus: field("cpus")?.parse().ok()?,
            boot_ms: field("boot_ms")?.parse().ok()?,
            protocol: match field("protocol") {
                Some(p) => Some(p.parse().ok()?),
                None => None,
            },
            floor: crate::floor::Floor::decode(text),
            unseen: field("unseen").map(String::from),
            pinned: field("pinned") == Some("1"),
            production: field("production") == Some("1"),
            leave_free: field("leave_free") == Some("1"),
            store: field("store").map(PathBuf::from),
        })
    }

    /// The state of a VM that is up, if one is.
    pub fn read(dir: &Dir) -> Option<Self> {
        let info = Self::decode(&fs::read_to_string(dir.state()).ok()?)?;
        alive(info.pid).then_some(info)
    }

    /// Writes the state file at once (a reader never sees half of it).
    pub fn write(&self, dir: &Dir) -> Result<(), String> {
        let tmp = dir.0.join("state.new");
        fs::write(&tmp, self.encode())
            .and_then(|()| fs::rename(&tmp, dir.state()))
            .map_err(|e| format!("cannot write {}: {e}", dir.state().display()))
    }
}

/// Whether process `pid` runs: one that ended is not, though its parent has
/// yet to wait for it (state `Z`, after the name in brackets).
pub fn alive(pid: u32) -> bool {
    let stat = fs::read_to_string(format!("/proc/{pid}/stat")).unwrap_or_default();
    stat.rsplit_once(") ")
        .is_some_and(|(_, rest)| !rest.starts_with('Z'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn info_round_trips() {
        let info = Info {
            pid: 10,
            vmm_pid: 11,
            vmm: "qemu-microvm".into(),
            arch: "x86_64".into(),
            memory_mib: 256,
            cpus: 2,
            boot_ms: 40,
            protocol: Some(4),
            floor: Some(crate::floor::Floor {
                deny: Vec::new(),
                carved: vec![crate::tree::endpoint_rule("10.0.2.2:11434").unwrap()],
                model: None,
                index: Vec::new(),
            }),
            unseen: Some("a predictor barrier; more".into()),
            pinned: true,
            production: true,
            leave_free: true,
            store: Some("/a dir/s=1.img".into()),
        };
        assert_eq!(Info::decode(&info.encode()), Some(info.clone()));
        // A version-3 server wrote no protocol.
        let old = Info {
            protocol: None,
            floor: None,
            unseen: None,
            pinned: false,
            production: false,
            leave_free: false,
            store: None,
            ..info
        };
        assert_eq!(old.encode().lines().count(), 7);
        assert_eq!(Info::decode(&old.encode()), Some(old));
        assert_eq!(Info::decode("pid=1\n"), None);
        assert_eq!(Info::decode("garbage"), None);
    }

    #[test]
    fn cleaning_leaves_only_the_console_and_audit_logs() {
        let dir = Dir(std::env::temp_dir().join(format!("rhizo-clean-{}", std::process::id())));
        let _ = fs::remove_dir_all(&dir.0);
        fs::create_dir_all(&dir.0).unwrap();
        for file in [
            dir.state(),
            dir.0.join("state.new"),
            dir.socket(),
            dir.console(),
            dir.log(),
            dir.kernel(),
            dir.sheets(),
        ] {
            fs::write(file, b"x").unwrap();
        }
        let audit = crate::audit::dir(&dir.0);
        fs::create_dir_all(&audit).unwrap();
        fs::write(audit.join("audit-000000.jsonl"), b"x").unwrap();
        for locks in ["tools-warm", "tools"] {
            fs::create_dir(dir.0.join(locks)).unwrap();
            fs::write(dir.0.join(locks).join("lock"), b"").unwrap();
        }
        fs::create_dir(dir.programs()).unwrap();
        fs::write(dir.programs().join("0"), b"").unwrap();
        dir.clean();
        let mut left: Vec<_> = fs::read_dir(&dir.0)
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        left.sort();
        assert_eq!(left, ["audit", "console.log"]);
        dir.clean();
        assert!(dir.console().exists());
        assert!(audit.join("audit-000000.jsonl").exists());
        fs::remove_dir_all(&dir.0).unwrap();
    }

    /// A new state directory, and one that already existed open to
    /// everyone, are both left to their user alone.
    #[test]
    fn the_state_directory_is_private() {
        use std::os::unix::fs::PermissionsExt;
        let mode = |p: &Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;
        let root = std::env::temp_dir().join(format!("rhizo-private-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let new = Dir(root.join("a").join("state"));
        new.create().unwrap();
        assert_eq!(mode(&new.0), 0o700);
        let old = Dir(root.join("old"));
        fs::create_dir_all(&old.0).unwrap();
        fs::set_permissions(&old.0, fs::Permissions::from_mode(0o777)).unwrap();
        old.create().unwrap();
        assert_eq!(mode(&old.0), 0o700);
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn this_process_is_alive() {
        assert!(alive(std::process::id()));
    }

    /// A server that was killed is no VM that is up, waited for or not.
    #[test]
    fn a_process_that_ended_is_not_alive() {
        let mut child = std::process::Command::new("true").spawn().unwrap();
        let pid = child.id();
        // SAFETY: `info` is writable, and `WNOWAIT` leaves the child unwaited.
        unsafe {
            let mut info: libc::siginfo_t = std::mem::zeroed();
            let how = libc::WEXITED | libc::WNOWAIT;
            assert_eq!(libc::waitid(libc::P_PID, pid, &mut info, how), 0);
        }
        assert!(!alive(pid));
        child.wait().unwrap();
        assert!(!alive(pid));
    }
}
