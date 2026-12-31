//! Which Claude Code a Claude Agent SDK session runs (#1124), checked from Orrery's own side.
//!
//! On the ACP route Orrery finds Claude Code among the adapter's descendants through a
//! session-start hook that reports a process id. Here Orrery starts `claude` itself, so it attests
//! its own child directly: once the child has answered the SDK's `initialize` (so it has long
//! since exec'd), Orrery hashes `/proc/<pid>/exe` (the file the kernel runs for that process,
//! wherever it is now and whatever is at its old path), checks before and after that the process
//! is still the same one (same start time) and still Orrery's own child, and compares the digest
//! with the one pinned for this SDK version and the Claude Code version Orrery's own preflight
//! read (`claude --version`). Nothing the CLI reports about itself is read or executed.
//!
//! A pair is pinned by a reviewed change with an acceptance run (the
//! `claude-sdk-acceptance.yml` workflow installs exactly the pinned Claude Code and asserts it
//! verifies), as for the ACP route's pairs. Linux x64 only for now; other platforms are not
//! covered and never verify.

use std::rc::Rc;
use std::sync::LazyLock;

use indexmap::IndexMap;
use orrery_base::{AbortSignal, ErrorCode, LocalBoxFuture, OrreryError, Result, json, node_path};
use orrery_js::string;
use orrery_sys::fs::{self, FileHandle, OpenFlags, RmOptions, Stat};
use orrery_sys::{NodeError, os, process};
use sha2::{Digest, Sha256};

use crate::launch::VerifiedInstall;

/// The `@anthropic-ai/claude-agent-sdk` version the adapter pins (checked against the installed one
/// in tests).
pub const CLAUDE_AGENT_SDK_VERSION: &str = "0.3.357";

/// One verified pair: an SDK version, the Claude Code version, and its image per platform.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClaudeSdkVerifiedPair {
    pub sdk: String,
    pub claude_code: String,
    /// `<platform>-<arch>`, as Node names them, to the sha256 of the `claude` image.
    pub images: IndexMap<String, String>,
}

pub static CLAUDE_SDK_VERIFIED_PAIRS: LazyLock<Vec<ClaudeSdkVerifiedPair>> = LazyLock::new(|| {
    vec![ClaudeSdkVerifiedPair {
        sdk: "0.3.357".to_owned(),
        claude_code: "2.1.357".to_owned(),
        // @anthropic-ai/claude-code-linux-x64@2.1.357, `claude`.
        images: IndexMap::from([(
            "linux-x64".to_owned(),
            "13a0a73b1ffac5dd027d6ae91715fe2d23f5c64d6a48ddf70b7012f9ece5dc62".to_owned(),
        )]),
    }]
});

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ClaudeSdkRuntimeAttestation {
    Verified { claude_code: String, sha256: String },
    Unverified { reason: String, sha256: Option<String> },
}

impl ClaudeSdkRuntimeAttestation {
    pub fn verified(&self) -> bool {
        matches!(self, ClaudeSdkRuntimeAttestation::Verified { .. })
    }
}

/// What both checks are made against; a test names its own.
#[derive(Clone, Debug, Default)]
pub struct AttestAgainst {
    pub pairs: Option<Vec<ClaudeSdkVerifiedPair>>,
    pub sdk_version: Option<String>,
    pub platform: Option<String>,
    pub arch: Option<String>,
}

impl AttestAgainst {
    fn pairs(&self) -> &[ClaudeSdkVerifiedPair] {
        self.pairs.as_ref().unwrap_or(&CLAUDE_SDK_VERIFIED_PAIRS)
    }

    fn sdk(&self) -> &str {
        self.sdk_version.as_deref().unwrap_or(CLAUDE_AGENT_SDK_VERSION)
    }

    /// `<platform>-<arch>`, or why Orrery attests nothing there.
    fn target(&self) -> std::result::Result<String, String> {
        let platform = self.platform.as_deref().unwrap_or(os::PLATFORM);
        let arch = self.arch.as_deref().unwrap_or(os::ARCH);
        let target = format!("{platform}-{arch}");
        if platform == "linux" {
            Ok(target)
        } else {
            Err(format!("Orrery does not attest Claude Code on {target} yet"))
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct AttestClaudeSdkRuntimeOptions {
    /// Orrery's own child, the `claude` it spawned.
    pub pid: Option<u32>,
    /// The Claude Code version Orrery's preflight read; `None` when unknown.
    pub claude_code_version: Option<String>,
    pub against: AttestAgainst,
    /// The daemon's own pid: the child must still be its child.
    pub parent_pid: Option<u32>,
    /// Ends the image read: the result is then not verified.
    pub signal: Option<AbortSignal>,
}

/// Attest Orrery's own `claude` child. Never fails; says why when it cannot verify.
pub async fn attest_claude_sdk_runtime(o: AttestClaudeSdkRuntimeOptions) -> ClaudeSdkRuntimeAttestation {
    let unverified =
        |reason: String, sha256: Option<String>| ClaudeSdkRuntimeAttestation::Unverified { reason, sha256 };
    let target = match o.against.target() {
        Ok(target) => target,
        Err(reason) => return unverified(reason, None),
    };
    let sdk = o.against.sdk();
    let version = o.claude_code_version.as_deref();
    let pair = o
        .against
        .pairs()
        .iter()
        .find(|p| p.sdk == sdk && version == Some(p.claude_code.as_str()));
    let pinned = pair.and_then(|p| Some((p, p.images.get(&target)?)));
    let Some(pid) = o.pid.filter(|pid| *pid > 1) else {
        return unverified("the process Orrery started is not known".to_owned(), None);
    };
    let parent = o.parent_pid.unwrap_or_else(process::pid);
    let before = match proc_identity(pid).await {
        Some(before) if before.ppid == Some(parent) => before,
        _ => {
            return unverified("the process Orrery started is no longer its child".to_owned(), None);
        }
    };
    let sha256 = match digest_of(&format!("/proc/{pid}/exe"), o.signal.as_ref(), false, None).await {
        Ok(read) => read.sha256,
        Err(error) => return unverified(format!("its image cannot be read ({error})"), None),
    };
    match proc_identity(pid).await {
        Some(after) if after.start == before.start && after.ppid == Some(parent) => {}
        _ => {
            return unverified(
                "the process Orrery started changed while its image was read".to_owned(),
                None,
            );
        }
    }
    let Some((pair, pinned)) = pinned else {
        let reason = match version {
            None => "its version is unknown".to_owned(),
            Some(version) => {
                format!("Claude Code {version} with Claude Agent SDK {sdk} on {target} is not a pair Orrery verified")
            }
        };
        return unverified(reason, Some(sha256));
    };
    if *pinned != sha256 {
        let reason = format!(
            "the image it runs is not the one Orrery verified for Claude Code {} on {target}",
            pair.claude_code
        );
        return unverified(reason, Some(sha256));
    }
    ClaudeSdkRuntimeAttestation::Verified {
        claude_code: pair.claude_code.clone(),
        sha256,
    }
}

/// Where Orrery keeps its own copies of verified images: `$XDG_CACHE_HOME/orrery/claude-code`, else
/// `~/.cache/…`.
pub fn claude_sdk_image_dir(env: impl Fn(&str) -> Option<String>) -> Result<String> {
    let cache = match env("XDG_CACHE_HOME").filter(|dir| node_path::is_absolute(dir)) {
        Some(cache) => cache,
        None => node_path::join(&[&os::homedir()?, ".cache"]),
    };
    Ok(node_path::join(&[&cache, "orrery", "claude-code"]))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ClaudeSdkInstallCheck {
    Verified {
        claude_code: String,
        sha256: String,
        /// Orrery's own copy of the verified bytes: what runs.
        image: String,
    },
    Unverified {
        reason: String,
        sha256: Option<String>,
    },
}

#[derive(Clone, Debug, Default)]
pub struct CheckClaudeSdkInstallOptions {
    /// The real path of the `claude` Orrery resolved.
    pub executable: String,
    /// Where Orrery keeps its copies ([`claude_sdk_image_dir`] unless given).
    pub image_dir: Option<String>,
    pub against: AttestAgainst,
    pub signal: Option<AbortSignal>,
}

/// Before anything runs (#1318 review): the file Orrery resolved must be an image pinned for this
/// SDK on this platform, and what Orrery then runs (the version probe, the auth probe, the
/// session) is not that path but Orrery's own copy of exactly the bytes it hashed, written once
/// per image into a directory only Orrery's user can use and left read-only, and hashed again
/// before each reuse. An update or replacement of the install between the check and a launch
/// therefore changes nothing that runs. The one thing this cannot stop is a process running as the
/// same user rewriting Orrery's copy; such a process can already read the session's environment, and
/// the runtime attestation after `initialize` measures what actually runs again.
pub async fn check_claude_sdk_install(o: CheckClaudeSdkInstallOptions) -> Result<ClaudeSdkInstallCheck> {
    let unverified = |reason: String, sha256: Option<String>| Ok(ClaudeSdkInstallCheck::Unverified { reason, sha256 });
    let target = match o.against.target() {
        Ok(target) => target,
        Err(reason) => return unverified(reason, None),
    };
    let sdk = o.against.sdk();
    let signal = o.signal.as_ref();
    let executable = &o.executable;
    let read = match digest_of(executable, signal, true, None).await {
        Ok(read) => read,
        Err(error) => return unverified(format!("{executable} cannot be read ({error})"), None),
    };
    let pair = o
        .against
        .pairs()
        .iter()
        .find(|p| p.sdk == sdk && p.images.get(&target) == Some(&read.sha256));
    let Some(pair) = pair else {
        let reason =
            format!("{executable} is not a Claude Code Orrery verified for Claude Agent SDK {sdk} on {target}");
        return unverified(reason, Some(read.sha256));
    };
    let image_dir = match &o.image_dir {
        Some(dir) => dir.clone(),
        None => claude_sdk_image_dir(|name| std::env::var(name).ok())?,
    };
    match stage_image(executable, &read, &image_dir, signal).await {
        Ok(image) => Ok(ClaudeSdkInstallCheck::Verified {
            claude_code: pair.claude_code.clone(),
            sha256: read.sha256,
            image,
        }),
        Err(error) => unverified(
            format!("Orrery could not keep its own copy of it ({error})"),
            Some(read.sha256),
        ),
    }
}

/// See [`require_verified_claude_sdk_install`].
pub type VerifyInstall = Rc<dyn Fn(String, AbortSignal) -> LocalBoxFuture<'static, Result<Option<VerifiedInstall>>>>;

/// `check_claude_sdk_install` as a gate for the preflight's `verify_install`: refuses an
/// unverified install before it is run at all, names the version it must report, and hands back
/// Orrery's own copy as the file to run.
pub fn require_verified_claude_sdk_install(
    agent_id: &str,
    pairs: Option<Vec<ClaudeSdkVerifiedPair>>,
    image_dir: Option<String>,
) -> VerifyInstall {
    let agent_id = agent_id.to_owned();
    Rc::new(move |executable, signal| {
        let agent_id = agent_id.clone();
        let check = check_claude_sdk_install(CheckClaudeSdkInstallOptions {
            executable: executable.clone(),
            image_dir: image_dir.clone(),
            against: AttestAgainst {
                pairs: pairs.clone(),
                ..AttestAgainst::default()
            },
            signal: Some(signal),
        });
        Box::pin(async move {
            match check.await? {
                ClaudeSdkInstallCheck::Verified { claude_code, image, .. } => Ok(Some(VerifiedInstall {
                    claude_code,
                    executable: Some(image),
                })),
                ClaudeSdkInstallCheck::Unverified { reason, .. } => Err(OrreryError::new(
                    ErrorCode::NotSupported,
                    format!(
                        "agent {agent_id} has nativeToolHook: experimental, but its Claude Code is not one Orrery \
                         verified: {reason}. Orrery refuses to run it at all; use the pinned Claude Code \
                         (docs/agents/claude-agent-sdk.md), or remove nativeToolHook."
                    ),
                )
                .with_details(json!({ "agentId": agent_id, "executable": executable, "reason": reason }))),
            }
        })
    })
}

/// Why a check gave no answer, as the reason a person reads.
type Refusal = String;

const STOPPED: &str = "the check was stopped";

fn stopped(signal: Option<&AbortSignal>) -> bool {
    signal.is_some_and(AbortSignal::aborted)
}

fn said(error: NodeError) -> Refusal {
    error.to_string()
}

/// Orrery's copy of the image `read` measured, at `<dir>/<sha256>/claude`: reused when it is there
/// as Orrery left it and its bytes hash to the pin again, otherwise written from `source` again, the
/// bytes hashed as they are written and required to be the ones measured, then made read-only and
/// moved into place in one rename.
async fn stage_image(
    source: &str,
    read: &Measured,
    dir: &str,
    signal: Option<&AbortSignal>,
) -> std::result::Result<String, Refusal> {
    private_dir(dir).await?;
    let final_dir = node_path::join(&[dir, &read.sha256]);
    let image = node_path::join(&[&final_dir, "claude"]);
    let existing = kept_copy(&final_dir, read.size).await;
    // A kept copy is used only once its bytes hash to the pin again; one that does not (or is
    // not as Orrery left it) is replaced by a fresh copy.
    if existing == Copied::Whole {
        if is_measured(&image, read, signal).await {
            return Ok(image);
        }
        if stopped(signal) {
            return Err(STOPPED.to_owned());
        }
    }
    if existing != Copied::Missing {
        remove_tree(&final_dir).await;
    }
    let stage = fs::mkdtemp(node_path::join(&[dir, ".stage-"])).await.map_err(said)?;
    let placed = place_copy(source, read, &stage, &final_dir, &image, signal).await;
    remove_tree(&stage).await;
    placed.map(|()| image)
}

async fn is_measured(image: &str, read: &Measured, signal: Option<&AbortSignal>) -> bool {
    matches!(digest_of(image, signal, true, None).await, Ok(again) if again.sha256 == read.sha256)
}

async fn place_copy(
    source: &str,
    read: &Measured,
    stage: &str,
    final_dir: &str,
    image: &str,
    signal: Option<&AbortSignal>,
) -> std::result::Result<(), Refusal> {
    let staged = node_path::join(&[stage, "claude"]);
    let out = fs::open_mode(&staged, OpenFlags::WRONLY | OpenFlags::CREAT | OpenFlags::EXCL, 0o700)
        .await
        .map_err(said)?;
    let mut copied = digest_of(source, signal, true, Some(&out)).await;
    if copied.is_ok()
        && let Err(error) = out.sync().await
    {
        copied = Err(said(error));
    }
    // What a close says is not asked, as in TypeScript: the bytes are on disk already.
    let _ = out.close().await;
    if copied?.sha256 != read.sha256 {
        return Err("the file changed while Orrery read it".to_owned());
    }
    fs::chmod(&staged, 0o500).await.map_err(said)?;
    fs::chmod(stage, 0o500).await.map_err(said)?;
    if let Err(error) = fs::rename(stage, final_dir).await {
        // Another session put the same image in place first: used only once it hashes to the pin.
        if kept_copy(final_dir, read.size).await == Copied::Whole && is_measured(image, read, signal).await {
            return Ok(());
        }
        return Err(said(error));
    }
    Ok(())
}

/// `dir`, created if missing, as a directory owned by Orrery's user that no one else can use.
async fn private_dir(dir: &str) -> std::result::Result<(), Refusal> {
    fs::mkdir_all_mode(dir, 0o700).await.map_err(said)?;
    let info = fs::lstat(dir).await.map_err(said)?;
    if !info.is_directory() || Some(info.uid) != process::getuid() {
        return Err(format!("{dir} is not a directory owned by Orrery's user"));
    }
    if info.mode & 0o077 != 0 {
        fs::chmod(dir, 0o700).await.map_err(said)?;
    }
    Ok(())
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Copied {
    Whole,
    Missing,
    Other,
}

/// Whether `<final>/claude` is a copy as Orrery leaves one: read-only, its own, the right size.
async fn kept_copy(final_dir: &str, size: u64) -> Copied {
    let uid = process::getuid();
    let own = |s: &Stat| Some(s.uid) == uid && s.mode & 0o222 == 0 && s.mode & 0o077 == 0;
    let looked = async {
        let d = fs::lstat(final_dir).await?;
        let f = fs::lstat(node_path::join(&[final_dir, "claude"])).await?;
        Ok::<_, NodeError>(d.is_directory() && own(&d) && f.is_file() && own(&f) && f.size == size)
    };
    match looked.await {
        Ok(true) => Copied::Whole,
        Err(error) if error.is("ENOENT") => Copied::Missing,
        _ => Copied::Other,
    }
}

/// Remove a tree Orrery wrote, read-only directories included.
async fn remove_tree(path: &str) {
    let _ = fs::chmod(path, 0o700).await;
    let _ = fs::rm(path, RmOptions::all()).await;
}

struct Measured {
    sha256: String,
    size: u64,
}

/// How much of an image is read and hashed at a time, off the daemon's own thread.
const CHUNK: usize = 1024 * 1024;

/// The sha256 and size of a file, read until `signal` aborts. With `regular`, the path must
/// already be a regular file before it is opened (so a FIFO or device never blocks the open),
/// it is opened without following a link or blocking, and it must be the same file once open.
/// `copy_to` also receives every byte that is hashed.
async fn digest_of(
    path: &str,
    signal: Option<&AbortSignal>,
    regular: bool,
    copy_to: Option<&FileHandle>,
) -> std::result::Result<Measured, Refusal> {
    if stopped(signal) {
        return Err(STOPPED.to_owned());
    }
    let mut before = None;
    if regular {
        let info = fs::lstat(path).await.map_err(said)?;
        if !info.is_file() {
            return Err("it is not a regular file".to_owned());
        }
        before = Some(info);
    }
    if stopped(signal) {
        return Err(STOPPED.to_owned());
    }
    // `/proc/<pid>/exe` is the kernel's link to the running file and has to be followed; an
    // install path is already real, and a link put there since is refused.
    let flags = if regular {
        OpenFlags::RDONLY | OpenFlags::NOFOLLOW | OpenFlags::NONBLOCK
    } else {
        OpenFlags::RDONLY
    };
    let handle = fs::open(path, flags).await.map_err(said)?;
    if let Some(before) = before {
        let now = handle.stat().await.map_err(said)?;
        if !now.is_file() || now.dev != before.dev || now.ino != before.ino {
            return Err("it changed while Orrery opened it".to_owned());
        }
    }
    let measured = measure(&handle, signal, copy_to).await;
    let _ = handle.close().await;
    // Whatever a stopped read said, it was stopped.
    if stopped(signal) {
        return Err(STOPPED.to_owned());
    }
    measured.map_err(said)
}

async fn measure(
    handle: &FileHandle,
    signal: Option<&AbortSignal>,
    copy_to: Option<&FileHandle>,
) -> std::result::Result<Measured, NodeError> {
    let mut hash = Sha256::new();
    let mut size = 0;
    while !stopped(signal) {
        let read = handle.read(CHUNK, None);
        let bytes = match signal {
            // A read that is stuck does not hold a check that was stopped.
            Some(signal) => tokio::select! {
                biased;
                _ = signal.wait() => break,
                bytes = read => bytes?,
            },
            None => read.await?,
        };
        if bytes.is_empty() {
            break;
        }
        size += bytes.len() as u64;
        let (hashed, bytes) = fs::blocking(move || {
            hash.update(&bytes);
            Ok::<_, NodeError>((hash, bytes))
        })
        .await?;
        hash = hashed;
        if let Some(out) = copy_to {
            out.write_file(bytes).await?;
        }
    }
    let sha256 = hash.finalize().iter().map(|byte| format!("{byte:02x}")).collect();
    Ok(Measured { sha256, size })
}

struct ProcIdentity {
    ppid: Option<u32>,
    start: String,
}

/// A process's parent and start time (`/proc/<pid>/stat`), or `None` once it is gone.
async fn proc_identity(pid: u32) -> Option<ProcIdentity> {
    let stat = fs::read_text(format!("/proc/{pid}/stat")).await.ok()?;
    let name_end = string::last_index_of(&stat, ")")?;
    let fields: Vec<String> = string::slice(&stat, name_end as isize + 2, None)
        .split(' ')
        .map(str::to_owned)
        .collect();
    // After the name: state(0) ppid(1) … starttime(19).
    Some(ProcIdentity {
        ppid: fields.get(1).and_then(|ppid| ppid.parse().ok()),
        start: fields.get(19).cloned().unwrap_or_default(),
    })
}
