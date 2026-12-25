//! `cargo xtask map <init|check|left|drift|set>`: which TypeScript file is ported where, and whether
//! it has changed since. `cargo xtask layers`: whether the crates depend on each other in the
//! order of port-map/layers.txt. See rust/PORTING.md.
#![allow(clippy::disallowed_methods)]

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

const PACKAGES: &[&str] = &[
    "core",
    "protocol",
    "store",
    "agents",
    "engine",
    "daemon",
    "integrations",
    "cli",
    "testing",
];
const SOURCE_STATES: &[&str] = &["todo", "stub", "ported", "sidecar", "not-needed"];
const TEST_STATES: &[&str] = &["todo", "ported", "covered", "not-needed"];

#[derive(Default, Serialize, Deserialize)]
struct Map {
    #[serde(default)]
    source: Vec<Entry>,
    #[serde(default)]
    test: Vec<Entry>,
}

/// One TypeScript file. `blob` is its git blob id at the moment `state` was last set.
#[derive(Clone, Serialize, Deserialize)]
struct Entry {
    ts: String,
    state: String,
    blob: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    rust: Vec<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    note: String,
}

struct Tree {
    root: PathBuf,
    owners: Vec<(String, String)>,
    /// Every TypeScript file of the mapped packages, with its current blob id.
    files: BTreeMap<String, String>,
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let words: Vec<&str> = args.iter().map(String::as_str).collect();
    let outcome = match words.as_slice() {
        ["map", "init"] => init(),
        ["map", "check"] => check(),
        ["map", "left", piece] => show_left(piece),
        ["map", "drift"] => drift(),
        ["map", "set", state, ts, rest @ ..] => set(state, ts, rest),
        ["layers"] => layers(),
        _ => Err(
            "usage: cargo xtask layers | map init | check | left <PIECE> | drift | set <state> <ts file> [<rust file>...] [--note text]"
                .to_owned(),
        ),
    };
    match outcome {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::FAILURE,
        Err(message) => {
            eprintln!("xtask: {message}");
            ExitCode::from(2)
        }
    }
}

/// Every dependency of a crate on another of ours points at a crate above it in layers.txt.
fn layers() -> Result<bool, String> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().ok_or("no workspace")?;
    let read = |path: PathBuf| std::fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()));
    let listed = read(root.join("port-map/layers.txt"))?;
    let order: Vec<&str> = listed
        .lines()
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .collect();
    let mut problems = Vec::new();
    for entry in std::fs::read_dir(root.join("crates")).map_err(|e| e.to_string())? {
        let entry = entry.map_err(|e| e.to_string())?;
        let name = entry.file_name().to_string_lossy().into_owned();
        let Some(own) = order.iter().position(|c| *c == name) else {
            if name != "orrery-testkit" && name != "orrery-vectors" {
                problems.push(format!("{name} is not in layers.txt"));
            }
            continue;
        };
        let manifest: toml::Table =
            toml::from_str(&read(entry.path().join("Cargo.toml"))?).map_err(|e| format!("{name}: {e}"))?;
        let plain = manifest.get("dependencies").and_then(|d| d.as_table());
        let by_target = manifest
            .get("target")
            .and_then(|t| t.as_table())
            .into_iter()
            .flat_map(|t| t.values());
        let by_target = by_target.filter_map(|t| t.get("dependencies")?.as_table());
        for used in plain
            .into_iter()
            .chain(by_target)
            .flat_map(|d| d.keys())
            .filter(|d| d.starts_with("orrery-"))
        {
            match order.iter().position(|c| c == used) {
                Some(at) if at < own => {}
                Some(_) => problems.push(format!(
                    "{name} may not depend on {used}: it is not above it in layers.txt"
                )),
                None => problems.push(format!("{name} may use {used} in tests only")),
            }
        }
    }
    problems.sort();
    for p in &problems {
        eprintln!("{p}");
    }
    Ok(problems.is_empty())
}

fn is_test(path: &str) -> bool {
    path.contains("/test/") || path.ends_with(".test.ts")
}

fn load() -> Result<Tree, String> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .map_err(|e| e.to_string())?;
    let owners = std::fs::read_to_string(root.join("rust/port-map/owners.txt")).map_err(|e| e.to_string())?;
    let owners = owners
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .map(|l| {
            let mut words = l.split_whitespace();
            match (words.next(), words.next(), words.next()) {
                (Some(glob), Some(piece), None) => Ok((glob.to_owned(), piece.to_owned())),
                _ => Err(format!("owners.txt: cannot read '{l}'")),
            }
        })
        .collect::<Result<Vec<_>, _>>()?;
    let out = Command::new("git")
        .args(["ls-files", "-s", "--", "packages"])
        .current_dir(&root)
        .output()
        .map_err(|e| e.to_string())?;
    if !out.status.success() {
        return Err("git ls-files failed".to_owned());
    }
    let mut files = BTreeMap::new();
    for line in String::from_utf8_lossy(&out.stdout).lines() {
        // `<mode> <blob> <stage>\t<path>`
        let Some((meta, path)) = line.split_once('\t') else {
            continue;
        };
        let mut segments = path.split('/');
        let package = segments.nth(1).unwrap_or_default();
        let area = segments.next().unwrap_or_default();
        if PACKAGES.contains(&package) && (area == "src" || area == "test") && path.ends_with(".ts") {
            files.insert(path.to_owned(), meta.split(' ').nth(1).unwrap_or_default().to_owned());
        }
    }
    Ok(Tree { root, owners, files })
}

/// `*` matches within a path segment, `**` across them.
fn glob(pattern: &[u8], text: &[u8]) -> bool {
    match pattern {
        [] => text.is_empty(),
        [b'*', b'*', rest @ ..] => (0..=text.len()).any(|i| glob(rest, &text[i..])),
        [b'*', rest @ ..] => {
            let end = text.iter().position(|c| *c == b'/').unwrap_or(text.len());
            (0..=end).any(|i| glob(rest, &text[i..]))
        }
        [c, rest @ ..] => text.first() == Some(c) && glob(rest, &text[1..]),
    }
}

impl Tree {
    fn owner(&self, path: &str) -> Option<&str> {
        self.owners
            .iter()
            .find(|(g, _)| glob(g.as_bytes(), path.as_bytes()))
            .map(|(_, p)| p.as_str())
    }
    fn pieces(&self) -> BTreeSet<&str> {
        self.owners
            .iter()
            .map(|(_, p)| p.as_str())
            .filter(|p| *p != "NONE")
            .collect()
    }
    /// A Rust file by its path from the root, which may be given from `rust/` too.
    fn rust_file(&self, given: &str) -> Result<String, String> {
        [given.to_owned(), format!("rust/{given}")]
            .into_iter()
            .find(|f| self.root.join(f).exists())
            .ok_or_else(|| format!("{given} does not exist"))
    }
    /// The files of which the daemon reaches nothing, so that nobody has to port them.
    fn unreached(&self) -> Result<BTreeSet<String>, String> {
        let text = std::fs::read_to_string(self.root.join("rust/port-map/unreached.txt")).map_err(|e| e.to_string())?;
        let whole = text
            .lines()
            .filter(|l| l.starts_with("packages/") && l.contains("(all"));
        Ok(whole
            .filter_map(|l| l.split_whitespace().next())
            .map(str::to_owned)
            .collect())
    }
    fn map_file(&self, piece: &str) -> PathBuf {
        self.root.join(format!("rust/port-map/{}.toml", piece.to_lowercase()))
    }
    fn read(&self, piece: &str) -> Result<Map, String> {
        match std::fs::read_to_string(self.map_file(piece)) {
            Ok(text) => toml::from_str(&text).map_err(|e| format!("{piece}: {e}")),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Map::default()),
            Err(e) => Err(format!("{piece}: {e}")),
        }
    }
    fn write(&self, piece: &str, mut map: Map) -> Result<(), String> {
        map.source.sort_by(|a, b| a.ts.cmp(&b.ts));
        map.test.sort_by(|a, b| a.ts.cmp(&b.ts));
        let text = toml::to_string(&map).map_err(|e| e.to_string())?;
        std::fs::write(self.map_file(piece), text).map_err(|e| e.to_string())
    }
}

/// Add an entry for every owned file that has none. An entry follows its file to a new owner.
fn init() -> Result<bool, String> {
    let tree = load()?;
    let mut known: BTreeMap<String, Entry> = BTreeMap::new();
    for piece in tree.pieces() {
        let old = tree.read(piece)?;
        known.extend(old.source.into_iter().chain(old.test).map(|e| (e.ts.clone(), e)));
    }
    for piece in tree.pieces() {
        let mut map = Map::default();
        for (ts, blob) in tree.files.iter().filter(|(ts, _)| tree.owner(ts) == Some(piece)) {
            let mut entry = known.remove(ts).unwrap_or_else(|| Entry {
                ts: ts.clone(),
                state: "todo".to_owned(),
                blob: blob.clone(),
                rust: Vec::new(),
                note: String::new(),
            });
            // Set by an older xtask, or by hand: `check` names the ones that are really missing.
            for file in &mut entry.rust {
                if let Ok(found) = tree.rust_file(file) {
                    *file = found;
                }
            }
            if is_test(ts) {
                map.test.push(entry)
            } else {
                map.source.push(entry)
            }
        }
        println!(
            "{piece}: {} source files, {} test files",
            map.source.len(),
            map.test.len()
        );
        tree.write(piece, map)?;
    }
    Ok(true)
}

fn check() -> Result<bool, String> {
    let tree = load()?;
    let mut problems = Vec::new();
    for ts in tree.files.keys().filter(|ts| tree.owner(ts).is_none()) {
        problems.push(format!("{ts}: nobody owns it (port-map/owners.txt)"));
    }
    let unreached = tree.unreached()?;
    println!("{:<12} {:>13} {:>13}", "piece", "sources done", "tests done");
    for piece in tree.pieces() {
        let map = tree.read(piece)?;
        let done = |list: &[Entry]| list.iter().filter(|e| !left(e, &unreached)).count();
        println!(
            "{piece:<12} {:>13} {:>13}",
            format!("{}/{}", done(&map.source), map.source.len()),
            format!("{}/{}", done(&map.test), map.test.len())
        );
        let listed: BTreeSet<&str> = map.source.iter().chain(&map.test).map(|e| e.ts.as_str()).collect();
        for ts in tree
            .files
            .keys()
            .filter(|ts| tree.owner(ts) == Some(piece) && !listed.contains(ts.as_str()))
        {
            problems.push(format!("{ts}: no entry in {piece}'s map (run `cargo xtask map init`)"));
        }
        for (entries, states) in [(&map.source, SOURCE_STATES), (&map.test, TEST_STATES)] {
            for e in entries {
                if !states.contains(&e.state.as_str()) {
                    problems.push(format!("{}: unknown state '{}'", e.ts, e.state));
                }
                if matches!(e.state.as_str(), "ported" | "sidecar") && e.rust.is_empty() {
                    problems.push(format!("{}: {} but names no file", e.ts, e.state));
                }
                if matches!(e.state.as_str(), "covered" | "not-needed") && e.note.is_empty() {
                    problems.push(format!("{}: {} needs a note saying why or by what", e.ts, e.state));
                }
                for file in e.rust.iter().filter(|f| !tree.root.join(f).exists()) {
                    problems.push(format!("{}: {file} does not exist", e.ts));
                }
            }
        }
    }
    for p in &problems {
        eprintln!("{p}");
    }
    Ok(problems.is_empty())
}

fn left(entry: &Entry, unreached: &BTreeSet<String>) -> bool {
    matches!(entry.state.as_str(), "todo" | "stub") && !unreached.contains(&entry.ts)
}

/// What a piece still has to do.
fn show_left(piece: &str) -> Result<bool, String> {
    let tree = load()?;
    let unreached = tree.unreached()?;
    let map = tree.read(piece)?;
    for e in map.source.iter().chain(&map.test).filter(|e| left(e, &unreached)) {
        println!("{:<5} {}  {}", e.state, e.ts, e.note);
    }
    Ok(true)
}

/// Files that changed, or went away, since they were marked done.
fn drift() -> Result<bool, String> {
    let tree = load()?;
    let mut clean = true;
    for piece in tree.pieces() {
        let map = tree.read(piece)?;
        for e in map.source.iter().chain(&map.test).filter(|e| e.state != "todo") {
            match tree.files.get(&e.ts) {
                Some(blob) if *blob == e.blob => {}
                Some(_) => {
                    clean = false;
                    println!("{piece}: {} changed; see `git diff {} HEAD:{}`", e.ts, e.blob, e.ts);
                }
                None => {
                    clean = false;
                    println!("{piece}: {} is gone", e.ts);
                }
            }
        }
    }
    Ok(clean)
}

fn set(state: &str, ts: &str, rest: &[&str]) -> Result<bool, String> {
    let tree = load()?;
    let states = if is_test(ts) { TEST_STATES } else { SOURCE_STATES };
    if !states.contains(&state) {
        return Err(format!("state is one of {}", states.join(", ")));
    }
    let blob = tree
        .files
        .get(ts)
        .ok_or_else(|| format!("{ts} is not a tracked TypeScript file"))?;
    let piece = tree.owner(ts).ok_or_else(|| format!("nobody owns {ts}"))?;
    let (files, note) = match rest.iter().position(|w| *w == "--note") {
        Some(i) => (&rest[..i], rest[i + 1..].join(" ")),
        None => (rest, String::new()),
    };
    let mut map = tree.read(piece)?;
    let list = if is_test(ts) { &mut map.test } else { &mut map.source };
    let entry = Entry {
        ts: ts.to_owned(),
        state: state.to_owned(),
        blob: blob.clone(),
        rust: files.iter().map(|f| tree.rust_file(f)).collect::<Result<_, _>>()?,
        note,
    };
    match list.iter_mut().find(|e| e.ts == ts) {
        Some(e) => *e = entry,
        None => list.push(entry),
    }
    tree.write(piece, map)?;
    Ok(true)
}
