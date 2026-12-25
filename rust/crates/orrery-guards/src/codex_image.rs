//! The Codex builds Orrery has verified, and Orrery's own evidence for the image a process runs
//! (#1162). Both routes read the same pins: the ACP route's verified pairs name an adapter on
//! top of one of these, and the app-server route, which starts Codex itself, attests its own
//! child against them directly.
//!
//! Evidence is read from `/proc` (Linux), so a platform without a digest here is refused rather
//! than trusted: attestation elsewhere is not in scope today.
//!
//! Piece: CODEX. It lives here because the native tool hook reads the same pins.

use std::collections::{BTreeSet, VecDeque};
use std::fmt::Display;
use std::fs::File;
use std::io::{self, Read};
use std::path::{Path, is_separator};
use std::time::Duration;

use async_trait::async_trait;
use indexmap::{IndexMap, IndexSet};
use serde_json::Value;
use sha2::{Digest, Sha256};
use tokio::time::{Instant, sleep_until};
use tokio_util::sync::CancellationToken;

/// A file's content digest and the inode it was read from.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ImageIdentity {
    pub sha256: String,
    pub dev: u64,
    pub ino: u64,
}

/// `<platform>-<arch>` -> the SHA-256 of the native binary.
pub type ImagesByTarget<'a> = &'a [(&'a str, &'a str)];
/// Codex version -> its images.
pub type VerifiedImages<'a> = &'a [(&'a str, ImagesByTarget<'a>)];
/// Path in the package -> SHA-256.
pub type PackageFiles<'a> = &'a [(&'a str, &'a str)];
/// Codex version -> `<platform>-<arch>` -> the package's pinned files.
pub type PackagePins<'a> = &'a [(&'a str, &'a [(&'a str, PackageFiles<'a>)])];

/// The SHA-256 of each verified Codex native binary, by Codex version, then by `<platform>-<arch>`.
pub const CODEX_VERIFIED_IMAGES: VerifiedImages<'static> = &[(
    "0.171.0",
    &[
        // @openai/codex-linux-x64@0.171.0, vendor/x86_64-unknown-linux-musl/bin/codex.
        (
            "linux-x64",
            "b76a027d6b210f9a8da7aaf321dd235c700f0ef7a794d4a5314b9af6c134f0f0",
        ),
    ],
)];

/// The other files of each verified Codex package that Codex reads or runs, by Codex version,
/// then by `<platform>-<arch>`: path in the package -> SHA-256 (#1286). `bin/codex` is the
/// entrypoint and is pinned in `CODEX_VERIFIED_IMAGES`; the package root is the directory above
/// its `bin`. Codex finds these next to its own executable: the code-mode host, the `rg` it puts
/// on its commands' `PATH`, and its bundled bubblewrap (the sandbox, which Codex also checks
/// itself against a digest built into the pinned binary). The voice host and its libraries are
/// not pinned: the app-server route does not use voice.
pub const CODEX_VERIFIED_PACKAGE_FILES: PackagePins<'static> = &[(
    "0.171.0",
    &[(
        "linux-x64",
        &[
            (
                "codex-package.json",
                "2e6a51972124359dbff670b008845d778dbf43d3cc9882c220a7e7f09f1a545d",
            ),
            (
                "bin/codex-code-mode-host",
                "f49bd4f0c0cc73cf1ec3a719009e07ce5b6e100520d023c760cc203fb37e5c6f",
            ),
            (
                "codex-path/rg",
                "e62198eb19b136b88c330af83647b5a962cb99b6b1f066758568f12de1974849",
            ),
            (
                "codex-resources/bwrap",
                "91a245ea678a7ae642f383a22576c3c476d0d6d3e2321a553f3ed8d4d487ed74",
            ),
        ],
    )],
)];

/// The value of `key` in a table of this module.
pub fn pin<'a, T: Copy>(table: &'a [(&'a str, T)], key: &str) -> Option<T> {
    table.iter().find(|(name, _)| *name == key).map(|(_, value)| *value)
}

/// This machine's key in `CODEX_VERIFIED_IMAGES`, such as `linux-x64`: Node's names for both.
pub fn codex_image_target() -> String {
    let platform = match std::env::consts::OS {
        "macos" => "darwin",
        "windows" => "win32",
        other => other,
    };
    let arch = match std::env::consts::ARCH {
        "x86_64" => "x64",
        "aarch64" => "arm64",
        "x86" => "ia32",
        other => other,
    };
    codex_image_target_for(platform, arch)
}

pub fn codex_image_target_for(platform: &str, arch: &str) -> String {
    format!("{platform}-{arch}")
}

/// The verified Codex version whose image on `target` has digest `sha256`, or `None`.
pub fn codex_version_for_image(sha256: &str, target: &str) -> Option<&'static str> {
    CODEX_VERIFIED_IMAGES
        .iter()
        .find(|(_, images)| pin(images, target) == Some(sha256))
        .map(|(version, _)| *version)
}

/// A process's parent and start time.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ProcStat {
    pub ppid: u32,
    pub start: String,
}

/// A process's parent and start time, from `/proc/<pid>/stat` (Linux).
pub async fn proc_stat(pid: u32) -> Option<ProcStat> {
    let stat = tokio::fs::read(format!("/proc/{pid}/stat")).await.ok()?;
    let stat = String::from_utf8_lossy(&stat);
    // After the name: state, ppid, ...; starttime is field 22 overall, 20 here.
    let after = stat.get(stat.rfind(')')? + 2..)?;
    let fields: Vec<&str> = after.split(' ').collect();
    Some(ProcStat {
        ppid: fields.get(1)?.parse().ok()?,
        start: (*fields.get(19)?).to_owned(),
    })
}

/// The SHA-256 of the file the kernel runs for `pid`, read through `/proc/<pid>/exe`, or why not.
pub async fn proc_image_sha256(pid: u32) -> Result<String, String> {
    let path = format!("/proc/{pid}/exe");
    let read = {
        let path = path.clone();
        tokio::task::spawn_blocking(move || {
            let file = File::open(&path).map_err(|e| reason(&e, "open", Some(&path)))?;
            hash_all(file, &CancellationToken::new())
                .map(|digest| digest.unwrap_or_default())
                .map_err(|e| reason(&e, "read", None))
        })
        .await
    };
    match read {
        Ok(Ok(digest)) => Ok(digest),
        Ok(Err(why)) => Err(format!("its image cannot be read ({why})")),
        Err(panicked) => Err(format!("its image cannot be read ({panicked})")),
    }
}

/// How long one image check may take before Orrery refuses rather than wait (#1162).
pub const CODEX_IMAGE_CHECK_TIMEOUT_MS: u64 = 30_000;

/// The digest and inode of the file at `path`, read through one open descriptor whose file is
/// unchanged (same inode, size, modification and change times) before and after it is hashed:
/// the inode is the descriptor's own, so both describe the same file. For checking an
/// executable before it is started; nothing is executed. Gives up, with an error, once
/// `timeout_ms` passes or `signal` fires.
pub async fn file_image_identity(
    path: &str,
    timeout_ms: u64,
    signal: Option<&CancellationToken>,
) -> Result<ImageIdentity, String> {
    let deadline = Instant::now() + Duration::from_millis(timeout_ms);
    let stop = signal.map_or_else(CancellationToken::new, CancellationToken::child_token);
    // Whatever ends this wait also ends the read on its own thread, at its next chunk.
    let _stops_the_read = stop.clone().drop_guard();
    let read = {
        let (path, stop) = (path.to_owned(), stop.clone());
        tokio::task::spawn_blocking(move || read_identity(&path, &stop))
    };
    let expired = || format!("Orrery's check did not finish within {timeout_ms} ms");
    tokio::select! {
        biased;
        () = stop.cancelled() => Err(expired()),
        () = sleep_until(deadline) => Err(expired()),
        read = read => read.unwrap_or_else(|panicked| Err(format!("it cannot be read ({panicked})"))),
    }
}

fn read_identity(path: &str, stop: &CancellationToken) -> Result<ImageIdentity, String> {
    let unreadable =
        |e: &io::Error, call: &str, path: Option<&str>| format!("it cannot be read ({})", reason(e, call, path));
    let file = File::open(path).map_err(|e| unreadable(&e, "open", Some(path)))?;
    let before = Fingerprint::of(&file).map_err(|e| unreadable(&e, "fstat", None))?;
    if !before.is_file {
        return Err("it is not a regular file".to_owned());
    }
    let digest = hash_all(&file, stop).map_err(|e| unreadable(&e, "read", None))?;
    let Some(sha256) = digest else {
        return Err("Orrery's check did not finish in time".to_owned());
    };
    let after = Fingerprint::of(&file).map_err(|e| unreadable(&e, "fstat", None))?;
    if after != before {
        return Err("it changed while Orrery read it".to_owned());
    }
    Ok(ImageIdentity {
        sha256,
        dev: before.dev,
        ino: before.ino,
    })
}

/// The SHA-256 of what is left of `from`, or `None` once `stop` fires.
fn hash_all(mut from: impl Read, stop: &CancellationToken) -> io::Result<Option<String>> {
    let mut hash = Sha256::new();
    let mut chunk = vec![0; 64 * 1024];
    loop {
        if stop.is_cancelled() {
            return Ok(None);
        }
        match from.read(&mut chunk) {
            Ok(0) => return Ok(Some(hex::encode(hash.finalize()))),
            Ok(n) => hash.update(&chunk[..n]),
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
}

#[derive(Eq, PartialEq)]
struct Fingerprint {
    is_file: bool,
    dev: u64,
    ino: u64,
    size: u64,
    modified: (i64, i64),
    changed: (i64, i64),
}

impl Fingerprint {
    #[cfg(unix)]
    fn of(file: &File) -> io::Result<Self> {
        use std::os::unix::fs::MetadataExt;
        let m = file.metadata()?;
        Ok(Self {
            is_file: m.is_file(),
            dev: m.dev(),
            ino: m.ino(),
            size: m.size(),
            modified: (m.mtime(), m.mtime_nsec()),
            changed: (m.ctime(), m.ctime_nsec()),
        })
    }

    /// Every pin is a Linux build, so nothing asks for an identity elsewhere; it is refused.
    #[cfg(not(unix))]
    fn of(_: &File) -> io::Result<Self> {
        Err(io::ErrorKind::Unsupported.into())
    }
}

/// Orrery's own evidence for the image of a process Orrery itself started (Linux): `pid` must be a
/// live child of this process, and the same process (same parent and start time) before and
/// after its image is read. The image is opened once through `/proc/<pid>/exe`, the file the
/// kernel is running for it, wherever that is now and whatever is at its old path, and its
/// digest and inode both come from that one descriptor. Nothing is executed, and no path the
/// process reports is read. Bounded as `file_image_identity` is.
pub async fn own_child_image_digest(pid: Option<u32>, timeout_ms: u64) -> Result<ImageIdentity, String> {
    let Some(pid) = pid.filter(|pid| *pid > 1) else {
        return Err("its process id is unknown".to_owned());
    };
    let Some(before) = proc_stat(pid).await.filter(|s| s.ppid == std::process::id()) else {
        return Err(format!("process {pid} is not running as a child Orrery started"));
    };
    let image = file_image_identity(&format!("/proc/{pid}/exe"), timeout_ms, None)
        .await
        .map_err(|why| match why.strip_prefix("it ") {
            Some(rest) => format!("its image {rest}"),
            None => why,
        })?;
    if proc_stat(pid).await.as_ref() != Some(&before) {
        return Err(format!("process {pid} changed while its image was read"));
    }
    Ok(image)
}

/// A check stopped because the larger check it is part of ran out of time.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
#[error("Orrery's check was stopped")]
pub struct CheckStopped;

/// Every await of a check is followed by this.
fn live(signal: Option<&CancellationToken>) -> Result<(), CheckStopped> {
    if signal.is_some_and(CancellationToken::is_cancelled) {
        return Err(CheckStopped);
    }
    Ok(())
}

/// Runs `work` under one deadline (#1286): the result is `work`'s only if it finished before
/// `timeout_ms` passed, and otherwise says the check did not finish, whatever `work` would later
/// return. `work` is handed the deadline's signal, so it stops reading once it fires.
pub async fn bounded_check<E: Display>(
    timeout_ms: u64,
    work: impl AsyncFnOnce(CancellationToken) -> Result<Option<String>, E>,
) -> Option<String> {
    let late = || {
        Some(format!(
            "Orrery's check of the Codex package did not finish within {timeout_ms} ms"
        ))
    };
    // A deadline already passed is passed now: the check is not started at all.
    if timeout_ms == 0 {
        return late();
    }
    let deadline = Instant::now() + Duration::from_millis(timeout_ms);
    let stop = CancellationToken::new();
    let _stops_the_work = stop.clone().drop_guard();
    let result = tokio::select! {
        biased;
        () = sleep_until(deadline) => return late(),
        result = work(stop.clone()) => result,
    };
    // A result that only arrived as the deadline passed does not count.
    if Instant::now() >= deadline {
        return late();
    }
    result.unwrap_or_else(|error| Some(error.to_string()))
}

/// Checks the package around a verified Codex entrypoint before it is started (#1286): every
/// file `pins` names for `version` on `target` is a regular file in the package, reached through
/// no link, with its pinned digest. Returns why not, or `None`. Like the entrypoint's own check,
/// this is by pathname before the start: it catches a package that drifted or had a file swapped,
/// not a same-user process racing the start. Stops once `signal` fires; run it under
/// `bounded_check` (as `check_codex_preflight` does) for a deadline.
pub async fn check_codex_package(
    entrypoint: &str,
    version: &str,
    target: &str,
    signal: Option<&CancellationToken>,
    pins: PackagePins<'_>,
) -> Result<Option<String>, CheckStopped> {
    live(signal)?;
    let Some(files) = pin(pins, version).and_then(|by_target| pin(by_target, target)) else {
        return Ok(Some(format!(
            "Orrery has no pinned package files for Codex {version} on {target}"
        )));
    };
    let Some(root) = package_root(entrypoint) else {
        return Ok(Some("its command is not the bin/codex of a Codex package".to_owned()));
    };
    for (file, sha256) in files {
        let parts: Vec<&str> = file.split('/').collect();
        for i in 1..=parts.len() {
            let within = parts[..i].join("/");
            let at = join(root, &within);
            let entry = tokio::fs::symlink_metadata(&at).await;
            // A failed read is reported as one even once the signal fired, as in the TypeScript.
            let entry = match entry {
                Ok(entry) => entry,
                Err(e) => {
                    let why = reason(&e, "lstat", Some(&at));
                    return Ok(Some(format!("the package's {file} cannot be read ({why})")));
                }
            };
            live(signal)?;
            let last = i == parts.len();
            if entry.is_symlink() || !(if last { entry.is_file() } else { entry.is_dir() }) {
                let kind = if last { "file" } else { "directory" };
                return Ok(Some(format!("the package's {within} is not a plain {kind}")));
            }
        }
        let identity = file_image_identity(&join(root, file), CODEX_IMAGE_CHECK_TIMEOUT_MS, signal).await;
        live(signal)?;
        match identity {
            Err(why) => {
                let why = why.strip_prefix("it ").unwrap_or(&why);
                return Ok(Some(format!("the package's {file}: {why}")));
            }
            Ok(identity) if identity.sha256 != *sha256 => {
                return Ok(Some(format!(
                    "the package's {file} is not the file Orrery verified for Codex {version}"
                )));
            }
            Ok(_) => {}
        }
    }
    Ok(None)
}

/// The directory above the entrypoint's `bin`, or `None` when it is in no `bin`.
fn package_root(entrypoint: &str) -> Option<&str> {
    let bin = Path::new(entrypoint).parent()?;
    if bin.file_name()? != "bin" {
        return None;
    }
    let root = bin.parent()?.to_str()?;
    Some(if root.is_empty() { "." } else { root })
}

fn join(dir: &str, file: &str) -> String {
    let separator = std::path::MAIN_SEPARATOR;
    format!("{}{separator}{file}", dir.trim_end_matches(is_separator))
}

/// Checks each `bwrap` on `path`, the `PATH` Codex is started with (#1286). Codex runs a
/// bubblewrap found on its `PATH` in preference to its bundled one, and checks only the bundled
/// one, so a `bwrap` there is accepted only when it, and every directory above it, is owned by
/// root and writable by no one else (an installed system package): one the user's own
/// processes could replace is refused, as is one reached through any link, or link to a link,
/// that is not root's alone: every hop of the lookup is checked. Returns why not, or `None`.
/// Stops once `signal` fires.
///
/// Orrery checks the very path the child looks up, never a normalized one: `..` after a link
/// resolves in the filesystem, not in the string. An entry whose meaning depends on how it is
/// resolved (empty, relative, or with a `.` or `..` component) is refused rather than guessed.
/// No `PATH` at all searches nothing.
pub async fn check_system_bwrap(
    path: Option<&str>,
    signal: Option<&CancellationToken>,
    fs: &dyn LookupFs,
) -> Result<Option<String>, CheckStopped> {
    live(signal)?;
    let delimiter = if cfg!(windows) { ';' } else { ':' };
    let entries: IndexSet<&str> = path.map(|p| p.split(delimiter).collect()).unwrap_or_default();
    for entry in entries {
        if !Path::new(entry).is_absolute() || entry.split('/').any(|part| part == "." || part == "..") {
            return Ok(Some(format!(
                "Codex's PATH has the entry {}, which Orrery cannot check as Codex would look it up (an empty, relative, \".\" or \"..\" entry). Give Codex a PATH of absolute directories",
                Value::from(entry)
            )));
        }
        // Exactly the path the child looks up: no component is collapsed.
        let candidate = format!("{}/bwrap", entry.trim_end_matches('/'));
        match every_hop_root_only(&candidate, signal, fs).await? {
            Lookup::RootOnly | Lookup::Missing => {}
            Lookup::Unchecked(why) => {
                return Ok(Some(format!(
                    "Orrery could not check the bubblewrap at {candidate} on Codex's PATH ({why})"
                )));
            }
            Lookup::Unsafe(at) => {
                return Ok(Some(format!(
                    "Codex would run the bubblewrap at {candidate} on its PATH instead of its own, and {at} {NOT_ROOT_ONLY}"
                )));
            }
        }
    }
    Ok(None)
}

/// The files of a protected install, each `dev:ino` as its protected lookup reached it (#1286):
/// path (the entrypoint, then each pinned package file) -> `dev:ino`.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct SealedInstall {
    pub files: IndexMap<String, String>,
}

/// Whether no process of the user's own can change what Orrery starts for a Codex entrypoint
/// (#1286): the entrypoint and every package file `pins` names for any verified version on
/// `target` are reached by a lookup whose every hop (`/`, each directory, each link and the file)
/// is root's alone, as `check_system_bwrap` requires of a bubblewrap on `PATH`. Returns the file
/// each lookup reached (`dev:ino`), or why not (the inner `Err`).
///
/// Run it before any digest is taken, and again after: protected before, the same files after,
/// and the entrypoint's digest read from that same inode, is what binds the bytes Orrery checked
/// to the protected install. It does not version the package (the digests do that), and it does
/// not cover the running process (a same-user process can still read its environment through
/// `/proc`), nor the link under `$CODEX_HOME/tmp` through which Codex starts its sandbox helper.
///
/// A start from sealed bytes (a memfd) cannot do this for Codex: Codex runs its own executable
/// again by its path for every sandboxed command, which a memfd does not have, and a private
/// namespace gives a same-user process full rights inside it. A root-owned install is the
/// boundary the kernel keeps. Stops once `signal` fires.
pub async fn check_codex_install_sealed(
    entrypoint: &str,
    target: &str,
    signal: Option<&CancellationToken>,
    pins: PackagePins<'_>,
    fs: &dyn LookupFs,
) -> Result<Result<SealedInstall, String>, CheckStopped> {
    live(signal)?;
    // In JavaScript's sort order; every pinned path is ASCII, so bytes sort the same.
    let pinned: BTreeSet<&str> = pins
        .iter()
        .filter_map(|(_, by_target)| pin(by_target, target))
        .flat_map(|files| files.iter().map(|(file, _)| *file))
        .collect();
    if pinned.is_empty() {
        return Ok(Err(format!("Orrery has no pinned package files for Codex on {target}")));
    }
    if !Path::new(entrypoint).is_absolute() {
        return Ok(Err("its command is not an absolute path".to_owned()));
    }
    let Some(root) = package_root(entrypoint) else {
        return Ok(Err("its command is not the bin/codex of a Codex package".to_owned()));
    };
    let mut files = IndexMap::new();
    for file in std::iter::once(entrypoint.to_owned()).chain(pinned.iter().map(|f| join(root, f))) {
        match every_hop_root_only(&file, signal, fs).await? {
            Lookup::RootOnly => {}
            Lookup::Missing => return Ok(Err(format!("Orrery found nothing at {file}"))),
            Lookup::Unchecked(why) => return Ok(Err(format!("Orrery could not check {file} ({why})"))),
            Lookup::Unsafe(at) => return Ok(Err(format!("{at}, on the way to {file}, {NOT_ROOT_ONLY}"))),
        }
        // Every hop is root's alone, so what this reaches is what the lookup above reached.
        match fs.stat(&file).await {
            Ok((dev, ino)) => {
                live(signal)?;
                files.insert(file, format!("{dev}:{ino}"));
            }
            Err(e) => {
                return Ok(Err(format!(
                    "Orrery could not check {file} ({})",
                    reason(&e, "stat", Some(&file))
                )));
            }
        }
    }
    Ok(Ok(SealedInstall { files }))
}

/// What a lookup reads of one entry, without following it.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct LookupEntry {
    pub uid: u32,
    pub mode: u32,
    pub is_symlink: bool,
}

/// What a lookup reads of the filesystem; tests give a fixture.
#[async_trait(?Send)]
pub trait LookupFs {
    async fn lstat(&self, path: &str) -> io::Result<LookupEntry>;
    async fn readlink(&self, path: &str) -> io::Result<String>;
    /// The device and inode `path` reaches.
    async fn stat(&self, path: &str) -> io::Result<(u64, u64)>;
}

/// This machine's filesystem.
pub struct RealFs;

#[async_trait(?Send)]
impl LookupFs for RealFs {
    async fn lstat(&self, path: &str) -> io::Result<LookupEntry> {
        let m = tokio::fs::symlink_metadata(path).await?;
        #[cfg(unix)]
        let (uid, mode) = {
            use std::os::unix::fs::MetadataExt;
            (m.uid(), m.mode())
        };
        // As Node reports it: no owner, and writable by everyone unless read-only.
        #[cfg(not(unix))]
        let (uid, mode) = (0, if m.permissions().readonly() { 0o444 } else { 0o666 });
        Ok(LookupEntry {
            uid,
            mode,
            is_symlink: m.is_symlink(),
        })
    }

    async fn readlink(&self, path: &str) -> io::Result<String> {
        Ok(tokio::fs::read_link(path).await?.to_string_lossy().into_owned())
    }

    #[cfg(unix)]
    async fn stat(&self, path: &str) -> io::Result<(u64, u64)> {
        use std::os::unix::fs::MetadataExt;
        let m = tokio::fs::metadata(path).await?;
        Ok((m.dev(), m.ino()))
    }

    #[cfg(not(unix))]
    async fn stat(&self, _: &str) -> io::Result<(u64, u64)> {
        Err(io::ErrorKind::Unsupported.into())
    }
}

/// How many links one lookup may follow, as Linux allows (`MAXSYMLINKS`).
const MAX_LINKS: usize = 40;

const NOT_ROOT_ONLY: &str = "is not root's alone (owned by root and writable by no one else)";

/// How a lookup ended.
enum Lookup {
    /// Every hop is root's alone.
    RootOnly,
    /// Nothing is there: a component does not exist, or is not a directory.
    Missing,
    /// The first hop that is not root's alone.
    Unsafe(String),
    /// Why the walk could not finish.
    Unchecked(String),
}

/// Walks `path` the way the kernel does, one component at a time from `/`, following each
/// link where it is met (its target spliced in, from `/` when absolute), and checks every
/// entry it passes through (`/`, each directory, each link and the file reached): each must be
/// owned by root, and each that is not a link writable by no one else (#1286). So no hop,
/// however many links lead to the file, is one the user's own processes could replace.
async fn every_hop_root_only(
    path: &str,
    signal: Option<&CancellationToken>,
    fs: &dyn LookupFs,
) -> Result<Lookup, CheckStopped> {
    // The walk goes on past a hop that is not root's alone, so a lookup that finds nothing is
    // told apart from one that does; the first such hop is what is reported.
    let mut not_root_only: Option<String> = None;
    let mut check = async |at: &str| -> Result<Result<LookupEntry, Lookup>, CheckStopped> {
        let entry = match fs.lstat(at).await {
            Ok(entry) => entry,
            Err(e) => return Ok(Err(failed(&e, "lstat", at))),
        };
        live(signal)?;
        if not_root_only.is_none() && (entry.uid != 0 || (!entry.is_symlink && entry.mode & 0o022 != 0)) {
            not_root_only = Some(at.to_owned());
        }
        Ok(Ok(entry))
    };
    if let Err(end) = check("/").await? {
        return Ok(end);
    }
    // `current` never holds a link, so `..` from it is its real parent.
    let mut current = "/".to_owned();
    let mut rest: VecDeque<String> = components(path).collect();
    let mut links = 0;
    while let Some(part) = rest.pop_front() {
        match part.as_str() {
            "." => continue,
            ".." => {
                let end = current.rfind('/').unwrap_or(0);
                current.truncate(end.max(1));
                continue;
            }
            _ => {}
        }
        let next = format!("{}/{part}", current.trim_end_matches('/'));
        let entry = match check(&next).await? {
            Ok(entry) => entry,
            Err(end) => return Ok(end),
        };
        if !entry.is_symlink {
            current = next;
            continue;
        }
        links += 1;
        if links > MAX_LINKS {
            return Ok(Lookup::Unchecked(format!("more than {MAX_LINKS} links on the way")));
        }
        let target = match fs.readlink(&next).await {
            Ok(target) => target,
            Err(e) => return Ok(failed(&e, "readlink", &next)),
        };
        live(signal)?;
        if target.starts_with('/') {
            current = "/".to_owned();
        }
        for part in components(&target).collect::<Vec<_>>().into_iter().rev() {
            rest.push_front(part);
        }
    }
    Ok(not_root_only.map_or(Lookup::RootOnly, Lookup::Unsafe))
}

fn components(path: &str) -> impl Iterator<Item = String> {
    path.split('/').filter(|part| !part.is_empty()).map(str::to_owned)
}

fn failed(error: &io::Error, call: &str, path: &str) -> Lookup {
    if matches!(error.kind(), io::ErrorKind::NotFound | io::ErrorKind::NotADirectory) {
        return Lookup::Missing;
    }
    Lookup::Unchecked(reason(error, call, Some(path)))
}

/// The whole check before a verified Codex entrypoint is started (#1286): its package, then
/// the bubblewrap on `path`, under one deadline. Returns why not, or `None`.
pub async fn check_codex_preflight(
    entrypoint: &str,
    version: &str,
    target: &str,
    path: Option<&str>,
    timeout_ms: u64,
    pins: PackagePins<'_>,
) -> Option<String> {
    bounded_check(timeout_ms, async |stop: CancellationToken| {
        match check_codex_package(entrypoint, version, target, Some(&stop), pins).await? {
            None => check_system_bwrap(path, Some(&stop), &RealFs).await,
            problem => Ok(problem),
        }
    })
    .await
}

/// The message Node gives a failed filesystem call, which these reasons quote.
fn reason(error: &io::Error, call: &str, path: Option<&str>) -> String {
    use io::ErrorKind as K;
    let (code, text) = match error.kind() {
        K::NotFound => ("ENOENT", "no such file or directory"),
        // Node tells EPERM from EACCES; the standard library gives both this kind.
        K::PermissionDenied if error.raw_os_error() == Some(1) => ("EPERM", "operation not permitted"),
        K::PermissionDenied => ("EACCES", "permission denied"),
        K::NotADirectory => ("ENOTDIR", "not a directory"),
        K::IsADirectory => ("EISDIR", "illegal operation on a directory"),
        K::InvalidFilename => ("ENAMETOOLONG", "name too long"),
        _ => return error.to_string(),
    };
    match path {
        Some(path) => format!("{code}: {text}, {call} '{path}'"),
        None => format!("{code}: {text}, {call}"),
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests;
