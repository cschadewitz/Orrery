//! Orrery's own files, and how a path is resolved to one.

use orrery_base::node_path::{SEP, basename, dirname, is_absolute, join};
use orrery_base::{NodeResult, OrreryError};

use super::PermissionEvalContext;
use crate::file_stat::stat_sync;
use crate::policy_call::PolicyCall;

/// Orrery's own files, which no permission rule can open to an agent (C4-01).
///
/// With no `workspace:` configured, a run's workspace is the config directory, and that holds
/// what decides what an agent may do and who may answer it: the config, the permission
/// sidecar, the store with its key, and `auth/` with an owner token. The default policy allows
/// edits inside the workspace and the sidecar is re-read on every ask, so an agent that could
/// write `{"match":{},"decision":"allow"}` into the sidecar would have every later `execute`
/// approved without anybody being asked.
///
/// So these are checked before the rules, and nothing overrides them — a configured rule, a
/// sidecar rule, the defaults or `default: allow`. Changing them is a person's job, in the
/// config or on the Config surface, never an agent's through a tool call. The ACP session
/// checks its `fs/*` handlers against the same list. An agent's own native tools can still
/// reach these files without asking Orrery at all; the answer to that is keeping the config
/// directory out of every agent root (`workspace:`, `isolateRoots`), and for a hard boundary
/// an operating-system one (ADR 0009).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProtectedPaths {
    /// An agent may read these, but never edit, write, move or delete them.
    pub read_only: Vec<String>,
    /// An agent may not touch these at all, reads included: credentials and key material.
    pub no_access: Vec<String>,
    /// Directories inside a read-only path that are the agent's after all, and so the policy's
    /// to decide — the store's `work/` and `program/`, where Orrery's own workflows have agents
    /// write their deliverables when the store sits in the workspace. Each is placed by its
    /// parent, so a link standing in its place does not carry the rest of the store with it.
    pub agent_areas: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PathAccess {
    Read,
    Write,
    /// A delete, a move or a rename.
    Remove,
}

/// The protected path `path` falls under for this kind of access, or `None` when it is free.
/// `Remove` — a delete or a move — also refuses a directory that holds one, since taking the
/// directory away takes the protected path with it.
///
/// Both sides are compared as the file system resolves them — symlinks followed, and `..` taken
/// from where a link leads rather than from where it was written, the way the agent's own open
/// would — and segment by segment. So a link to `auth/` is `auth/`,
/// `sub/../orrery.permissions.json` is the sidecar, and `.orrery-notes` is not `.orrery`. A relative
/// path is taken against the workspace, as a rule's is; the ACP session always passes one.
///
/// What a path *is* depends on the access (#706 review):
///
/// - a **read** opens what the path leads to, links followed, a link whose target does not
///   exist yet included;
/// - a **remove** (delete, move, rename) acts on the directory entry itself: its directory is
///   resolved, its last name is not. Removing a link to the sidecar removes the link; removing
///   or renaming over a sidecar that *is* a link replaces the sidecar's entry, whatever it
///   points at;
/// - a **write** is both: an open follows the last link, and a write by temporary file and
///   rename replaces the entry. It is refused when either is protected.
///
/// A protected root is held in both forms too, so neither a link standing at a protected name
/// nor what it leads to is free.
///
/// Only "not there yet" is an answer. Any other error resolving either side (no permission,
/// a loop of links, a component that is a file) cannot be shown to be free, so the path is
/// reported as protected: `path` itself is returned.
///
/// This is a decision-time check on names. It is not an operating-system boundary: the files
/// can change between this check and the agent's open, which is ADR 0009's to answer.
pub fn protected_path_for(
    path: &str,
    access: PathAccess,
    protected: Option<&ProtectedPaths>,
    workspace_cwd: Option<&str>,
) -> Option<String> {
    let protected = protected?;
    // Joined as text, not with `join`: that would fold `sub/..` lexically before the links in it are
    // followed.
    let full = if is_absolute(path) {
        path.to_owned()
    } else {
        format!("{}{SEP}{path}", workspace_cwd.filter(|cwd| !cwd.is_empty())?)
    };
    covering(&full, access, protected).unwrap_or_else(|_| Some(path.to_owned()))
}

fn covering(full: &str, access: PathAccess, protected: &ProtectedPaths) -> Result<Option<String>, Unresolvable> {
    let targets = match access {
        PathAccess::Read => vec![path_segments(&physical_path(full, 0)?)],
        PathAccess::Remove => vec![path_segments(&entry_path(full)?)],
        PathAccess::Write => vec![path_segments(&physical_path(full, 0)?), path_segments(&entry_path(full)?)],
    };
    let forms = |root: &str| {
        Ok([
            path_segments(&physical_path(root, 0)?),
            path_segments(&entry_path(root)?),
        ])
    };
    let covers = |guard: &[String], target: &[String]| {
        segments_within(target, guard) || (access == PathAccess::Remove && segments_within(guard, target))
    };
    for root in &protected.no_access {
        if forms(root)?
            .iter()
            .any(|guard| targets.iter().any(|target| covers(guard, target)))
        {
            return Ok(Some(root.clone()));
        }
    }
    if access == PathAccess::Read {
        return Ok(None);
    }
    let areas = protected
        .agent_areas
        .iter()
        .map(|area| Ok(path_segments(&entry_path(area)?)))
        .collect::<Result<Vec<_>, Unresolvable>>()?;
    // An area exempts its enclosing store, never an explicit authority path inside it.
    // Config/sidecar paths may themselves live (or resolve through a link) under work/.
    let exempt = |guard: &[String], target: &[String]| {
        areas
            .iter()
            .any(|area| guard.len() < area.len() && segments_within(area, guard) && segments_within(target, area))
    };
    for root in &protected.read_only {
        if forms(root)?.iter().any(|guard| {
            targets
                .iter()
                .any(|target| covers(guard, target) && !exempt(guard, target))
        }) {
            return Ok(Some(root.clone()));
        }
    }
    Ok(None)
}

/// Whether the existing directory `dir` is the existing directory `root` or below it, both
/// resolved by the file system. False on any doubt: either missing, either not a directory, or
/// any error resolving them. Unlike `protected_path_for`, where "cannot tell" means protected,
/// "cannot tell" here must mean no, because a yes grants something (a cwd inside the workspace).
/// No prospective-file resolution: a directory that does not exist is not inside anything.
pub fn existing_directory_within(dir: &str, root: &str) -> bool {
    let resolved = |path: &str| {
        let real = realpath(path).ok()?;
        stat_sync(&real).ok()?.is_dir().then(|| path_segments(&real))
    };
    match (resolved(dir), resolved(root)) {
        (Some(dir), Some(root)) => segments_within(&dir, &root),
        _ => false,
    }
}

/// Whether `inner` is `outer` or below it, segment by segment.
pub(crate) fn segments_within(inner: &[String], outer: &[String]) -> bool {
    inner.starts_with(outer)
}

/// The first location of a tool call that touches a protected path in a way its kind could.
/// `read` and `search` only look; every other kind — `execute` and `other` included — may
/// change what it touches, so it is held to the stricter list.
pub(super) fn protected_location<'a>(call: &'a PolicyCall, ctx: Option<&PermissionEvalContext>) -> Option<&'a String> {
    let ctx = ctx?;
    let protected = ctx.protected_paths.as_ref()?;
    let access = match call.kind.as_str() {
        "read" | "search" => PathAccess::Read,
        "delete" | "move" => PathAccess::Remove,
        _ => PathAccess::Write,
    };
    call.locations
        .iter()
        .find(|path| protected_path_for(path, access, Some(protected), ctx.workspace_cwd.as_deref()).is_some())
}

/// `path` as the local file system resolves it, links followed (dangling ones included) and the
/// part that does not exist yet appended (#703). `None` when it cannot be resolved for any
/// reason but absence: no permission, a loop of links, a component that is not a directory.
pub fn physical_path_of(path: &str) -> Option<String> {
    physical_path(path, 0).ok()
}

/// How many links `physical_path` follows before giving up, as the kernel's `ELOOP` does.
const MAX_LINK_HOPS: usize = 40;

/// A path that could not be resolved for a reason other than "not there yet".
struct Unresolvable;

/// `realpathSync.native(path)`.
pub(crate) fn realpath(path: &str) -> orrery_base::Result<String> {
    let real = std::fs::canonicalize(path).node("realpath", path)?;
    let real = real
        .into_os_string()
        .into_string()
        .map_err(|_| OrreryError::plain("the path is not text"))?;
    Ok(without_verbatim_prefix(real))
}

/// Windows answers with `\\?\C:\x` or `\\?\UNC\server\share`; Node takes the prefix off.
fn without_verbatim_prefix(path: String) -> String {
    if !cfg!(windows) {
        return path;
    }
    if let Some(unc) = path.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{unc}")
    } else if let Some(plain) = path.strip_prefix(r"\\?\") {
        plain.to_owned()
    } else {
        path
    }
}

/// `path` as the file system resolves it. The part that does not exist yet — a file about to be
/// created — is appended to the deepest ancestor that does, which is what an open of it reaches.
///
/// A link whose target does not exist yet is followed too (#706, B05): `realpath` fails on it,
/// but an open that creates a file follows it and creates the target. Taking the link's own name
/// as "a file about to be created" would let a write through `work/innocent.json ->
/// ../orrery.permissions.json` create the sidecar while being judged a write inside the workspace.
///
/// Fails for anything but absence: no permission, too many links, a component that is not a
/// directory.
fn physical_path(path: &str, hops: usize) -> Result<String, Unresolvable> {
    let mut missing: Vec<&str> = Vec::new();
    let mut head = path;
    let joined = |head: &str, missing: &[&str]| {
        let mut parts = vec![head];
        parts.extend(missing.iter().rev());
        join(&parts)
    };
    loop {
        match realpath(head) {
            Ok(real) => return Ok(joined(&real, &missing)),
            Err(error) if error.errno() != Some("ENOENT") => return Err(Unresolvable),
            Err(_) => {}
        }
        if let Some(link) = link_target(head)? {
            if hops >= MAX_LINK_HOPS {
                return Err(Unresolvable);
            }
            // Joined as text, like the caller's path: the target's own `..` is resolved physically.
            let mut target = if is_absolute(&link) {
                link
            } else {
                format!("{}{SEP}{link}", dirname(head))
            };
            for name in missing.iter().rev() {
                target.push_str(SEP);
                target.push_str(name);
            }
            return physical_path(&target, hops + 1);
        }
        let parent = dirname(head);
        if parent == head {
            return Ok(joined(head, &missing));
        }
        missing.push(basename(head));
        head = parent;
    }
}

/// The directory entry `path` names: its directory resolved, its last name kept as written.
/// A last name of `.` or `..` names no entry of its own, so the whole path is resolved.
fn entry_path(path: &str) -> Result<String, Unresolvable> {
    let (name, parent) = (basename(path), dirname(path));
    if matches!(name, "" | "." | "..") || parent == path {
        return physical_path(path, 0);
    }
    Ok(join(&[&physical_path(parent, 0)?, name]))
}

/// Where the link at `path` points, or `None` when there is no link there.
fn link_target(path: &str) -> Result<Option<String>, Unresolvable> {
    match std::fs::read_link(path).node("readlink", path) {
        Ok(target) => target
            .into_os_string()
            .into_string()
            .map(|target| Some(without_verbatim_prefix(target)))
            .map_err(|_| Unresolvable),
        Err(error) if matches!(error.errno(), Some("ENOENT" | "EINVAL")) => Ok(None),
        Err(_) => Err(Unresolvable),
    }
}

/// Windows and macOS file systems ignore case by default, so a comparison has to as well.
const FOLD_CASE: bool = cfg!(any(windows, target_os = "macos"));

pub(crate) fn path_segments(path: &str) -> Vec<String> {
    split_segments(path, FOLD_CASE)
}

pub(crate) fn split_segments(path: &str, fold_case: bool) -> Vec<String> {
    path.split(|c| c == '/' || (cfg!(windows) && c == '\\'))
        .filter(|segment| !segment.is_empty())
        .map(|segment| {
            if fold_case {
                segment.to_lowercase()
            } else {
                segment.to_owned()
            }
        })
        .collect()
}
