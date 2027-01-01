//! What the installed-session evidence suites share: a workspace's whole tree before and after a case, what
//! a case found, the one run of every case, and the record of a run.
//!
//! From packages/cli/test/{codex-app-server-installed-evidence-1165,codex-installed-evidence-1026}.test.ts.

use std::any::Any;
use std::fs;
use std::future::Future;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use indexmap::{IndexMap, IndexSet};
use orrery_base::LocalBoxFuture;
use orrery_core::util::hash::sha256_bytes;
use orrery_js::json::{Value, json, parse, stringify_indent};
use tokio::time::timeout;

const REPO_ROOT: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../..");

/// Every file under a directory, by relative path, with its content's digest; links and others by
/// kind.
pub type Tree = IndexMap<String, String>;

pub fn tree(dir: &Path) -> Tree {
    fn walk(at: &Path, below: &str, out: &mut Tree) {
        let entries = fs::read_dir(at).expect("a directory");
        let mut entries: Vec<_> = entries.map(|entry| entry.expect("an entry")).collect();
        entries.sort_by_key(fs::DirEntry::file_name);
        for entry in entries {
            let name = format!("{below}{}", entry.file_name().to_string_lossy());
            let kind = entry.file_type().expect("its kind");
            if kind.is_dir() {
                let name = name + "/";
                out.insert(name.clone(), "dir".to_owned());
                walk(&entry.path(), &name, out);
            } else if kind.is_file() {
                out.insert(name, sha256_bytes(&fs::read(entry.path()).expect("a file")));
            } else {
                out.insert(name, if kind.is_symlink() { "link" } else { "other" }.to_owned());
            }
        }
    }
    let mut out = Tree::new();
    walk(dir, "", &mut out);
    out
}

/// What changed between two trees: path to its digest before and after.
pub type Changes = IndexMap<String, (Option<String>, Option<String>)>;

pub fn changes(before: &Tree, after: &Tree) -> Changes {
    let paths: IndexSet<&String> = before.keys().chain(after.keys()).collect();
    let changed = paths.into_iter().filter(|path| before.get(*path) != after.get(*path));
    changed
        .map(|path| (path.clone(), (before.get(path).cloned(), after.get(path).cloned())))
        .collect()
}

pub fn status_of(failures: &[String], unverified: &[String]) -> &'static str {
    if !failures.is_empty() {
        "failed"
    } else if !unverified.is_empty() {
        "unverified"
    } else {
        "verified"
    }
}

/// The first of these that has any reasons.
pub fn reasons<'a>(of: &[&'a [String]]) -> &'a [String] {
    of.iter().find(|reasons| !reasons.is_empty()).copied().unwrap_or(&[])
}

/// What a case found: its entry in the record, and why its test fails.
pub struct Found {
    pub entry: Value,
    pub wrong: Vec<String>,
}

/// A case by its name, with the most seconds it may take.
pub type Case = (&'static str, u64, LocalBoxFuture<'static, Found>);

/// What came of every case.
pub struct Played {
    /// Why each case's test fails, by case; empty when it holds.
    pub wrong: IndexMap<&'static str, Vec<String>>,
    /// The entries of the record. A case that did not get to its result has none.
    pub results: Vec<Value>,
}

/// Run every case, one after the other.
pub fn play(cases: Vec<Case>) -> Played {
    let (mut wrong, mut results) = (IndexMap::new(), Vec::new());
    for (id, seconds, case) in cases {
        match finish(seconds, case) {
            Ok(found) => {
                results.push(found.entry);
                wrong.insert(id, found.wrong);
            }
            Err(why) => {
                wrong.insert(id, vec![format!("the case did not finish: {why}")]);
            }
        }
    }
    Played { wrong, results }
}

/// Run a case on a runtime of its own, or say why it stopped early.
fn finish(seconds: u64, case: impl Future<Output = Found>) -> Result<Found, String> {
    let limited = async { timeout(Duration::from_secs(seconds), case).await };
    match catch_unwind(AssertUnwindSafe(|| orrery_testkit::local(limited))) {
        Ok(Ok(found)) => Ok(found),
        Ok(Err(_)) => Err(format!("it took longer than {seconds} seconds")),
        Err(panic) => Err(panic_text(&*panic)),
    }
}

fn panic_text(panic: &(dyn Any + Send)) -> String {
    let text = panic.downcast_ref::<String>().cloned();
    let text = text.or_else(|| panic.downcast_ref::<&str>().map(|text| (*text).to_owned()));
    text.unwrap_or_else(|| "a panic with no message".to_owned())
}

/// The names of the cases with this status, in the order of the record.
pub fn with_status(results: &[Value], status: &str) -> Vec<Value> {
    let of_status = results.iter().filter(|result| result["status"] == status);
    of_status.map(|result| result["id"].clone()).collect()
}

/// Write the record where `ORRERY_ENFORCEMENT_RECEIPT_DIR` says, when it is set.
pub fn write_record(file: &str, record: &Value) {
    let receipts = std::env::var("ORRERY_ENFORCEMENT_RECEIPT_DIR").unwrap_or_default();
    if !receipts.is_empty() {
        fs::create_dir_all(&receipts).expect("a directory for the record");
        let file = PathBuf::from(receipts).join(file);
        fs::write(file, stringify_indent(record, 2) + "\n").expect("the record");
    }
}

/// The build of Orrery that ran, and what ran it; `more` after the state of the tree.
pub fn build(more: Value) -> Value {
    let package = json_file(&Path::new(REPO_ROOT).join("package.json"));
    let commit = std::env::var("GITHUB_SHA").ok();
    let mut build = json!({
        "orreryVersion": package["version"],
        "commit": commit.or_else(|| output("git", &["rev-parse", "HEAD"])),
        "treeClean": output("git", &["status", "--porcelain"]).as_deref() == Some(""),
    });
    let build_fields = build.as_object_mut().expect("an object");
    build_fields.extend(more.as_object().expect("an object").clone());
    // The Node that runs the MCP server of the cases, and the adapter.
    build["node"] = json!(output("node", &["--version"]));
    build["run"] = json!(std::env::var("GITHUB_RUN_ID").ok());
    build
}

pub fn json_file(path: &Path) -> Value {
    let text = fs::read_to_string(path).unwrap_or_else(|error| panic!("{}: {error}", path.display()));
    parse(&text).expect("JSON")
}

/// What a program prints when run at the root of the repository, if it succeeds.
fn output(program: &str, args: &[&str]) -> Option<String> {
    let output = Command::new(program).args(args).current_dir(REPO_ROOT).output().ok()?;
    let text = String::from_utf8(output.stdout).ok()?;
    output.status.success().then(|| text.trim().to_owned())
}
