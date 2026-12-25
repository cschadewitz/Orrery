//! What the SSH host reports before anything starts there, and what Orrery makes of it.

use std::collections::BTreeMap;

use indexmap::IndexMap;
use orrery_base::{ErrorCode, OrreryError, Result, json, node_path::posix};
use orrery_guards::codex_image::{CODEX_VERIFIED_IMAGES, CODEX_VERIFIED_PACKAGE_FILES};
use serde_json::Value;

use super::CODEX_SSH_REPORT;
use crate::json::quote;

/// The pins a launch is checked against: Orrery's own, or a test's.
#[derive(Clone, Debug, Default)]
pub struct CodexSshPins {
    /// Codex version, then `<platform>-<arch>`, to the digest of the native binary.
    pub images: IndexMap<String, IndexMap<String, String>>,
    /// Codex version, then `<platform>-<arch>`, then a path in the package, to its digest.
    pub package_files: IndexMap<String, IndexMap<String, IndexMap<String, String>>>,
}

impl CodexSshPins {
    /// `CODEX_VERIFIED_IMAGES` and `CODEX_VERIFIED_PACKAGE_FILES`.
    pub fn own() -> Self {
        fn owned(pairs: &[(&str, &str)]) -> IndexMap<String, String> {
            pairs.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect()
        }
        CodexSshPins {
            images: CODEX_VERIFIED_IMAGES
                .iter()
                .map(|(version, images)| ((*version).to_owned(), owned(images)))
                .collect(),
            package_files: CODEX_VERIFIED_PACKAGE_FILES
                .iter()
                .map(|(version, targets)| {
                    let targets = targets
                        .iter()
                        .map(|(target, files)| ((*target).to_owned(), owned(files)))
                        .collect();
                    ((*version).to_owned(), targets)
                })
                .collect(),
        }
    }
}

/// Every package file any pin names, in a fixed order: what the remote shell reports on.
pub fn codex_ssh_package_paths(pins: &CodexSshPins) -> Result<Vec<String>> {
    let mut paths: Vec<String> = pins
        .package_files
        .values()
        .flat_map(IndexMap::values)
        .flat_map(IndexMap::keys)
        .cloned()
        .collect();
    for path in &paths {
        if path.split('/').any(|part| matches!(part, "" | "." | "..")) {
            return Err(OrreryError::new(
                ErrorCode::Internal,
                format!("a pinned Codex package path must be plain: {path}"),
            ));
        }
    }
    paths.sort_by(|a, b| orrery_js::string::compare(a, b));
    paths.dedup();
    Ok(paths)
}

/// `uname -s` and `uname -m` as a key of the pins (`linux-x64`), or `None`.
pub fn codex_ssh_target(os: &str, machine: &str) -> Option<&'static str> {
    match (os, machine) {
        ("Linux", "x86_64" | "amd64") => Some("linux-x64"),
        ("Linux", "aarch64" | "arm64") => Some("linux-arm64"),
        _ => None,
    }
}

/// The host's `codex`, as it reported it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CodexSshEntry {
    Read {
        path: String,
        sha256: String,
        dev: String,
        ino: String,
    },
    Unreadable,
}

/// One package file, as the host reported it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CodexSshFile {
    Read {
        sha256: String,
    },
    Unreadable,
    /// Reached through a link, or not a regular file.
    NotPlain,
}

/// The `bwrap`s on Codex's `PATH`, as the host reported them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CodexSshBwrap {
    Ok,
    /// A `PATH` entry that cannot be checked as Codex would look it up.
    Entry(String),
    Unsafe(String),
    Unchecked(String),
}

/// A machine's view of its files: its kernel and its mount namespace.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CodexSshView {
    pub boot_id: String,
    pub mnt_ns: String,
}

/// What the remote shell reported before anything started.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CodexSshReport {
    /// `uname -s` and `uname -m`.
    pub machine: Option<(String, String)>,
    pub entry: Option<CodexSshEntry>,
    pub files: BTreeMap<u64, CodexSshFile>,
    pub bwrap: Option<CodexSshBwrap>,
    /// `Some(None)` when the host has no `$TMPDIR`.
    pub tmpdir: Option<Option<String>>,
    pub cwd: Option<String>,
    /// The host's kernel (`boot_id`) and mount namespace.
    pub view: Option<CodexSshView>,
}

/// What [`codex_ssh_report_line`] made of a line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CodexSshReportRead {
    Taken,
    /// The report is complete.
    End,
    /// Not a line Orrery knows: the launch is refused.
    Unknown,
}

fn decode(b64: &str) -> Option<String> {
    let text = String::from_utf8(orrery_js::buffer::from_base64(b64)).ok()?;
    (orrery_js::buffer::to_base64(text.as_bytes()) == b64).then_some(text)
}

fn is_sha256(text: &str) -> bool {
    text.len() == 64 && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn is_digits(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit())
}

/// One report line into `report`.
pub fn codex_ssh_report_line(line: &str, report: &mut CodexSshReport) -> CodexSshReportRead {
    let words: Vec<&str> = line.split(' ').collect();
    match words.split_first() {
        Some((prefix, ["end"])) if *prefix == CODEX_SSH_REPORT => CodexSshReportRead::End,
        Some((prefix, words)) if *prefix == CODEX_SSH_REPORT && take(words, report).is_some() => {
            CodexSshReportRead::Taken
        }
        _ => CodexSshReportRead::Unknown,
    }
}

/// `None` for a line that is not one Orrery knows, or that says a thing twice.
fn take(words: &[&str], report: &mut CodexSshReport) -> Option<()> {
    fn set<T>(slot: &mut Option<T>, value: T) -> Option<()> {
        slot.is_none().then(|| *slot = Some(value))
    }
    match *words {
        ["target", os, machine] => set(&mut report.machine, (os.to_owned(), machine.to_owned())),
        ["entry", "unreadable"] => set(&mut report.entry, CodexSshEntry::Unreadable),
        ["entry", path, sha256, dev, ino] if is_sha256(sha256) && is_digits(dev) && is_digits(ino) => {
            let path = decode(path).filter(|path| !path.is_empty())?;
            set(
                &mut report.entry,
                CodexSshEntry::Read {
                    path,
                    sha256: sha256.to_owned(),
                    dev: dev.to_owned(),
                    ino: ino.to_owned(),
                },
            )
        }
        ["file", index, ref state @ ..] if is_digits(index) => {
            let index: u64 = index.parse().ok()?;
            let file = match *state {
                ["ok", sha256] if is_sha256(sha256) => CodexSshFile::Read {
                    sha256: sha256.to_owned(),
                },
                ["unreadable"] => CodexSshFile::Unreadable,
                ["notplain"] => CodexSshFile::NotPlain,
                _ => return None,
            };
            if report.files.contains_key(&index) {
                return None;
            }
            report.files.insert(index, file);
            Some(())
        }
        ["bwrap", "ok"] => set(&mut report.bwrap, CodexSshBwrap::Ok),
        ["bwrap", state, path] => {
            let bwrap = match state {
                "entry" => CodexSshBwrap::Entry,
                "unsafe" => CodexSshBwrap::Unsafe,
                "unchecked" => CodexSshBwrap::Unchecked,
                _ => return None,
            };
            set(&mut report.bwrap, bwrap(decode(path)?))
        }
        ["tmpdir", "-"] => set(&mut report.tmpdir, None),
        ["tmpdir", path] => set(&mut report.tmpdir, Some(decode(path)?)),
        ["cwd", path] => set(&mut report.cwd, decode(path).filter(|path| path.starts_with('/'))?),
        ["host", boot_id, mnt_ns] if !boot_id.is_empty() => set(
            &mut report.view,
            CodexSshView {
                boot_id: boot_id.to_owned(),
                mnt_ns: decode(mnt_ns)?,
            },
        ),
        _ => None,
    }
}

/// What Orrery accepted of a host's report: the verified version it starts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CodexSshAccepted {
    pub version: String,
    pub target: String,
    /// The `$TMPDIR` Codex sees there, which a workspace-write sandbox lets it write unless excluded.
    pub tmpdir: Option<String>,
    /// The working directory there, links resolved.
    pub cwd: String,
    /// The host's kernel and mount namespace.
    pub view: CodexSshView,
}

/// Why Orrery starts nothing on what a host reported.
#[derive(Clone, Debug, PartialEq)]
pub struct CodexSshRefusal {
    pub refusal: String,
    pub target: String,
    pub details: Option<Value>,
}

/// Orrery's verdict on a complete report: the verified Codex version it starts, or why not (the
/// reason in the words the local checks use).
pub fn codex_ssh_verdict(
    host_id: &str,
    report: &CodexSshReport,
    pins: &CodexSshPins,
    package_paths: &[String],
) -> std::result::Result<CodexSshAccepted, CodexSshRefusal> {
    let (os, machine) = match &report.machine {
        Some((os, machine)) => (os.as_str(), machine.as_str()),
        None => ("unknown", "unknown"),
    };
    let target = codex_ssh_target(os, machine);
    let shown = target.map_or_else(|| format!("{os}-{machine}"), str::to_owned);
    let refuse = |refusal: String, details: Option<Value>| CodexSshRefusal {
        refusal,
        target: shown.clone(),
        details,
    };
    let package = |refusal: String| refuse(refusal, Some(json!({ "check": "codex-package" })));

    let Some(target) = target.filter(|target| pins.images.values().any(|images| images.contains_key(*target))) else {
        return Err(refuse(
            format!("Orrery has no verified Codex build for host {host_id} ({shown})"),
            None,
        ));
    };
    let (Some(entry), Some(cwd), Some(bwrap), Some(tmpdir), Some(view)) =
        (&report.entry, &report.cwd, &report.bwrap, &report.tmpdir, &report.view)
    else {
        return Err(refuse(
            format!("host {host_id} did not report every check Orrery asked for"),
            None,
        ));
    };
    let CodexSshEntry::Read { path, sha256, .. } = entry else {
        return Err(refuse(
            format!("Orrery could not check the Codex at its command on host {host_id} before starting it"),
            None,
        ));
    };
    let Some((version, _)) = pins
        .images
        .iter()
        .find(|(_, images)| images.get(target) == Some(sha256))
    else {
        return Err(refuse(
            format!(
                "the Codex at its command on host {host_id} is not a build Orrery verified. Set the agent's command \
                 to the native codex binary of a verified version (an npm install's codex command is a Node script, \
                 which then starts that binary)"
            ),
            Some(json!({ "sha256": sha256 })),
        ));
    };
    let Some(files) = pins.package_files.get(version).and_then(|targets| targets.get(target)) else {
        return Err(refuse(
            format!("Orrery has no pinned package files for Codex {version} on {target}"),
            None,
        ));
    };
    if posix::basename(posix::dirname(path)) != "bin" {
        return Err(package(format!(
            "its command on host {host_id} is not the bin/codex of a Codex package"
        )));
    }
    for (file, pinned) in files {
        let got = package_paths
            .iter()
            .position(|path| path == file)
            .and_then(|index| report.files.get(&(index as u64)));
        match got {
            None | Some(CodexSshFile::Unreadable) => {
                return Err(package(format!(
                    "the package's {file} on host {host_id} cannot be read"
                )));
            }
            Some(CodexSshFile::NotPlain) => {
                return Err(package(format!(
                    "the package's {file} on host {host_id} is not a plain file reached through no link"
                )));
            }
            Some(CodexSshFile::Read { sha256 }) if sha256 != pinned => {
                return Err(package(format!(
                    "the package's {file} on host {host_id} is not the file Orrery verified for Codex {version}"
                )));
            }
            Some(CodexSshFile::Read { .. }) => {}
        }
    }
    match bwrap {
        CodexSshBwrap::Ok => {}
        CodexSshBwrap::Entry(path) => {
            return Err(package(format!(
                "Codex's PATH on host {host_id} has the entry {}, which Orrery cannot check as Codex would look it up \
                 (an empty, relative, \".\" or \"..\" entry). Give Codex a PATH of absolute directories",
                quote(path)
            )));
        }
        CodexSshBwrap::Unsafe(path) => {
            return Err(package(format!(
                "Codex would run the bubblewrap at {path} on its PATH on host {host_id} instead of its own, and a step \
                 of that path is not root's alone (owned by root and writable by no one else)"
            )));
        }
        CodexSshBwrap::Unchecked(path) => {
            return Err(package(format!(
                "Orrery could not check the bubblewrap at {path} on Codex's PATH on host {host_id} (namei)"
            )));
        }
    }
    Ok(CodexSshAccepted {
        version: version.clone(),
        target: target.to_owned(),
        tmpdir: tmpdir.clone().filter(|dir| !dir.is_empty()),
        cwd: cwd.clone(),
        view: view.clone(),
    })
}

/// This machine's view, read from `/proc`; `None` where there is none to read.
pub fn codex_local_view() -> Option<CodexSshView> {
    let boot_id = std::fs::read_to_string("/proc/sys/kernel/random/boot_id").ok()?;
    let mnt_ns = std::fs::read_link("/proc/self/ns/mnt").ok()?;
    Some(CodexSshView {
        boot_id: boot_id.trim().to_owned(),
        mnt_ns: mnt_ns.to_str()?.to_owned(),
    })
}

/// Whether a thread's writable roots on an SSH host can be checked against Orrery's protected files
/// on its own machine: `Ok` when the host is this kernel in this mount namespace, so paths
/// mean the same files on both ends and the caller checks them as on Orrery's own machine; otherwise
/// why not, and a session with writable roots is refused. On another kernel Orrery has no trusted
/// evidence of where storage is backed (a file system's type names its format, not whether its
/// storage is shared with Orrery's machine), so a writable session there is held until it does.
pub fn codex_ssh_separation(
    host_id: &str,
    remote: &CodexSshView,
    local: Option<&CodexSshView>,
) -> std::result::Result<(), String> {
    let Some(local) = local else {
        return Err(format!(
            "Orrery cannot read its own machine's kernel and mount namespace to compare with host {host_id}"
        ));
    };
    if remote.boot_id != local.boot_id {
        return Err(format!(
            "host {host_id} runs another kernel, and Orrery has no trusted evidence that its storage is apart from \
             Orrery's own machine; a session there that can write is not supported yet (a read-only one is)"
        ));
    }
    if remote.mnt_ns.is_empty() || remote.mnt_ns != local.mnt_ns {
        return Err(format!(
            "host {host_id} runs on Orrery's own kernel in another mount namespace (a container, say)"
        ));
    }
    Ok(())
}
