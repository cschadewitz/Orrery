//! The trusted target check for plain-language rules (#701, first rollout). The judged lane may only
//! allow a `read` or `search` whose real targets Orrery itself has verified; this is that
//! verification, and its result is what the evaluation slot passes to the judge as `targets_verified`
//! (and as the locations the judge sees).
//!
//! A target is verified only when all of these hold, checked on the file system rather than on the
//! text the agent sent:
//! - the call is a `read` or `search` and names at least one location;
//! - the workspace is an absolute path that exists, and Orrery's protected paths are known (no list,
//!   no verification);
//! - every location exists and is a single regular file. A directory is refused, because verifying a
//!   directory does not verify what a recursive read or search under it would reach; a file with more
//!   than one hard link is refused, because another of its names may sit outside the workspace or
//!   under a protected path where no path check sees it;
//! - containment holds by file-system identity and by text, both: one of the file's real ancestors is
//!   the workspace itself (same device and inode), and the file's real path is the workspace's real
//!   path plus more segments, compared exactly. Case is never folded here: whether a file system
//!   ignores case is a property of the mount, not of the OS, so a target whose real path differs from
//!   the workspace's only by case is refused rather than guessed;
//! - no location is under a protected path for reading: `protected_path_for` (the same check that
//!   denies ahead of every rule), and, on top of it, no real ancestor of the file is a no-access path
//!   by identity, and no real path matches one ignoring case. Protection over-matches on purpose;
//!   containment under-matches on purpose.
//!
//! Only "no such file" while resolving counts as absence. A permission, I/O or identity failure
//! anywhere the check needs evidence (the workspace, a target, any of its ancestors, an existing
//! no-access path) refuses the call as `Unverifiable`.
//!
//! The check runs at decision time, and that is its limit. The allow it can lead to is one-time and
//! the slot re-checks protected paths in the same turn it answers, but a file or link swapped after
//! that, before the agent's own open, is outside what any check on the request can see: that window
//! closes only with Orrery-owned execution (#703), and is why writes and commands stay with the
//! person. Never panics.

use orrery_base::Result;
use orrery_base::node_path::{SEP, dirname, is_absolute, relative};
use orrery_contracts::agents::ProtectedPaths;
use orrery_sys::fs::{Stat, sync};

use crate::file_stat::FileId;
use crate::permissions::{PathAccess, protected_path_for, segments_within, split_segments};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlainRuleTargetRefusal {
    Kind,
    NoLocation,
    TooManyLocations,
    NoWorkspace,
    NoProtectedPaths,
    Missing,
    OutsideWorkspace,
    Protected,
    NotAFile,
    LinkedFile,
    Unverifiable,
}

impl PlainRuleTargetRefusal {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Kind => "kind",
            Self::NoLocation => "no-location",
            Self::TooManyLocations => "too-many-locations",
            Self::NoWorkspace => "no-workspace",
            Self::NoProtectedPaths => "no-protected-paths",
            Self::Missing => "missing",
            Self::OutsideWorkspace => "outside-workspace",
            Self::Protected => "protected",
            Self::NotAFile => "not-a-file",
            Self::LinkedFile => "linked-file",
            Self::Unverifiable => "unverifiable",
        }
    }
}

/// What was verified. A refusal is the `Err` side of `verify_plain_rule_targets`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlainRuleTargets {
    /// Each target's real path, relative to the workspace's real path, `/`-separated. Always files.
    pub locations: Vec<String>,
    /// Each target's file-system identity (`dev:ino`), index-aligned with `locations`: what an
    /// allow based on this check is bound to, so a later check can confirm it is the same file
    /// and not only a file that is still eligible (#702 review).
    pub identities: Vec<String>,
}

/// What the check reads from the file system. Replaced only by tests, to stand in for file systems
/// the host lacks.
pub trait PlainRuleTargetIo {
    /// The real path, every link followed, as the file system spells it. Fails when missing.
    fn realpath(&self, path: &str) -> Result<String>;
    /// Fails when missing. `dev` and `ino` identify the file; `nlink` counts its hard links.
    fn stat(&self, path: &str) -> Result<Stat>;
}

/// The daemon's own file system.
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemTargetIo;

impl PlainRuleTargetIo for SystemTargetIo {
    fn realpath(&self, path: &str) -> Result<String> {
        Ok(sync::realpath_native(path)?)
    }

    fn stat(&self, path: &str) -> Result<Stat> {
        Ok(sync::stat(path)?)
    }
}

const MAX_LOCATIONS: usize = 32;

use PlainRuleTargetRefusal as Refusal;

/// The real path of an existing file or directory; `None` only when resolution itself confirmed it
/// does not exist. A path that resolved and whose metadata then could not be read is incomplete
/// evidence, never absence.
fn real(io: &dyn PlainRuleTargetIo, path: &str) -> Result<Option<String>, Refusal> {
    let resolved = match io.realpath(path) {
        Ok(resolved) => resolved,
        // Only "no such file" is absence; every other failure leaves the question open.
        Err(error) if matches!(error.errno(), Some("ENOENT" | "ENOTDIR")) => return Ok(None),
        Err(_) => return Err(Refusal::Unverifiable),
    };
    stat(io, &resolved)?;
    Ok(Some(resolved))
}

fn stat(io: &dyn PlainRuleTargetIo, path: &str) -> Result<Stat, Refusal> {
    io.stat(path).map_err(|_| Refusal::Unverifiable)
}

/// The identity of an existing file. Any failure, absence included, is unverifiable: the caller knows it exists.
fn identity(io: &dyn PlainRuleTargetIo, path: &str) -> Result<FileId, Refusal> {
    FileId::of(&stat(io, path)?).ok_or(Refusal::Unverifiable)
}

/// The identities of every real ancestor of `path`, nearest first, up to the file system root. All must answer.
fn ancestor_identities(io: &dyn PlainRuleTargetIo, path: &str) -> Result<Vec<FileId>, Refusal> {
    let mut ids = Vec::new();
    let mut dir = dirname(path);
    loop {
        ids.push(identity(io, dir)?);
        let parent = dirname(dir);
        if parent == dir {
            return Ok(ids);
        }
        dir = parent;
    }
}

/// `kind`, `locations`, the workspace and the protected paths are the call's and the session's; `io`
/// is `SystemTargetIo` outside tests.
pub fn verify_plain_rule_targets(
    kind: &str,
    locations: &[String],
    workspace_cwd: Option<&str>,
    protected_paths: Option<&ProtectedPaths>,
    io: &dyn PlainRuleTargetIo,
) -> Result<PlainRuleTargets, PlainRuleTargetRefusal> {
    // `edit` (#701 per-kind switches): one existing file Orrery's own file gate will write, checked against the
    // paths Orrery keeps read-only as well as those it keeps from all access.
    let edit = kind == "edit";
    if !edit && kind != "read" && kind != "search" {
        return Err(Refusal::Kind);
    }
    let access = if edit { PathAccess::Write } else { PathAccess::Read };
    if locations.is_empty() {
        return Err(Refusal::NoLocation);
    }
    if locations.len() > if edit { 1 } else { MAX_LOCATIONS } {
        return Err(Refusal::TooManyLocations);
    }
    let workspace = workspace_cwd
        .filter(|cwd| is_absolute(cwd))
        .ok_or(Refusal::NoWorkspace)?;
    let protected = protected_paths.ok_or(Refusal::NoProtectedPaths)?;
    let root = real(io, workspace)?.ok_or(Refusal::NoWorkspace)?;
    if !stat(io, &root)?.is_directory() {
        return Err(Refusal::NoWorkspace);
    }
    let root_id = identity(io, &root)?;
    let root_segments = split_segments(&root, false);
    // No-access paths, by identity where they exist and by case-folded real path either way.
    let mut guard_ids = Vec::new();
    let mut guard_segments = Vec::new();
    // A write is also kept from every read-only path, by identity and by real path alike.
    let read_only: &[String] = if edit { &protected.read_only } else { &[] };
    for guard in protected.no_access.iter().chain(read_only) {
        if !is_absolute(guard) {
            return Err(Refusal::NoProtectedPaths);
        }
        // A guard that confirmably does not exist still guards by text; one the file system would not answer for
        // leaves the whole check unverified.
        let resolved = real(io, guard)?;
        if let Some(resolved) = &resolved {
            guard_ids.push(identity(io, resolved)?);
        }
        guard_segments.push(split_segments(resolved.as_ref().unwrap_or(guard), true));
    }
    let mut verified = PlainRuleTargets {
        locations: Vec::with_capacity(locations.len()),
        identities: Vec::with_capacity(locations.len()),
    };
    for location in locations {
        if location.is_empty() || location.contains('\0') {
            return Err(Refusal::Missing);
        }
        // Joined as text, not with `join`, so `sub/..` is resolved through any link in it, not folded lexically.
        let written = if is_absolute(location) {
            location.clone()
        } else {
            format!("{workspace}{SEP}{location}")
        };
        let target = real(io, &written)?.ok_or(Refusal::Missing)?;
        let target_segments = split_segments(&target, false);
        let ancestors = ancestor_identities(io, &target)?;
        if !segments_within(&target_segments, &root_segments) {
            return Err(Refusal::OutsideWorkspace);
        }
        if target_segments.len() > root_segments.len() && !ancestors.contains(&root_id) {
            return Err(Refusal::OutsideWorkspace);
        }
        let target_id = identity(io, &target)?;
        let folded = split_segments(&target, true);
        if protected_path_for(&target, access, Some(protected), Some(workspace)).is_some()
            || guard_ids.contains(&target_id)
            || ancestors.iter().any(|id| guard_ids.contains(id))
            || guard_segments.iter().any(|guard| segments_within(&folded, guard))
        {
            return Err(Refusal::Protected);
        }
        let stats = stat(io, &target)?;
        if !stats.is_file() {
            return Err(Refusal::NotAFile);
        }
        if stats.nlink != 1 {
            return Err(Refusal::LinkedFile);
        }
        let within = relative(&root, &target);
        verified.locations.push(within.replace(SEP, "/"));
        verified.identities.push(target_id.to_string());
    }
    Ok(verified)
}
