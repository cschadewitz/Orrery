//! Puts the release version in the program, from the one manifest that has it: the repository's
//! root package.json (docs/RELEASING.md).

fn main() {
    let manifest = concat!(env!("CARGO_MANIFEST_DIR"), "/../../../package.json");
    println!("cargo::rerun-if-changed={manifest}");
    let text = std::fs::read_to_string(manifest).expect("the root package.json");
    let version = text
        .lines()
        .find_map(|line| line.trim().strip_prefix("\"version\": \"")?.split('"').next())
        .expect("a version in the root package.json");
    println!("cargo::rustc-env=ORRERY_VERSION={version}");
}
