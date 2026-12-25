//! An OpenCode profile on disk: its configuration file, its directories and the paths to them.

use orrery_base::node_path::{dirname, is_absolute, join, resolve};
use orrery_js::json;
use orrery_sys::NodeError;
use orrery_sys::fs::{self, Stat};
use serde_json::Value;

use super::{CONFIG, PERMISSION, open_code_config_problems};
use crate::providers::launch::{EntryKind, Variables, custody_problem, ownership, sorted};

/// What is wrong with the file `OPENCODE_CONFIG` names.
pub(super) async fn config_file_problems(env: &Variables) -> Vec<String> {
    let path = match env.get(CONFIG) {
        Some(path) if is_absolute(path) => path,
        _ => return Vec::new(),
    };
    let what = format!("OPENCODE_CONFIG {path}");
    let text = match owned_text(&what, path, EntryKind::File).await {
        Ok(Ok(text)) => text,
        Ok(Err(problems)) => return problems,
        Err(_) => return vec!["OPENCODE_CONFIG: the file cannot be read".to_owned()],
    };
    match json::parse(&text) {
        Ok(config) => open_code_config_problems(&config, env.get(PERMISSION).map(String::as_str)),
        Err(_) => vec!["OPENCODE_CONFIG: the file is not plain JSON (comments are not supported here)".to_owned()],
    }
}

/// A file's text, once it is the user's own, or what is wrong with whose it is.
async fn owned_text(what: &str, path: &str, kind: EntryKind) -> Result<Result<String, Vec<String>>, NodeError> {
    let problems = ownership(what, &fs::lstat(path).await?, kind);
    if !problems.is_empty() {
        return Ok(Err(problems));
    }
    fs::read_text(path).await.map(Ok)
}

/// What OpenCode may find, and has written for itself, in a profile's own configuration
/// directory. Everything else is refused: a directory there can hold agents and modes with
/// their own permissions, commands that run shell text, tools and plugins, all loaded with no
/// ask, and `--pure` keeps out only plugins.
const PROFILE_CONFIG_FILES: &[&str] = &["config.json", "opencode.json", "opencode.jsonc"];
const PROFILE_DEPENDENCY_ENTRIES: &[(&str, EntryKind)] = &[
    ("package.json", EntryKind::File),
    ("package-lock.json", EntryKind::File),
    ("bun.lock", EntryKind::File),
    (".gitignore", EntryKind::File),
    ("node_modules", EntryKind::Directory),
];

/// Deny by default over OpenCode's per-profile configuration directories (#710): the global one
/// (`$XDG_CONFIG_HOME/opencode`) and `~/.opencode`, which OpenCode always reads. Only the
/// schema-only file OpenCode seeds and the plugin-dependency install it runs in every config
/// directory may be there.
pub async fn open_code_profile_dir_problems(env: &Variables) -> Vec<String> {
    let mut problems = Vec::new();
    for (variable, name) in [("XDG_CONFIG_HOME", "opencode"), ("HOME", ".opencode")] {
        let Some(parent) = env.get(variable).filter(|parent| !parent.is_empty()) else {
            continue;
        };
        let dir = join(&[parent, name]);
        match owned_entries(&dir).await {
            Ok(Ok(entries)) => {
                for entry in sorted(entries) {
                    problems.extend(profile_entry_problems(&entry, &join(&[&dir, &entry])).await);
                }
            }
            Ok(Err(owned)) => problems.extend(owned),
            // Only a confirmed absence counts as empty.
            Err(error) if error.is("ENOENT") => {}
            Err(_) => problems.push(format!("profile: {dir} cannot be read")),
        }
    }
    problems
}

/// What a directory holds, once it is the user's own, or what is wrong with whose it is.
async fn owned_entries(dir: &str) -> Result<Result<Vec<String>, Vec<String>>, NodeError> {
    let problems = ownership(&format!("profile: {dir}"), &fs::lstat(dir).await?, EntryKind::Directory);
    if !problems.is_empty() {
        return Ok(Err(problems));
    }
    fs::readdir(dir).await.map(Ok)
}

async fn profile_entry_problems(entry: &str, path: &str) -> Vec<String> {
    let dependency = PROFILE_DEPENDENCY_ENTRIES.iter().find(|(name, _)| *name == entry);
    if dependency.is_none() && !PROFILE_CONFIG_FILES.contains(&entry) {
        return vec![format!(
            "profile: {path} is not allowed (agents, commands, modes, tools and plugins there run without an ask)"
        )];
    }
    let Ok(info) = fs::lstat(path).await else {
        return vec![format!("profile: {path} cannot be read")];
    };
    let kind = dependency.map_or(EntryKind::File, |(_, kind)| *kind);
    let owned = ownership(&format!("profile: {path}"), &info, kind);
    if !owned.is_empty() || dependency.is_some() {
        return owned;
    }
    let text = fs::read_text(path).await.ok();
    let Some(parsed) = text.and_then(|text| json::parse(&text).ok()) else {
        return vec![format!("profile: {path} is not plain JSON")];
    };
    let keys: Vec<&str> = match &parsed {
        Value::Object(object) => object.keys().map(String::as_str).collect(),
        _ => vec!["?"],
    };
    if keys.iter().all(|key| *key == "$schema") {
        return Vec::new();
    }
    vec![format!(
        "profile: {path} sets {}; keep OpenCode's settings in the OPENCODE_CONFIG file only",
        keys.join(", ")
    )]
}

/// Problems with the path to one of the profile's locations (`what`): from the nearest part of
/// `path` that exists up to the root, nothing may be a link, and every directory must belong to
/// the user or to root and be closed to other writers (a root-owned sticky directory such as
/// /tmp counts as closed). So the path checked is the path OpenCode opens, and no one else can
/// swap a directory on it between Orrery's check and OpenCode's read. A component that is a link,
/// even a dangling one, is refused.
pub async fn open_code_path_custody_problems(path: &str, what: &str) -> Vec<String> {
    if cfg!(windows) {
        return Vec::new();
    }
    // Only a canonical path is the path OpenCode opens; anything else is refused unread.
    if !is_absolute(path) || path != resolve(&[path]) {
        return vec![format!("{what} is not written in canonical form")];
    }
    let mut current = path;
    loop {
        let problem = match fs::lstat(current).await {
            Ok(info) => component_problem(&info, current == path, what),
            Err(error) if error.is("ENOENT") => None,
            Err(error) => Some(format!("cannot be inspected ({})", error.code)),
        };
        if let Some(problem) = problem {
            return vec![format!("{current}, on the path to {what}, {problem}")];
        }
        if current == dirname(current) {
            return Vec::new();
        }
        current = dirname(current);
    }
}

fn component_problem(info: &Stat, leaf: bool, what: &str) -> Option<String> {
    if info.is_symbolic_link() {
        return Some(format!("is a symbolic link; give {what} as a path without links"));
    }
    if !info.is_directory() && !(leaf && info.is_file()) {
        return Some("is not a directory".to_owned());
    }
    custody_problem(info).map(str::to_owned)
}
