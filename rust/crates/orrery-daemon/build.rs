//! Puts two things of the repository in the program: the release version, from the one manifest that
//! has it, the root package.json (docs/RELEASING.md), and the dashboard's web bundle, if it was built
//! (src/web_bundle.rs).

use std::fs;
use std::path::Path;

fn main() {
    let root = concat!(env!("CARGO_MANIFEST_DIR"), "/../../..");
    let manifest = format!("{root}/package.json");
    println!("cargo::rerun-if-changed={manifest}");
    let text = fs::read_to_string(manifest).expect("the root package.json");
    let version = text
        .lines()
        .find_map(|line| line.trim().strip_prefix("\"version\": \"")?.split('"').next())
        .expect("a version in the root package.json");
    println!("cargo::rustc-env=ORRERY_VERSION={version}");

    let built = format!("{root}/packages/dashboard/dist/embedded.js");
    let module = fs::read_to_string(&built).unwrap_or_default();
    if !module.is_empty() {
        // Named only when it is there, because Cargo compiles the crate every time while a file named here
        // is missing. A page that is first built later is not noticed: a release builds the page first, and
        // in a checkout the daemon reads the built page itself.
        println!("cargo::rerun-if-changed={built}");
    }
    let out = std::env::var_os("OUT_DIR").expect("Cargo sets OUT_DIR");
    fs::write(Path::new(&out).join("dashboard-embedded.js"), module).expect("OUT_DIR can be written");
}
