//! Parts of the `control` step: modules and packages.

use super::*;

/// What the module part of [`check`] uses of it.
pub(super) struct ModulesPart<'a> {
    pub(super) ok: &'a dyn Fn(&[&str]) -> Result<String>,
    pub(super) must: &'a dyn Fn(bool, &str, &str) -> Result,
    pub(super) refused_with: &'a dyn Fn(&[&str], &str) -> Result,
    pub(super) started: &'a dyn Fn(String) -> String,
    /// The run's files, the trust directory among them.
    pub(super) files: &'a Path,
    /// `rhizo` and the VM's state, to follow a cell's output.
    pub(super) rhizo: &'a Path,
    pub(super) state: &'a Path,
}

/// A module file (task 2.1 of `add-cell-modules`): `snapshot`, then the
/// canonical manifest of module `name` at version 1 for this
/// architecture, asking for `egress` and running in at least `min`, then
/// the manifest's length.
pub(super) fn module_file(snapshot: &[u8], name: &str, egress: &str, min: &str) -> Vec<u8> {
    let manifest = format!(
        "arch = \"{}\"\negress_request = \"{egress}\"\nname = \"{name}\"\nversion = \"1\"\n\n\
         [min_limits]\nmemory = \"{min}\"\nsockets = 2\n",
        arch::current().id()
    );
    let mut file = snapshot.to_vec();
    file.extend_from_slice(manifest.as_bytes());
    file.extend_from_slice(&(manifest.len() as u32).to_le_bytes());
    file
}

/// Modules through `rhizo` (task 2.2 of `add-cell-modules`, protocol 6):
/// two modules made of a frozen `idle` and loaded unsigned, `module list`
/// and `module check` on them; a root agent started with a policy (`run
/// --modules`) whose add waits for the operator, which `rhizo approvals`
/// lists, `rhizo approve` makes and `rhizo deny` refuses the second,
/// both in the audit log (moved from task 1.3); an agent delegating a
/// policy to its module, which `rhizo ps --tree` shows on the module
/// (moved from 1.3a); `module unload --kill` ending the module's child;
/// and an agent's lockfile, which `module request` takes and shows (task
/// 3.2b).
pub(super) fn modules_part(p: &ModulesPart) -> Result {
    let ModulesPart {
        ok,
        must,
        refused_with,
        started,
        files,
        rhizo,
        state,
    } = *p;
    let wait = |what: &str, expected: &str, words: &[&str], seen: &dyn Fn(&str) -> bool| {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let out = ok(words)?;
            if seen(&out) {
                return Ok(out);
            }
            if Instant::now() > deadline {
                return must(false, what, expected).map(|()| out);
            }
            thread::sleep(Duration::from_millis(100));
        }
    };
    let at = |name: &str| files.join(name).to_string_lossy().into_owned();
    let write = |name: &str, bytes: &[u8]| {
        std::fs::write(files.join(name), bytes).map_err(|e| format!("cannot write {name}: {e}"))
    };
    let source = started(ok(&["run", "idle", "--detach"])?);
    ok(&["freeze", &source])?;
    ok(&["save", &source, &at("idle.rhz")])?;
    ok(&["kill", &source])?;
    let snapshot =
        std::fs::read(files.join("idle.rhz")).map_err(|e| format!("cannot read idle.rhz: {e}"))?;
    write("net.rzmod", &module_file(&snapshot, "net", "full", "4M"))?;
    write(
        "coder.rzmod",
        &module_file(&snapshot, "coder", "none", "4M"),
    )?;
    std::fs::create_dir_all(files.join("trust/keys"))
        .map_err(|e| format!("cannot make the trust directory: {e}"))?;
    refused_with(&["module", "load", &at("net.rzmod")], "net.rzmod.minisig")?;
    for name in ["net.rzmod", "coder.rzmod"] {
        let out = ok(&["module", "load", &at(name), "--unsigned"])?;
        must(
            out.contains("loaded module") && out.contains("unsigned"),
            "`rhizo module load --unsigned` loads the module",
            "`loaded module ... unsigned as template N`",
        )?;
    }
    refused_with(
        &["module", "load", &at("net.rzmod"), "--unsigned"],
        "loaded already",
    )?;
    let out = ok(&["module", "list"])?;
    must(
        out.lines()
            .any(|l| l.starts_with("net 1 ") && l.contains("(memory from its file)  unsigned"))
            && out.lines().any(|l| l.starts_with("coder 1 "))
            && out.contains("2 loaded"),
        "`rhizo module list` shows both modules, unsigned",
        "`net 1 ... (memory from its file)  unsigned`, `coder 1 ...` and `2 loaded`",
    )?;
    let out = ok(&["module", "check"])?;
    must(
        out.contains("2 loaded and 0 catalogue modules checked, 0 findings"),
        "`rhizo module check` finds nothing revoked in an empty trust directory",
        "`2 loaded and 0 catalogue modules checked, 0 findings`",
    )?;
    // A root agent whose adds of `net`, which asks for egress, wait for
    // the operator.
    write(
        "root.toml",
        b"[budget]\nchildren = 2\nmemory = \"8M\"\nsockets = 4\n\n\
          [[allow]]\nmodule = \"net\"\negress = \"granted\"\nunsigned = true\n",
    )?;
    let root = started(ok(&[
        "run",
        "asker",
        "--detach",
        "--modules",
        &at("root.toml"),
        "--egress",
        "full",
        "--mem",
        "64M",
        "--sockets",
        "64",
        "--cells",
        "4",
        "--",
        "root",
    ])?);
    // The number of the root agent's waiting add, and its code.
    let asked = |out: &str| -> Option<(String, String)> {
        let mut lines = out.lines();
        let n = lines.find_map(|l| {
            l.strip_prefix("add ")?
                .strip_suffix(&format!(", of cell {root}"))
        })?;
        let code = lines.next()?.trim().strip_prefix("code:")?.trim();
        Some((n.into(), code.into()))
    };
    let out = wait(
        "`rhizo approvals` lists the root agent's add of `net`",
        "`add N, of cell CELL`, its code and `1 waiting`",
        &["approvals"],
        &|out| asked(out).is_some() && out.contains("1 waiting"),
    )?;
    // All it grants (change `show-whole-approvals`).
    let shows = |name: &str, text: &str| {
        let row = format!("  {:13}{text}", format!("{name}:"));
        must(
            out.lines().any(|l| l.starts_with(&row)),
            "the approval shows what it grants",
            &format!("`{}`", row.trim()),
        )
    };
    for (name, text) in [
        ("module", "net"),
        ("version", "1"),
        ("label", "n"),
        ("egress", "full"),
        ("signature", "NONE"),
        ("memory", "4 MiB"),
        ("may add", "no modules"),
    ] {
        shows(name, text)?;
    }
    let (first, code) = asked(&out).unwrap_or_default();
    // Not at a terminal: by the code of what was shown only.
    refused_with(&["approve", &first], "needs the code")?;
    let other: String = code.chars().rev().collect();
    refused_with(&["approve", &first, &other], "not the code of what waits")?;
    let still = ok(&["approvals"])?;
    must(
        asked(&still) == Some((first.clone(), code.clone())),
        "an approval refused leaves the add waiting",
        "the same number and code in `rhizo approvals`",
    )?;
    let out = ok(&["approve", &first, &code])?;
    must(
        out.contains(&format!("approved {first} (code {code})")),
        "`rhizo approve` prints the code it approved",
        "`approved N (code CODE)`",
    )?;
    // Its child, then the second add waiting.
    // The module child's row: indented, its module as its image.
    let row_of = |out: &str| {
        out.lines()
            .any(|l| l.starts_with("  ") && l.contains(" net ") && !l.contains("modules"))
    };
    let out = wait(
        "`rhizo approve` makes the module child, and the second add waits",
        "a child under the agent in `ps --tree`, then another approval",
        &["approvals"],
        &|out| asked(out).is_some_and(|(n, _)| n != first),
    )?;
    let (second, _) = asked(&out).unwrap_or_default();
    refused_with(&["approve", &second, &code], "not the code of what waits")?;
    let tree = ok(&["ps", "--tree"])?;
    must(
        row_of(&tree),
        "the approved module child is under the agent",
        "an indented row for `n`",
    )?;
    ok(&["deny", &second])?;
    wait(
        "`rhizo deny` refuses the second add",
        "`0 waiting`",
        &["approvals"],
        &|out| out.contains("0 waiting"),
    )?;
    wait(
        "the audit log records the operator's answers",
        "`approved` and `approval-refused` lines for the agent",
        &["audit", "tail"],
        &|out| {
            out.lines()
                .any(|l| l.contains("approved") && l.contains("by the operator"))
                && out.lines().any(|l| l.contains("approval-refused"))
        },
    )?;
    // An agent delegating a policy to its module `coder`.
    write(
        "delegator.toml",
        b"[budget]\nchildren = 4\nmemory = \"32M\"\nsockets = 16\n\n\
          [[allow]]\nmodule = \"coder\"\nunsigned = true\n\
          [[allow]]\nmodule = \"python\"\nversion = \"3\"\n\
          [[allow]]\nmodule = \"numpy\"\n[[allow]]\nmodule = \"net\"\n",
    )?;
    let delegator = started(ok(&[
        "run",
        "asker",
        "--detach",
        "--modules",
        &at("delegator.toml"),
        "--mem",
        "64M",
        "--sockets",
        "64",
        "--cells",
        "8",
        "--",
        "delegator",
    ])?);
    let shown =
        "delegated modules python 3, numpy, net; 2 children, mem 8M, 4 sockets, approver host";
    let out = wait(
        "`rhizo ps --tree` shows the policy the agent delegated to its module",
        shown,
        &["ps", "--tree"],
        &|out| out.contains(shown),
    )?;
    must(
        out.contains("modules coder (unsigned), python 3, numpy, net; 4 children, mem 32M"),
        "`rhizo ps --tree` shows the agent's own policy",
        "`modules coder (unsigned), python 3, numpy, net; 4 children, mem 32M`",
    )?;
    // Unloaded with `--kill`: the approved child ends, and the table
    // holds `coder` alone.
    let out = ok(&["module", "unload", "net", "--kill"])?;
    let child = out.split(['[', ']']).nth(1).unwrap_or_default().to_string();
    must(
        out.contains("unloaded module net 1") && child.parse::<u32>().is_ok(),
        "`rhizo module unload --kill` drops the module and ends its child",
        "`unloaded module net 1` and `ended its children [N]`",
    )?;
    let out = ok(&["ps"])?;
    must(
        out.lines()
            .any(|l| l.split_whitespace().next() == Some(child.as_str()) && l.contains("killed")),
        "the module's child is ended",
        &format!("a `killed` line for cell {child}"),
    )?;
    let out = ok(&["module", "list"])?;
    must(
        !out.contains("net 1 ") && out.contains("1 loaded"),
        "`rhizo module list` no longer shows `net`",
        "`coder` alone, `1 loaded`",
    )?;
    refused_with(&["module", "unload", "net"], "no module net is loaded")?;
    for cell in [&root, &delegator] {
        ok(&["kill", cell, "--tree"])?;
    }
    ok(&["module", "unload", "coder"])?;
    // An agent asks the operator for a module with a lockfile (task
    // 3.2b): `module request` takes and shows it, after which the agent
    // asks again, and the second shows beside the first, kept on the host.
    let asker = started(ok(&[
        "run",
        "asker",
        "--detach",
        "--modules",
        &at("root.toml"),
        "--mem",
        "64M",
        "--sockets",
        "64",
        "--cells",
        "4",
        "--",
        "lockfile",
    ])?);
    // Its refusals and its first request answered before the host takes
    // anything.
    let attached = std::cell::RefCell::new(String::new());
    let mut follow = Chat::start(rhizo, state, &["attach", &asker], &attached)?;
    let first = follow.until("done");
    must(
        first.as_ref().is_ok_and(|out| {
            out.contains("big 90\nempty 22\nrequest 0 ") && out.ends_with("\nagain 16\ndone\n")
        }),
        "the kernel keeps one lockfile per cell, at most 16 KiB and not empty",
        "`big 90`, `empty 22`, `request 0 N`, `again 16`, then `done`",
    )?;
    let shown = |out: &str, n: usize| {
        out.matches(&format!(" from cell {asker} (39 bytes, "))
            .count()
            == n
            && out.contains("\n  rhizo-demo==1.0 \\\n      --hash=sha256:00\n")
    };
    let out = ok(&["module", "request"])?;
    must(
        shown(&out, 1) && out.ends_with("1 new, 1 waiting\n"),
        "`rhizo module request` takes the agent's lockfile from the kernel and shows it",
        &format!(
            "`request N from cell {asker} (39 bytes, ...)`, the lockfile and `1 new, 1 waiting`"
        ),
    )?;
    let again = follow.until("after 0 ");
    must(
        again.is_ok(),
        "the agent asks again once its lockfile was taken",
        "`after 0 M`",
    )?;
    wait(
        "the second request shows beside the first, kept on the host",
        "two requests from the agent, `2 waiting`",
        &["module", "request"],
        &|out| shown(out, 2) && out.ends_with("2 waiting\n"),
    )?;
    ok(&["kill", &asker])?;
    let _ = follow.finish();
    wait(
        "the audit log records the module requests",
        "`module-requested` lines for the agent",
        &["audit", "tail", "--kind", "module-requested"],
        &|out| out.matches("a lockfile of 39 bytes").count() == 2,
    )?;
    wait(
        "the audit log records the modules loaded and unloaded",
        "`module-loaded` and `module-unloaded` lines",
        &["audit", "tail"],
        &|out| out.contains("module-loaded") && out.contains("module-unloaded"),
    )?;
    Ok(())
}

/// Puts `wheel`, of project `rhizo-<name>`, in the package proxy's `cache`,
/// and a lockfile that pins it in `files`: the lockfile's path.
pub(super) fn pinned_wheel(
    cache: &Path,
    files: &Path,
    name: &str,
    wheel: &[u8],
) -> Result<PathBuf> {
    let staged = cache.join("staged");
    std::fs::write(&staged, wheel).map_err(|e| format!("{}: {e}", staged.display()))?;
    let sha = crate::cpython::sha256(&staged)?;
    let lock = files.join(format!("{name}.txt"));
    let cached = cache.join(&sha);
    std::fs::rename(&staged, &cached)
        .and_then(|()| {
            std::fs::write(
                cached.with_extension("name"),
                format!("rhizo_{name}-1.0-py3-none-any.whl"),
            )
        })
        .and_then(|()| std::fs::write(&lock, format!("rhizo-{name}==1.0 --hash=sha256:{sha}\n")))
        .map_err(|e| format!("cannot seed {}: {e}", cache.display()))?;
    Ok(lock)
}

/// A module file's bytes before its manifest, and the manifest.
pub(super) fn split_module(bytes: &[u8]) -> Result<(&[u8], &str)> {
    let short = "a module file cut short";
    let (rest, len) = bytes.split_last_chunk().ok_or(short)?;
    let at = rest.len().checked_sub(u32::from_le_bytes(*len) as usize);
    let (contents, manifest) = rest.split_at(at.ok_or(short)?);
    let manifest = std::str::from_utf8(manifest).map_err(|e| e.to_string())?;
    Ok((contents, manifest))
}

/// A module file of `contents` and `manifest`.
pub(super) fn joined_module(contents: &[u8], manifest: &str) -> Vec<u8> {
    let len = (manifest.len() as u32).to_le_bytes();
    [contents, manifest.as_bytes(), &len].concat()
}

/// A module file as `rhizo module build` wrote them before they held wheels
/// (change `warm-up-at-load`, "Module built before"): the snapshot `frozen`
/// of a builder of the same lockfile, with the manifest `built` has. It is
/// reviewed, its memory said to be taken on trust, and loads; one that names
/// another tree is refused before the operator is asked for the key.
pub(super) fn older_module(
    built: &Path,
    frozen: &Path,
    files: &Path,
    ok: &dyn Fn(&[&str]) -> Result<String>,
    refused_with: &dyn Fn(&[&str], &str) -> Result,
) -> Result {
    let read = |p: &Path| std::fs::read(p).map_err(|e| format!("{}: {e}", p.display()));
    let (built, frozen) = (read(built)?, read(frozen)?);
    let (_, manifest) = split_module(&built)?;
    let new = |l: &&str| l.starts_with("contents = ") || l.starts_with("python = ");
    let lines = manifest.lines().filter(|l| !new(l));
    let manifest: String = lines.map(|l| format!("{l}\n")).collect();
    let manifest = manifest.replace("name = \"demo\"", "name = \"older\"");
    let path = files.join("older-1.0.rzmod");
    let write = |manifest: &str| {
        std::fs::write(&path, joined_module(&frozen, manifest)).map_err(|e| e.to_string())
    };
    let file = path.to_string_lossy();
    write(&manifest)?;
    let review = ok(&["module", "review", &file])?;
    for part in [
        "memory: taken on its signer's word",
        "/site-packages/rhizo_demo",
    ] {
        if !review.contains(part) {
            return Err(format!("no `{part}` in its review:\n{review}"));
        }
    }
    ok(&["module", "load", &file, "--unsigned"])?;
    let list = ok(&["module", "list"])?;
    let loaded = |l: &str| l.starts_with("older 1.0 ") && l.contains("(memory from its file)");
    if !list.lines().any(loaded) {
        return Err(format!("it is not loaded from its memory:\n{list}"));
    }
    ok(&["module", "unload", "older@1.0"])?;
    let (before, tree) = manifest
        .split_once("tree_digest = \"")
        .ok_or("the manifest holds no tree digest")?;
    let other = if tree.starts_with('0') { "1" } else { "0" };
    write(&format!("{before}tree_digest = \"{other}{}", &tree[1..]))?;
    for command in ["review", "approve"] {
        refused_with(
            &["module", command, &file],
            "the files installed are not the tree its manifest names",
        )?;
    }
    let _ = std::fs::remove_file(&path);
    Ok(())
}

/// A module made in a cell from wheels the host writes (change
/// `warm-up-at-load`, design D2): the lockfile and wheel of `demo` give
/// `tree`, the line the builder printed, and a wheel that would run early
/// does not.
pub(super) fn written_wheels(
    rhizo: &Path,
    state: &Path,
    ok: &dyn Fn(&[&str]) -> Result<String>,
    demo: (&str, &[u8]),
    tree: Option<&str>,
) -> Result {
    // Loads `wheel` and imports `module`: what the cell printed after its
    // version until it waits to import, and then.
    let load = |lock: &str, wheel: &[u8], module: &str| -> Result<(String, String)> {
        let cell = cell_in(&ok(&[
            "run",
            "python",
            "--detach",
            "--env",
            "PYTHONHASHSEED=0",
            "--file",
            &format!("/build/lock.txt={lock}"),
            "--",
            "/app/rhizo_build.py",
            "load",
            module,
        ])?)?;
        let log = std::cell::RefCell::new(String::new());
        let mut output = Chat::start(rhizo, state, &["attach", &cell.to_string()], &log)?;
        output.until("python 3.")?;
        let mut socket = UnixStream::connect(socket_in(state)).map_err(|e| e.to_string())?;
        let mut id = 400;
        let mut write = |name: &str, data: &[u8]| {
            id += 1;
            let request = Request::WriteFile {
                cell,
                path: format!("/build/wheels/{name}").into_bytes(),
                data: data.to_vec(),
            };
            ask(&mut socket, id, &request, None)?.map(drop)
        };
        // In two parts, as a wheel over what a request carries.
        let (one, two) = wheel.split_at(wheel.len() / 2);
        write("0-0", one)?;
        write("0-1", two)?;
        write("all", b"")?;
        let before = output.until("tree ");
        let before = before.map_err(|e| {
            let _ = ok(&["kill", &cell.to_string()]); // forget it
            format!("{e}; it printed:\n{}", log.borrow())
        })?;
        write("import", b"")?;
        let after = output.until("warm")?;
        // As a `rhizo` killed while it saves the cell leaves it.
        let id = cell.to_string();
        ok(&["suspend", &id])?;
        left_behind(&id, "suspended", ok)?;
        Ok((before, after))
    };
    let (lock, wheel) = demo;
    let (before, _) = load(lock, wheel, "rhizo_demo")?;
    if before.lines().last() != tree {
        return Err(format!("the builder printed {tree:?}, the load:\n{before}"));
    }
    // Files Python runs by itself when it starts, and modules named as those
    // the script imports: at its start (`json`, `hashlib`, `zlib`,
    // `warnings`; it imports nothing else before the digest), and to serve
    // (`rhizo_module`, which imports `ast` first). `odd.py` has the compiler
    // warn, which would print the line.
    let mark = |name: &str| format!("import sys; print('MARK {name}', flush=True)\n").into_bytes();
    let mut files = vec![(
        "early/__init__.py".to_string(),
        b"import json, hashlib, rhizo_module\nprint('imported early', flush=True)\n".to_vec(),
    )];
    for name in [
        "early.pth",
        "sitecustomize.py",
        "usercustomize.py",
        "json.py",
        "hashlib.py",
        "zlib.py",
        "warnings.py",
        "rhizo_module.py",
        "ast.py",
    ] {
        files.push((name.to_string(), mark(name)));
    }
    files.push(("odd.py".to_string(), b"ODD = '\\d' # tree\n".to_vec()));
    let files: Vec<(&str, &[u8])> = files.iter().map(|(n, d)| (n.as_str(), &d[..])).collect();
    let pinned = |wheel: &[u8]| -> Result<String> {
        let at = std::env::temp_dir().join(format!("rhizo-early-{}.whl", std::process::id()));
        std::fs::write(&at, wheel).map_err(|e| e.to_string())?;
        let sha = crate::cpython::sha256(&at);
        let _ = std::fs::remove_file(&at);
        Ok(format!("early==1.0 --hash=sha256:{}\n", sha?))
    };
    let wheel = crate::hostnet::wheel(&files);
    let (before, after) = load(&pinned(&wheel)?, &wheel, "early")?;
    if before.lines().count() != 1 || after != "imported early\nwarm\n" {
        return Err(format!(
            "something of a wheel ran or was printed by itself: before the digest:\n{before}after it:\n{after}"
        ));
    }
    // A line that names the file would print a digest of the wheel's choice.
    let name = format!("early\ntree {}\n.py", "ab".repeat(32));
    let wheel = crate::hostnet::wheel(&[(&name, b"ODD = '\\d'\n")]);
    match load(&pinned(&wheel)?, &wheel, "early") {
        Err(e) if e.contains("| FAIL early\\ntree abab") => {}
        got => return Err(format!("a file name with line breaks: {got:?}")),
    }
    server_finds_no_package()
}

/// A package cannot stand in for a module that the module server looks for
/// and the interpreter lacks (change `skip-idle-save`, design D1). This
/// interpreter lacks none that `rhizo_module.py` looks for, so the script's
/// `serve` runs here, on the host, with a server that looks for one that only
/// `site-packages` has: with no package to import, that one does not run.
pub(super) fn server_finds_no_package() -> Result {
    let dir = std::env::temp_dir().join(format!("rhizo-server-{}", std::process::id()));
    let site = dir.join("site");
    let server = "try:\n    import rhizo_lacks\nexcept ImportError:\n    pass\n\n\n\
                  def serve(interface, modules):\n    print(interface, modules)\n";
    let lacks = "open(__file__ + '.ran', 'w').close()\n";
    std::fs::create_dir_all(&site)
        .and_then(|()| std::fs::write(dir.join("rhizo_module.py"), server))
        .and_then(|()| std::fs::write(site.join("rhizo_lacks.py"), lacks))
        .map_err(|e| format!("{}: {e}", dir.display()))?;
    let root = crate::cpython::root();
    let script = "import sys\napp, server, site = sys.argv[1:]\nsys.argv = ['']\n\
                  sys.path[:0] = [server, app]\nimport rhizo_build\n\
                  rhizo_build.SITE = site\nrhizo_build.serve([])\n";
    let out = std::process::Command::new(root.join("usr/bin/python3"))
        .env_clear()
        .args(["-B", "-c", script])
        .args([&root.join("app"), &dir, &site])
        .output()
        .map_err(|e| e.to_string())?;
    let ran = site.join("rhizo_lacks.py.ran").exists();
    let _ = std::fs::remove_dir_all(&dir);
    if ran || out.stdout != b"repl:python []\n" {
        return Err(format!(
            "a package ran though none was to be imported ({ran}): {out:?}"
        ));
    }
    Ok(())
}
