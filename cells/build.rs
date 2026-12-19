fn main() {
    // Static executables with no runtime dependencies: entry `_start`, no
    // PIE, segments page-aligned so every page has one set of permissions.
    for arg in [
        "-e_start",
        "-static",
        "--no-pie",
        "-zseparate-loadable-segments",
        "-zmax-page-size=4096",
        "--strip-all",
    ] {
        println!("cargo:rustc-link-arg-bins={arg}");
    }
    // The `wasm` cell's module, assembled from its text (change
    // `add-wasm-cell`).
    println!("cargo:rerun-if-changed=wasm/tool.wat");
    let wasm = wat::parse_file("wasm/tool.wat").unwrap_or_else(|e| panic!("wasm/tool.wat: {e}"));
    let out = std::env::var("OUT_DIR").expect("OUT_DIR is set by cargo");
    std::fs::write(std::path::Path::new(&out).join("tool.wasm"), wasm).expect("write tool.wasm");
}
