//! External programs and guest images downloaded on demand into
//! `target/tools/`, pinned by version and SHA-256 (design decision D9).
//!
//! Overrides: `RHIZO_FIRECRACKER`, `RHIZO_CLOUD_HYPERVISOR` and
//! `RHIZO_REFERENCE_KERNEL` point at local files instead of downloading.
//! Node.js is downloaded only when `RHIZO_NODE` is set (change
//! `add-node-workload`), llama.cpp's server only when
//! `RHIZO_LLAMA` is (change `add-accelerators`), Bun only when `RHIZO_BUN`
//! is (change `add-bun-workload`), actionlint only when
//! `RHIZO_ACTIONLINT` is.

use crate::Result;
use crate::arch::{self, Arch};
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

/// A pinned download.
struct Artifact {
    /// File name inside `target/tools/`.
    file: &'static str,
    url: &'static str,
    sha256: &'static str,
}

const FIRECRACKER_VERSION: &str = "v1.15.1";

fn firecracker_artifact(arch: Arch) -> Artifact {
    match arch {
        Arch::X86_64 => Artifact {
            file: "firecracker-v1.15.1-x86_64.tgz",
            url: "https://github.com/firecracker-microvm/firecracker/releases/download/v1.15.1/firecracker-v1.15.1-x86_64.tgz",
            sha256: "d4a32ab2322d887ca1bc4a4e7afa9cc35393e6362dfc2b3becb389d362e4275a",
        },
        // Pinned on the first verified run on ARM64 hardware with KVM.
        Arch::Aarch64 => Artifact {
            file: "firecracker-v1.15.1-aarch64.tgz",
            url: "https://github.com/firecracker-microvm/firecracker/releases/download/v1.15.1/firecracker-v1.15.1-aarch64.tgz",
            sha256: "",
        },
    }
}

fn cloud_hypervisor_artifact(arch: Arch) -> Artifact {
    match arch {
        Arch::X86_64 => Artifact {
            file: "cloud-hypervisor-v54.0",
            url: "https://github.com/cloud-hypervisor/cloud-hypervisor/releases/download/v54.0/cloud-hypervisor-static",
            sha256: "4f4f98a3d661a40f3e5272627cc895a1b2e525f2f6bedf5f895f9cd21ba5c65b",
        },
        // Pinned on the first verified run on ARM64 hardware with KVM.
        Arch::Aarch64 => Artifact {
            file: "cloud-hypervisor-v54.0-aarch64",
            url: "https://github.com/cloud-hypervisor/cloud-hypervisor/releases/download/v54.0/cloud-hypervisor-static-aarch64",
            sha256: "",
        },
    }
}

/// Firecracker's published CI guest kernels (Linux 6.1).
fn reference_kernel_artifact(arch: Arch) -> Artifact {
    match arch {
        Arch::X86_64 => Artifact {
            file: "vmlinux-6.1.155",
            url: "https://s3.amazonaws.com/spec.ccfc.min/firecracker-ci/v1.15/x86_64/vmlinux-6.1.155",
            sha256: "e20e46d0c36c55c0d1014eb20576171b3f3d922260d9f792017aeff53af3d4f2",
        },
        Arch::Aarch64 => Artifact {
            file: "vmlinux-6.1.155-aarch64",
            url: "https://s3.amazonaws.com/spec.ccfc.min/firecracker-ci/v1.15/aarch64/vmlinux-6.1.155",
            sha256: "e3544b10603acbf3db492cb52e000d22ba202cb4b63b9add027565683e11c591",
        },
    }
}

/// The pinned Node.js release (LTS "Krypton"; MIT license, its bundled
/// dependencies under the licenses its `LICENSE` file lists).
pub const NODE_VERSION: &str = "v24.22.3";

/// The official Linux build of [`NODE_VERSION`] (dynamically linked with
/// glibc), as nodejs.org publishes it with its SHA-256 (`SHASUMS256.txt`).
fn node_artifact(arch: Arch) -> Artifact {
    match arch {
        Arch::X86_64 => Artifact {
            file: "node-v24.22.3-linux-x64.tar.xz",
            url: "https://nodejs.org/dist/v24.22.3/node-v24.22.3-linux-x64.tar.xz",
            sha256: "4f2b175a6d53a5c617a80dba2676238a0688cef28c6da4eba35c7d844e66fcfb",
        },
        Arch::Aarch64 => Artifact {
            file: "node-v24.22.3-linux-arm64.tar.xz",
            url: "https://nodejs.org/dist/v24.22.3/node-v24.22.3-linux-arm64.tar.xz",
            sha256: "6e51a2ada00f0011cc266f65d98922b403d7ad88f809ca2aa615a5fe1ce6e86c",
        },
    }
}

/// The `node` executable of [`NODE_VERSION`] for the cells' architecture,
/// unmodified from its archive, with the release's `LICENSE` next to it.
pub fn node() -> Result<PathBuf> {
    let tools = Tools::lock(dir()?)?;
    let dir = &tools.dir;
    let arch = arch::current();
    let binary = dir.join(format!("node-{NODE_VERSION}-{}", arch.id()));
    if !binary.exists() {
        let artifact = node_artifact(arch);
        let archive = tools.fetch(&artifact)?;
        let top = artifact.file.trim_end_matches(".tar.xz");
        run(Command::new("tar")
            .arg("-xJf")
            .arg(&archive)
            .arg("-C")
            .arg(dir)
            .arg(format!("{top}/bin/node"))
            .arg(format!("{top}/LICENSE")))?;
        fs::rename(
            dir.join(top).join("LICENSE"),
            dir.join(format!("node-{NODE_VERSION}-LICENSE")),
        )
        .map_err(|e| format!("unexpected Node.js archive layout: {e}"))?;
        fs::rename(dir.join(top).join("bin/node"), &binary)
            .map_err(|e| format!("unexpected Node.js archive layout: {e}"))?;
        let _ = fs::remove_dir_all(dir.join(top));
    }
    Ok(binary)
}

/// The pinned Bun release (MIT; it links JavaScriptCore, LGPL-2: a test
/// input, never shipped), as npm publishes its x86_64 Linux build.
pub const BUN_VERSION: &str = "1.5.0";

/// The `bun` executable of [`BUN_VERSION`], unmodified from its archive.
pub fn bun() -> Result<PathBuf> {
    let artifact = Artifact {
        file: "bun-linux-x64-1.5.0.tgz",
        url: "https://registry.npmjs.org/@oven/bun-linux-x64/-/bun-linux-x64-1.5.0.tgz",
        sha256: "ad27ca7de655a39872dbc6827bb41cd1bdc321eeeacb6d84861d28908784f7b6",
    };
    let name = format!("bun-{BUN_VERSION}-x86_64");
    Tools::lock(dir()?)?.unpacked(&artifact, &name, "package/bin/bun")
}

/// `script` compiled ahead of time by [`bun`], without the parts of the
/// runtime it never calls. No two builds are the same bytes, so one is kept
/// for each text of the script.
pub fn bun_compiled(script: &Path) -> Result<PathBuf> {
    let bun = bun()?;
    let tools = Tools::lock(dir()?)?;
    let text = sha256(script)?;
    let name = format!("bun-{BUN_VERSION}-{}", text.get(..16).unwrap_or(&text));
    let program = tools.dir.join(&name);
    if !program.exists() {
        // Aside, then renamed: a run that is killed leaves no half of it.
        let partial = tools.dir.join(format!("{name}.partial"));
        run(Command::new(bun)
            .args(["compile", "--trim", "--outfile"])
            .arg(&partial)
            .arg(script)
            .env_clear()
            .env("HOME", &tools.dir)
            .current_dir(&tools.dir))?;
        fs::rename(&partial, &program)
            .map_err(|e| format!("cannot store {}: {e}", program.display()))?;
    }
    Ok(program)
}

/// The pinned llama.cpp release (MIT): its CPU build of `llama-server`,
/// run as a program of its own, never linked (change `add-accelerators`).
pub const LLAMA_VERSION: &str = "b13000";

/// llama.cpp's CPU build for the host's architecture: a directory of
/// programs and the libraries they find next to them.
fn llama_artifact() -> Result<Artifact> {
    Ok(match std::env::consts::ARCH {
        "x86_64" => Artifact {
            file: "llama-b13000-bin-ubuntu-x64.tar.gz",
            url: "https://github.com/ggml-org/llama.cpp/releases/download/b13000/llama-b13000-bin-ubuntu-x64.tar.gz",
            sha256: "a36d4c8c7e7cd80f6bef6d99289a6141d5adc6810c3854eaf3e0fe193179ed7a",
        },
        "aarch64" => Artifact {
            file: "llama-b13000-bin-ubuntu-arm64.tar.gz",
            url: "https://github.com/ggml-org/llama.cpp/releases/download/b13000/llama-b13000-bin-ubuntu-arm64.tar.gz",
            sha256: "73e2bfccacd7c951a93fb56d5d068c8600710b2347c72c47556414d849de1a5a",
        },
        other => return Err(format!("no llama.cpp build for {other}")),
    })
}

/// The `llama-server` of [`LLAMA_VERSION`], unmodified from its archive,
/// its `LICENSE` next to it.
pub fn llama_server() -> Result<PathBuf> {
    let name = format!("llama-{LLAMA_VERSION}-{}", std::env::consts::ARCH);
    let program = format!("llama-{LLAMA_VERSION}/llama-server");
    Tools::lock(dir()?)?.unpacked(&llama_artifact()?, &name, &program)
}

/// The tiny GGUF model `llama-server` runs in tests, kept in the repository
/// with its licence (`cli/testdata/stories260K.LICENSE`).
pub fn tiny_model() -> PathBuf {
    crate::workspace_root().join("cli/testdata/stories260K.gguf")
}

/// A `llama-server` running a model on the CPU, on a free local port,
/// stopped when dropped.
#[derive(Debug)]
pub struct LlamaServer {
    child: std::process::Child,
    /// `http://127.0.0.1:<port>`.
    pub url: String,
}

impl LlamaServer {
    /// Starts the pinned `llama-server` on `model` with `slots` slots of
    /// 1024 tokens and the arguments `more`, and waits until it serves.
    pub fn start(model: &Path, slots: u32, more: &[&str]) -> Result<Self> {
        let port = std::net::TcpListener::bind("127.0.0.1:0")
            .and_then(|l| l.local_addr())
            .map_err(|e| format!("no free port: {e}"))?
            .port();
        let log = dir()?.join(format!("llama-server-{port}.log"));
        let out = fs::File::create(&log).map_err(|e| format!("cannot create log: {e}"))?;
        let err = out.try_clone().map_err(|e| e.to_string())?;
        let child = Command::new(llama_server()?)
            .arg("-m")
            .arg(model)
            .args(["--host", "127.0.0.1", "--port", &port.to_string()])
            .args(["-c", &(1024 * slots).to_string()])
            .args(["-np", &slots.to_string(), "-t", "2", "--no-webui"])
            .args(more)
            .stdout(out)
            .stderr(err)
            .spawn()
            .map_err(|e| format!("cannot start llama-server: {e}"))?;
        let mut server = Self {
            child,
            url: format!("http://127.0.0.1:{port}"),
        };
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
        while std::time::Instant::now() < deadline {
            if let Ok(Some(status)) = server.child.try_wait() {
                let text = fs::read_to_string(&log).unwrap_or_default();
                return Err(format!("llama-server exited with {status}:\n{text}"));
            }
            if healthy(port) {
                return Ok(server);
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        Err(format!(
            "llama-server not ready in 60 s; see {}",
            log.display()
        ))
    }
}

impl Drop for LlamaServer {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Whether `/health` on `port` answers 200.
fn healthy(port: u16) -> bool {
    use std::io::{Read, Write};
    let Ok(mut stream) = std::net::TcpStream::connect(("127.0.0.1", port)) else {
        return false;
    };
    let mut reply = Vec::new();
    stream
        .write_all(b"GET /health HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n")
        .and_then(|()| stream.read_to_end(&mut reply))
        .is_ok()
        && reply.starts_with(b"HTTP/1.1 200")
}

/// The pinned actionlint release (MIT) for the host's architecture.
fn actionlint_artifact() -> Result<Artifact> {
    Ok(match std::env::consts::ARCH {
        "x86_64" => Artifact {
            file: "actionlint_1.7.7_linux_amd64.tar.gz",
            url: "https://github.com/rhysd/actionlint/releases/download/v1.7.7/actionlint_1.7.7_linux_amd64.tar.gz",
            sha256: "023070a287cd8cccd71515fedc843f1985bf96c436b7effaecce67290e7e0757",
        },
        "aarch64" => Artifact {
            file: "actionlint_1.7.7_linux_arm64.tar.gz",
            url: "https://github.com/rhysd/actionlint/releases/download/v1.7.7/actionlint_1.7.7_linux_arm64.tar.gz",
            sha256: "401942f9c24ed71e4fe71b76c7d638f66d8633575c4016efd2977ce7c28317d0",
        },
        other => return Err(format!("no actionlint build for {other}")),
    })
}

/// The pinned actionlint when `RHIZO_ACTIONLINT` is set, else the installed
/// one, if any.
pub fn actionlint() -> Result<PathBuf> {
    if env::var_os("RHIZO_ACTIONLINT").is_none() {
        return Ok(PathBuf::from("actionlint"));
    }
    let artifact = actionlint_artifact()?;
    let tools = Tools::lock(dir()?)?;
    let archive = tools.fetch(&artifact)?;
    let dir = tools.dir.join(artifact.file.trim_end_matches(".tar.gz"));
    fs::create_dir_all(&dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    run(Command::new("tar")
        .arg("-xzf")
        .arg(&archive)
        .arg("-C")
        .arg(&dir)
        .arg("actionlint"))?;
    Ok(dir.join("actionlint"))
}

/// The tools directory, created if needed.
pub fn dir() -> Result<PathBuf> {
    let dir = crate::target_dir().join("tools");
    fs::create_dir_all(&dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    Ok(dir)
}

/// Path to the Firecracker binary.
pub fn firecracker() -> Result<PathBuf> {
    if let Some(path) = env::var_os("RHIZO_FIRECRACKER") {
        return Ok(PathBuf::from(path));
    }
    let tools = Tools::lock(dir()?)?;
    let dir = &tools.dir;
    let arch = arch::current();
    let binary = dir.join(format!("firecracker-{FIRECRACKER_VERSION}-{}", arch.id()));
    if !binary.exists() {
        let archive = tools.fetch(&firecracker_artifact(arch))?;
        run(Command::new("tar")
            .arg("-xzf")
            .arg(&archive)
            .arg("-C")
            .arg(dir))?;
        let extracted = dir
            .join(format!("release-{FIRECRACKER_VERSION}-{}", arch.id()))
            .join(format!("firecracker-{FIRECRACKER_VERSION}-{}", arch.id()));
        fs::rename(&extracted, &binary)
            .map_err(|e| format!("unexpected Firecracker archive layout: {e}"))?;
    }
    Ok(binary)
}

/// Path to the Cloud Hypervisor binary.
pub fn cloud_hypervisor() -> Result<PathBuf> {
    if let Some(path) = env::var_os("RHIZO_CLOUD_HYPERVISOR") {
        return Ok(PathBuf::from(path));
    }
    let binary = Tools::lock(dir()?)?.fetch(&cloud_hypervisor_artifact(arch::current()))?;
    make_executable(&binary)?;
    Ok(binary)
}

/// Path to the reference Linux guest kernel.
pub fn reference_kernel() -> Result<PathBuf> {
    if let Some(path) = env::var_os("RHIZO_REFERENCE_KERNEL") {
        return Ok(PathBuf::from(path));
    }
    Tools::lock(dir()?)?.fetch(&reference_kernel_artifact(arch::current()))
}

/// The tools directory, held by one thread of one process at a time: what
/// is there is whole, and what is missing is downloaded once.
struct Tools {
    dir: PathBuf,
    /// Locked until it is closed.
    _lock: fs::File,
}

impl Tools {
    /// Waits for whoever holds `dir`.
    fn lock(dir: PathBuf) -> Result<Self> {
        let path = dir.join(".lock");
        let lock = fs::File::create(&path).and_then(|f| f.lock().map(|()| f));
        let _lock = lock.map_err(|e| format!("cannot lock {}: {e}", path.display()))?;
        Ok(Self { dir, _lock })
    }

    /// Downloads `artifact` unless already present, and verifies its checksum.
    fn fetch(&self, artifact: &Artifact) -> Result<PathBuf> {
        let path = self.dir.join(artifact.file);
        if !path.exists() {
            crate::report::text(&format!("[xtask] downloading {}", artifact.url));
            let partial = path.with_extension("partial");
            download(artifact.url, &partial)?;
            fs::rename(&partial, &path).map_err(|e| format!("cannot store download: {e}"))?;
        }
        let actual = sha256(&path)?;
        if artifact.sha256.is_empty() {
            crate::report::text(&format!(
                "[xtask] {} is not pinned yet; sha256 = {actual} (add it to xtask/src/tools.rs)",
                artifact.file
            ));
            if env::var_os("GITHUB_ACTIONS").is_some() {
                println!("::notice title=unpinned-sha256::{} {actual}", artifact.file);
            }
            if env::var_os("RHIZO_ALLOW_UNPINNED").is_none() {
                return Err(format!(
                    "refusing to run unpinned download {}; check it, then pin its sha256 in \
                     xtask/src/tools.rs (or set RHIZO_ALLOW_UNPINNED=1 to run it once)",
                    artifact.file
                ));
            }
        } else if actual != artifact.sha256 {
            let _ = fs::remove_file(&path);
            return Err(format!(
                "checksum mismatch for {}: expected {}, got {actual}; the file was deleted, \
                 re-run to download it again",
                artifact.file, artifact.sha256
            ));
        }
        Ok(path)
    }

    /// `program` of the archive `artifact`, extracted into the directory
    /// `name` unless all its files are already there.
    fn unpacked(&self, artifact: &Artifact, name: &str, program: &str) -> Result<PathBuf> {
        let dir = self.dir.join(name);
        // The archive's list of files, written once they are all out. CI's
        // cache of `target/` keeps directories and links without the files.
        let whole = fs::read_to_string(dir.join(".files"))
            .is_ok_and(|files| files.lines().all(|f| dir.join(f).exists()));
        if !whole {
            let archive = self.fetch(artifact)?;
            // Aside, then renamed: a run that is killed leaves no half of it.
            let partial = self.dir.join(format!("{name}.partial"));
            let _ = fs::remove_dir_all(&partial);
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir(&partial)
                .map_err(|e| format!("cannot create {}: {e}", partial.display()))?;
            let files = fs::File::create(partial.join(".files"))
                .map_err(|e| format!("cannot create {}: {e}", partial.display()))?;
            run(Command::new("tar")
                .arg("-xzvf")
                .arg(&archive)
                .arg("-C")
                .arg(&partial)
                .stdout(files))?;
            fs::rename(&partial, &dir)
                .map_err(|e| format!("cannot store {}: {e}", dir.display()))?;
        }
        let program = dir.join(program);
        if !program.exists() {
            return Err(format!(
                "unexpected archive layout: no {}",
                program.display()
            ));
        }
        Ok(program)
    }
}

/// `curl` as every download runs it: a passing error of the network or the
/// server (a timeout, 408, 429, 500, 502, 503, 504) is tried again, and a
/// host that does not answer, or stops, fails in a little over two minutes.
pub(crate) fn curl() -> Command {
    let mut curl = Command::new("curl");
    curl.args(["--fail", "--location", "--silent", "--show-error"])
        .args(["--connect-timeout", "10"])
        .args(["--speed-limit", "1", "--speed-time", "20"])
        .args(["--retry", "5", "--retry-max-time", "120"]);
    curl
}

/// Downloads `url` into `to`, whose checksum is the caller's to check.
fn download(url: &str, to: &Path) -> Result {
    run(curl().arg("--output").arg(to).arg(url)).map_err(|e| format!("cannot download {url}: {e}"))
}

fn sha256(path: &Path) -> Result<String> {
    let out = Command::new("sha256sum")
        .arg(path)
        .output()
        .map_err(|e| format!("cannot run sha256sum: {e}"))?;
    if !out.status.success() {
        return Err(format!("sha256sum failed for {}", path.display()));
    }
    let text = String::from_utf8_lossy(&out.stdout);
    Ok(text
        .split_whitespace()
        .next()
        .unwrap_or_default()
        .to_string())
}

fn make_executable(path: &Path) -> Result {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(0o755))
        .map_err(|e| format!("cannot chmod {}: {e}", path.display()))
}

pub(crate) fn run(cmd: &mut Command) -> Result {
    let status = cmd
        .status()
        .map_err(|e| format!("cannot run {:?}: {e}", cmd.get_program()))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("{:?} failed with {status}", cmd.get_program()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};

    /// An archive of a program, a library and a link to it, under `root`,
    /// and the empty tools directory it is for.
    fn packed(root: &Path) -> (Artifact, PathBuf) {
        let _ = fs::remove_dir_all(root);
        let dir = root.join("tools");
        fs::create_dir_all(root.join("app")).unwrap();
        fs::create_dir_all(&dir).unwrap();
        fs::write(root.join("app/program"), vec![1; 4 << 20]).unwrap();
        fs::write(root.join("app/lib.so.1"), vec![2; 4 << 20]).unwrap();
        std::os::unix::fs::symlink("lib.so.1", root.join("app/lib.so")).unwrap();
        let archive = root.join("app.tar.gz");
        let mut tar = Command::new("tar");
        run(tar.arg("-czf").arg(&archive).arg("-C").arg(root).arg("app")).unwrap();
        let artifact = Artifact {
            file: "stored.tar.gz",
            url: format!("file://{}", archive.display()).leak(),
            sha256: sha256(&archive).unwrap().leak(),
        };
        (artifact, dir)
    }

    /// The sizes of the program and of the library its link leads to.
    fn sizes(dir: &Path, artifact: &Artifact) -> Result<(usize, usize)> {
        let tools = Tools::lock(dir.to_path_buf())?;
        let program = tools.unpacked(artifact, "app-1", "app/program")?;
        drop(tools);
        let size = |p: &Path| fs::read(p).map_or(0, |b| b.len());
        Ok((size(&program), size(&program.with_file_name("lib.so"))))
    }

    const WHOLE: Result<(usize, usize)> = Ok((4 << 20, 4 << 20));

    /// Many threads that need the same archive at once, none of it there:
    /// each finds the program with what it needs next to it, whole.
    #[test]
    fn tools_are_downloaded_once_for_many() {
        let root = env::temp_dir().join(format!("rhizo-tools-{}", std::process::id()));
        let (artifact, dir) = packed(&root);
        let start = std::sync::Barrier::new(16);
        let one = || {
            start.wait();
            sizes(&dir, &artifact)
        };
        let got: Vec<_> = std::thread::scope(|s| {
            let threads: Vec<_> = (0..16).map(|_| s.spawn(one)).collect();
            threads.into_iter().map(|t| t.join().unwrap()).collect()
        });
        fs::remove_dir_all(&root).unwrap();
        for g in got {
            assert_eq!(g, WHOLE);
        }
    }

    /// What is left of an extracted archive is not taken for all of it: CI's
    /// cache of `target/` keeps its directories and links without the files.
    #[test]
    fn tools_with_files_missing_are_unpacked_again() {
        let root = env::temp_dir().join(format!("rhizo-left-{}", std::process::id()));
        let (artifact, dir) = packed(&root);
        let unpacked = dir.join("app-1");
        let first = sizes(&dir, &artifact);
        // The archive goes too, as it does in CI.
        for path in [&dir, &unpacked, &unpacked.join("app")] {
            for entry in fs::read_dir(path).unwrap().map(|e| e.unwrap()) {
                if entry.file_type().unwrap().is_file() {
                    fs::remove_file(entry.path()).unwrap();
                }
            }
        }
        let emptied = sizes(&dir, &artifact);
        let _ = fs::remove_file(unpacked.join("app/lib.so.1"));
        let without_library = sizes(&dir, &artifact);
        fs::remove_dir_all(&root).unwrap();
        assert_eq!((first, emptied, without_library), (WHOLE, WHOLE, WHOLE));
    }

    /// A server that answers 504 once costs a second try, not the download.
    #[test]
    fn a_passing_server_error_is_tried_again() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/model", listener.local_addr().unwrap());
        // Ends with the test's process if nobody asks a second time.
        std::thread::spawn(move || {
            for reply in [
                "HTTP/1.1 504 Gateway Timeout\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                "HTTP/1.1 200 OK\r\nContent-Length: 5\r\nConnection: close\r\n\r\nmodel",
            ] {
                let (mut stream, _) = listener.accept().unwrap();
                let _ = stream.read(&mut [0; 1024]);
                stream.write_all(reply.as_bytes()).unwrap();
            }
        });
        let to = env::temp_dir().join(format!("rhizo-download-{}", std::process::id()));
        let got = download(&url, &to).map(|()| fs::read(&to).unwrap());
        let _ = fs::remove_file(&to);
        assert_eq!(got, Ok(b"model".to_vec()));
    }
}
