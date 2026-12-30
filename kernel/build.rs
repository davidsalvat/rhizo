use std::path::Path;

/// Cells built only when their source is given, or by `xtask` only.
const OPTIONAL: [&str; 7] = [
    "micropython",
    "cpython",
    "cpython-files",
    "dynamic-files",
    "distro-files",
    "packages-files",
    "node-files",
];
/// Cells the control kernel does not know (`rhizo run` names its image when
/// it runs): they read as not built there. `peers` it does, whose `control`
/// step signals it from the host (task 3.2 of `add-signals`).
const NOT_IN_CONTROL: [&str; 24] = [
    "big",
    "cpuview",
    "devices",
    "distro-files",
    "exec",
    "exec_wc",
    "faults",
    "libc_alloc",
    "libc_deep_stack",
    "libc_files",
    "libc_float",
    "libc_hwcap",
    "libc_hello",
    "libc_jit",
    "libc_net",
    "libc_threads",
    "locks",
    "perfcount",
    "replace",
    "rhizo-mod",
    "signals",
    "thread_ends",
    "waits",
    "writes",
];

fn main() {
    let dir = std::env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR is set by cargo");
    let script = match std::env::var("CARGO_CFG_TARGET_ARCH").as_deref() {
        Ok("aarch64") => "linker-aarch64.ld",
        _ => "linker.ld",
    };
    println!("cargo:rustc-link-arg-bins=-T{dir}/{script}");
    println!("cargo:rerun-if-changed=linker.ld");
    println!("cargo:rerun-if-changed=linker-aarch64.ld");
    embed_cells();
}

/// Copies the test cells built by `cargo xtask` (`RHIZO_CELLS_DIR`) next to
/// the build output and generates `cells.rs`: a `static` with one
/// `include_bytes!` per program in `cells/src/bin`, the macro
/// `program!("name")` for it, which no other name compiles with, and a
/// lookup by name for the kernels that get names when they run. A kernel
/// holds the programs its code names. Without `RHIZO_CELLS_DIR` (a plain
/// `cargo clippy`), empty files stand in and spawning them fails with
/// `NotElf`, which the in-kernel tests report.
fn embed_cells() {
    println!("cargo:rerun-if-env-changed=RHIZO_CELLS_DIR");
    // An optional cell that is not built is not watched (cargo would run
    // this script again on every build for a missing file): `xtask` builds
    // it only once its source is given, which these variables say (change
    // `fix-cli-nits`).
    println!("cargo:rerun-if-env-changed=RHIZO_MICROPYTHON_SRC");
    println!("cargo:rerun-if-env-changed=RHIZO_CPYTHON_SRC");
    let manifest = std::env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR is set by cargo");
    // Rust cells (cells/src/bin/*.rs) and C cells (cells/c/*.c).
    let mut names: Vec<String> = Vec::new();
    for (dir, suffix) in [("../cells/src/bin", ".rs"), ("../cells/c", ".c")] {
        let dir = Path::new(&manifest).join(dir);
        println!("cargo:rerun-if-changed={}", dir.display());
        names.extend(
            std::fs::read_dir(&dir)
                .expect("cells directory exists")
                .filter_map(|e| {
                    e.ok()?
                        .file_name()
                        .to_str()?
                        .strip_suffix(suffix)
                        .map(String::from)
                }),
        );
    }
    // MicroPython and CPython (its executable and its files), built by
    // `xtask` only when their source is given (`RHIZO_MICROPYTHON_SRC`,
    // `RHIZO_CPYTHON_SRC`), and the files of the dynamically linked
    // programs; an empty image means "not built".
    names.extend(OPTIONAL.iter().map(|n| n.to_string()));
    names.sort();

    let out_dir = std::env::var("OUT_DIR").expect("OUT_DIR is set by cargo");
    let out = Path::new(&out_dir).join("cells");
    std::fs::create_dir_all(&out).expect("create OUT_DIR/cells");
    let from = std::env::var("RHIZO_CELLS_DIR").ok();
    let (mut statics, mut arms, mut lookup) = (String::new(), String::new(), String::new());
    // The static chat agent (800 KiB) only in the control kernel, which
    // `rhizo chat` starts it in (change `add-cell-modules`).
    let control = std::env::var_os("CARGO_FEATURE_CONTROL").is_some();
    // Node.js (over 100 MiB) only in the kernels built to run it, whose VMs
    // get the memory it needs (change `add-node-workload`).
    let node = std::env::var_os("CARGO_FEATURE_NODE").is_some();
    // The packages' CPython (65 MiB) likewise (change `add-pip-packages`).
    let packages = std::env::var_os("CARGO_FEATURE_PACKAGES").is_some();
    for name in &names {
        let data = match &from {
            Some(_) if control && NOT_IN_CONTROL.contains(&name.as_str()) => Vec::new(),
            Some(_) if name == "chat" && !control => Vec::new(),
            Some(_) if name == "node-files" && !node => Vec::new(),
            Some(_) if name == "packages-files" && !packages => Vec::new(),
            Some(dir) => {
                let path = Path::new(dir).join(name);
                match std::fs::read(&path) {
                    Ok(data) => {
                        println!("cargo:rerun-if-changed={}", path.display());
                        data
                    }
                    Err(_) if OPTIONAL.contains(&name.as_str()) => Vec::new(),
                    Err(e) => panic!("{}: {e}", path.display()),
                }
            }
            None => Vec::new(),
        };
        std::fs::write(out.join(name), data).expect("write embedded cell");
        let id = name.to_uppercase().replace('-', "_");
        statics += &format!(
            "    pub static {id}: &[u8] = include_bytes!(concat!(env!(\"OUT_DIR\"), \"/cells/{name}\"));\n"
        );
        arms += &format!("    ({name:?}) => {{ $crate::cell::programs::{id} }};\n");
        lookup += &format!("        b{name:?} => programs::{id},\n");
    }
    let generated = format!(
        "/// The test cells built by `cargo xtask`: those the code names are\n\
         /// in the kernel (empty: not built).\n\
         #[allow(dead_code, reason = \"each kernel names some\")]\n\
         pub mod programs {{\n{statics}}}\n\n\
         /// The test cell of that name, known at build time.\n\
         #[allow(unused_macros, reason = \"used by benchmarks\")]\n\
         macro_rules! program {{\n{arms}}}\n\
         #[allow(unused_imports, reason = \"used by benchmarks\")]\n\
         pub(crate) use program;\n\n\
         /// The cell named `name`, if any (empty: not built). For names known\n\
         /// when the kernel runs only, as it takes every cell in.\n\
         #[cfg(any(feature = \"ktest\", feature = \"control\"))]\n\
         pub fn find_image(name: &[u8]) -> Option<&'static [u8]> {{\n    \
         Some(match name {{\n{lookup}        _ => return None,\n    }})\n}}\n\n\
         /// The cell named `name`, for in-kernel tests: they run every cell,\n\
         /// many by a name in a table.\n\
         #[cfg(feature = \"ktest\")]\n\
         pub fn test_image(name: &str) -> &'static [u8] {{\n    \
         find_image(name.as_bytes()).unwrap_or_else(|| panic!(\"no test cell named {{name}}\"))\n}}\n"
    );
    std::fs::write(Path::new(&out_dir).join("cells.rs"), generated).expect("write cells.rs");
}
