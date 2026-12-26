//! What `rhizo up` looks at on the host before it starts a VM (change
//! `contain-speculation`, design D2): what no kernel inside a VM can see or
//! repair. Findings are warnings, or refusals under `--production`.

use rhizo_core::speculation::{CLEARING, REPORT};
use serde_json::{Value, json};
use std::fs;
use std::io::ErrorKind;
use std::path::Path;

/// One thing the host lacks for tenants that do not trust each other.
#[derive(Debug, PartialEq, Eq)]
pub struct Finding {
    /// A few words, for the line `rhizo up` prints without `--production`.
    pub name: String,
    /// What, and what to do about it.
    pub what: String,
    /// Whether `--production` refuses the host for it.
    pub unfit: bool,
}

/// The host whose `/sys` and `/proc` are under `root`, for a VM whose
/// vCPUs are `pinned` each to a core of its own or not.
pub fn check(root: &Path, pinned: bool) -> Vec<Finding> {
    let mut found = Vec::new();
    let mut unfit = |name: &str, what: String| {
        found.push(Finding {
            name: name.into(),
            what,
            unfit: true,
        });
    };
    let cpu = root.join("sys/devices/system/cpu");
    match vulnerabilities(&cpu.join("vulnerabilities")) {
        Ok(open) => open.into_iter().for_each(|(name, state)| {
            unfit(
                &format!("open to {name}"),
                format!(
                    "the CPU is open to {name} ({state}): update its microcode and the host's \
                     kernel, or use another machine"
                ),
            );
        }),
        Err(e) => unfit(
            "unknown CPU vulnerabilities",
            format!("cannot tell which CPU vulnerabilities are open: {e}"),
        ),
    }
    match read(&cpu.join("smt/active")) {
        Ok(on) if on == "1" && !pinned => unfit(
            "shared hyperthreads",
            "hyperthreads are on and a vCPU may share its core: start with --pin, or turn them \
             off"
            .into(),
        ),
        Ok(_) => {}
        Err(e) => unfit(
            "unknown hyperthreads",
            format!("cannot tell whether hyperthreads are on: {e}"),
        ),
    }
    // A kernel built without page merging or swap has no such file.
    match if_built(&root.join("sys/kernel/mm"), "ksm/run") {
        Ok(Some(run)) if run == "1" => unfit(
            "merged pages",
            "the host merges equal pages (KSM), which other VMs can time and aim bit flips with: \
             write 2 to /sys/kernel/mm/ksm/run"
                .into(),
        ),
        Ok(_) => {}
        Err(e) => unfit(
            "unknown page merging",
            format!("cannot tell whether the host merges equal pages: {e}"),
        ),
    }
    match if_built(&root.join("proc"), "swaps") {
        // Its first line is the header.
        Ok(Some(swaps)) if swaps.lines().count() > 1 => unfit(
            "swap",
            "the host swaps, so cells' memory may reach its disk: turn swap off (swapoff -a)"
                .into(),
        ),
        Ok(_) => {}
        Err(e) => unfit(
            "unknown swap",
            format!("cannot tell whether the host swaps: {e}"),
        ),
    }
    if !root.join("sys/devices/system/edac/mc/mc0").exists() {
        found.push(Finding {
            name: "no ECC memory".into(),
            what: "the host reports no ECC memory: a bit flipped by wear or by a neighbour \
                   (Rowhammer) goes unseen"
                .into(),
            unfit: false,
        });
    }
    found
}

/// The vulnerabilities the kernel's directory `dir` reports as open, with
/// what it says of each, by name.
fn vulnerabilities(dir: &Path) -> Result<Vec<(String, String)>, String> {
    let at = |e: std::io::Error| format!("{}: {e}", dir.display());
    let mut open = Vec::new();
    for entry in fs::read_dir(dir).map_err(at)? {
        let entry = entry.map_err(at)?;
        let state = read(&entry.path())?;
        // "SMT vulnerable", in lower case, is what the check of
        // hyperthreads is for.
        if state.contains("Vulnerable") || state.starts_with("Unknown") {
            open.push((entry.file_name().to_string_lossy().into_owned(), state));
        }
    }
    open.sort();
    Ok(open)
}

fn read(path: &Path) -> Result<String, String> {
    fs::read_to_string(path)
        .map(|s| s.trim().to_string())
        .map_err(|e| format!("{}: {e}", path.display()))
}

/// `name` in `dir`, `None` if the kernel, which has `dir`, was built
/// without what `name` describes.
fn if_built(dir: &Path, name: &str) -> Result<Option<String>, String> {
    let path = dir.join(name);
    match fs::symlink_metadata(&path) {
        Err(e) if e.kind() == ErrorKind::NotFound && dir.is_dir() => Ok(None),
        _ => read(&path).map(Some),
    }
}

/// What `rhizo up` prints of `found`: each finding in full under
/// `--production`; else one line that names them all, as a warning seen at
/// every start is soon not read, and says that `log` has the rest.
pub fn warnings(found: &[Finding], production: bool, log: &Path) -> Vec<String> {
    if production || found.is_empty() {
        return found.iter().map(|f| f.what.clone()).collect();
    }
    let names: Vec<_> = found.iter().map(|f| f.name.as_str()).collect();
    vec![format!(
        "this host does not keep tenants fully apart: {} (in full in {}, or with --production)",
        names.join(", "),
        log.display()
    )]
}

/// The record of the check for the audit log.
pub fn record(found: &[Finding], production: bool) -> Value {
    json!({
        "kind": "host-check",
        "production": production,
        "refused": refuses(found, production),
        "findings": found.iter().map(|f| f.what.as_str()).collect::<Vec<_>>(),
    })
}

/// Whether the VM is not started.
pub fn refuses(found: &[Finding], production: bool) -> bool {
    production && found.iter().any(|f| f.unfit)
}

/// What the kernel said at its start that it does not see, in its words:
/// `boot` is its console before it answered, when no cell existed that could
/// have printed the same.
pub fn unseen(boot: &[u8]) -> Option<String> {
    let boot = String::from_utf8_lossy(boot);
    let mut lines = boot.lines();
    lines.find_map(|l| Some(l.strip_prefix(REPORT)?.trim_end().to_string()))
}

/// What `rhizo up` prints about `unseen`: what one cell could read, and what
/// to do.
pub fn unseen_warnings(unseen: &str) -> Vec<String> {
    let names = unseen.split(';').next().unwrap_or_default();
    let (buffers, predictions): (Vec<_>, Vec<_>) =
        names.split(", ").partition(|name| *name == CLEARING);
    let mut warnings = Vec::new();
    if !predictions.is_empty() {
        warnings.push(format!(
            "not visible to the kernel: {}. A cell may steer what the kernel or another cell \
             does speculatively, and so read memory that is not its own. Give tenants that do \
             not trust each other a VM each, or use another VMM, a newer QEMU (10.2.1 is the one \
             tested) or a CPU model that shows it",
            predictions.join(", ")
        ));
    }
    if !buffers.is_empty() {
        warnings.push(
            "this CPU leaks its internal buffers, and the hypervisor does not show that it can \
             clear them, so the kernel does not: a cell may read what the kernel or another cell \
             left there. Give tenants that do not trust each other a VM each, or start with \
             --clear-buffers, which clears them anyway: nothing here can confirm that it has an \
             effect, and on the AMD CPUs measured each system call takes about 0.2 us longer, a \
             CPython program 7 to 12%"
                .into(),
        );
    }
    warnings
}

/// The record of `unseen` for the audit log.
pub fn unseen_record(unseen: &str, warnings: &[String], production: bool) -> Value {
    json!({
        "kind": "kernel-report",
        "production": production,
        "unseen": unseen,
        "findings": warnings,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    /// A made-up host with nothing to report.
    struct Host(PathBuf);

    impl Host {
        fn new(tag: &str) -> Self {
            let root =
                std::env::temp_dir().join(format!("rhizo-host-{tag}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&root);
            let host = Host(root);
            let cpu = "sys/devices/system/cpu";
            host.write(
                &format!("{cpu}/vulnerabilities/mds"),
                "Mitigation: Clear CPU buffers; SMT vulnerable\n",
            );
            host.write(&format!("{cpu}/vulnerabilities/meltdown"), "Not affected\n");
            host.write(&format!("{cpu}/smt/active"), "0\n");
            host.write("sys/kernel/mm/ksm/run", "0\n");
            host.write("proc/swaps", "Filename Type Size Used Priority\n");
            host.write("sys/devices/system/edac/mc/mc0/ce_count", "0\n");
            host
        }

        fn write(&self, path: &str, text: &str) {
            let path = self.0.join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }

        /// The one finding, which names `what`, and whether it is unfit.
        fn only(&self, what: &str) -> bool {
            let found = check(&self.0, false);
            assert_eq!(found.len(), 1, "{found:?}");
            assert!(found[0].what.contains(what), "{found:?}");
            found[0].unfit
        }
    }

    impl Drop for Host {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn a_clean_host_has_no_findings() {
        let host = Host::new("clean");
        assert_eq!(check(&host.0, false), []);
    }

    #[test]
    fn open_vulnerabilities_are_named() {
        let host = Host::new("open");
        let dir = "sys/devices/system/cpu/vulnerabilities";
        host.write(
            &format!("{dir}/spectre_v2"),
            "Mitigation: Enhanced / Automatic IBRS; BHI: Vulnerable\n",
        );
        assert!(host.only("spectre_v2"));
        host.write(&format!("{dir}/spectre_v2"), "Unknown: No mitigations\n");
        assert!(host.only("spectre_v2"));
    }

    #[test]
    fn hyperthreads_count_unless_pinned() {
        let host = Host::new("smt");
        host.write("sys/devices/system/cpu/smt/active", "1\n");
        assert!(host.only("--pin"));
        assert_eq!(check(&host.0, true), []);
    }

    #[test]
    fn merged_pages_and_swap_are_found() {
        let host = Host::new("ksm");
        host.write("sys/kernel/mm/ksm/run", "1\n");
        assert!(host.only("ksm/run"));
        let host = Host::new("swap");
        host.write(
            "proc/swaps",
            "Filename Type Size Used Priority\n/dev/sda2 partition 1 0 -2\n",
        );
        assert!(host.only("swapoff"));
    }

    #[test]
    fn no_ecc_is_only_a_warning() {
        let host = Host::new("ecc");
        fs::remove_dir_all(host.0.join("sys/devices/system/edac")).unwrap();
        assert!(!host.only("ECC"));
        let found = check(&host.0, false);
        assert!(!refuses(&found, true));
    }

    /// What the kernel was built without is not there; what cannot be read
    /// is unknown.
    #[test]
    fn a_missing_file_is_absent_or_unknown() {
        let host = Host::new("missing");
        fs::remove_dir_all(host.0.join("sys/kernel/mm/ksm")).unwrap();
        fs::remove_file(host.0.join("proc/swaps")).unwrap();
        assert_eq!(check(&host.0, false), []);
        fs::remove_file(host.0.join("sys/devices/system/cpu/smt/active")).unwrap();
        assert!(host.only("smt/active"));
        let nothing = check(Path::new("/nonexistent"), false);
        assert_eq!(nothing.iter().filter(|f| f.unfit).count(), 4, "{nothing:?}");
    }

    #[test]
    fn one_line_names_all_findings_unless_in_production() {
        let host = Host::new("line");
        let log = Path::new("/state/audit");
        assert!(warnings(&check(&host.0, false), false, log).is_empty());
        host.write("sys/kernel/mm/ksm/run", "1\n");
        host.write("sys/devices/system/cpu/smt/active", "1\n");
        let found = check(&host.0, false);
        let line = warnings(&found, false, log);
        assert_eq!(line.len(), 1);
        for part in [
            "shared hyperthreads, merged pages",
            "/state/audit",
            "--production",
        ] {
            assert!(line[0].contains(part), "{line:?}");
        }
        let full: Vec<_> = found.iter().map(|f| f.what.clone()).collect();
        assert_eq!(warnings(&found, true, log), full);
    }

    #[test]
    fn only_production_refuses() {
        let host = Host::new("refuse");
        host.write("sys/kernel/mm/ksm/run", "1\n");
        let found = check(&host.0, false);
        assert!(refuses(&found, true) && !refuses(&found, false));
        assert_eq!(record(&found, true)["refused"], true);
        assert_eq!(record(&found, false)["findings"][0], found[0].what);
    }

    /// The line the kernel prints, from the code that words it.
    fn line(missing: rhizo_core::speculation::Missing) -> String {
        format!("{REPORT}{missing}{}\r\n", missing.remedy())
    }

    #[test]
    fn the_kernels_report_says_what_a_cell_could_read_and_what_to_do() {
        use rhizo_core::speculation::Missing;
        let predictions = Missing {
            separation: true,
            barrier: true,
            ..Missing::default()
        };
        let clearing = Missing {
            clearing: true,
            ..Missing::default()
        };
        let both = Missing {
            clearing: true,
            ..predictions
        };
        for (missing, parts) in [
            (
                predictions,
                &["separate kernel predictions, a predictor barrier"][..],
            ),
            (clearing, &["internal buffers"]),
            (both, &["a predictor barrier. A cell", "internal buffers"]),
        ] {
            let boot = format!("Rhizo\r\n{}rhizo: 2 CPUs\r\n", line(missing));
            let warnings = unseen_warnings(&unseen(boot.as_bytes()).unwrap());
            assert_eq!(warnings.len(), parts.len(), "{warnings:?}");
            for (warning, part) in warnings.iter().zip(parts) {
                assert!(warning.contains(part), "{warning}");
                assert!(warning.contains("a VM each"), "{warning}");
            }
        }
        assert!(unseen_warnings(&predictions.to_string())[0].contains("another VMM"));
        let hidden = &unseen_warnings(&clearing.to_string())[0];
        for part in ["--clear-buffers", "0.2 us longer"] {
            assert!(hidden.contains(part), "{hidden}");
        }
    }

    #[test]
    fn a_kernel_that_misses_nothing_reports_nothing() {
        assert_eq!(unseen(b"Rhizo\r\nrhizo: 2 CPUs\r\n"), None);
        assert_eq!(unseen(format!("cell said {REPORT}x\n").as_bytes()), None);
    }
}
