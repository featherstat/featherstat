// The duckdb crate links against a prebuilt libduckdb it downloads into
// target/duckdb-download/<target>/<version>/. The binary needs an rpath to
// find it at run time: next to the executable (deployments ship the library
// alongside the binary, or in ./lib) and the download directory (dev builds).
use std::path::PathBuf;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    // for `featherstat --version`
    println!("cargo:rustc-env=FEATHERSTAT_TARGET={}", std::env::var("TARGET").unwrap_or_default());
    let os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let origin = if os == "macos" { "@executable_path" } else { "$ORIGIN" };
    println!("cargo:rustc-link-arg=-Wl,-rpath,{origin}");
    println!("cargo:rustc-link-arg=-Wl,-rpath,{origin}/lib");

    if let Ok(dir) = std::env::var("DUCKDB_LIB_DIR") {
        println!("cargo:rustc-link-arg=-Wl,-rpath,{dir}");
        return;
    }
    let root = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap()).join("target/duckdb-download");
    let Ok(targets) = std::fs::read_dir(&root) else { return };
    for t in targets.flatten() {
        let Ok(versions) = std::fs::read_dir(t.path()) else { continue };
        for v in versions.flatten() {
            let p = v.path();
            if p.join("libduckdb.dylib").exists() || p.join("libduckdb.so").exists() {
                println!("cargo:rustc-link-arg=-Wl,-rpath,{}", p.display());
            }
        }
    }
}
