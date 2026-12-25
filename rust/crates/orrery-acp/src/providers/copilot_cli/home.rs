//! Copilot's own profile: what `COPILOT_HOME` may hold, and who may change it.

use orrery_base::node_path::{dirname, join, resolve};
use orrery_base::{OrreryError, Result};
use orrery_js::{json, regexp};
use orrery_sys::fs::{self, Stat};
use serde_json::{Map, Value};

use crate::providers::copilot_windows::windows_profile_problems;
use crate::providers::launch::{EntryKind, custody_problem, ownership, sorted};

/// What may be at the top of `COPILOT_HOME`. Anything else is refused by name.
const PROFILE_ENTRIES: &[(&str, EntryKind)] = &[
    ("config.json", EntryKind::File),
    ("settings.json", EntryKind::File),
    ("settings.json.lock", EntryKind::File),
    ("permissions-config.json", EntryKind::File),
    ("logs", EntryKind::Directory),
    ("session-state", EntryKind::Directory),
    ("session-store.db", EntryKind::File),
    ("session-store.db-wal", EntryKind::File),
    ("session-store.db-shm", EntryKind::File),
    ("session-store.db-journal", EntryKind::File),
    ("installed-plugins", EntryKind::Directory),
    ("command-history-state.json", EntryKind::File),
];
/// `config.json` is managed by Copilot: the first-launch time, and the sign-in when the person
/// ran `copilot login` (the account list, and the token itself when no keychain is available).
/// Any other key, including `trustedFolders`, is refused by name.
const CONFIG_KEYS: &[&str] = &[
    "firstLaunchAt",
    "loggedInUsers",
    "lastLoggedInUser",
    "copilot_tokens",
    "copilotTokens",
];
/// `settings.json` keys that change only how Copilot looks or sounds. Any other is refused.
const SETTINGS_KEYS: &[&str] = &[
    "banner",
    "bannerStyle",
    "beep",
    "beepOnSchedule",
    "notifications",
    "terminalNotifications",
    "compactPaste",
    "copyOnSelect",
    "commandHistoryMaxSize",
    "keepAlive",
    "logLevel",
    "model",
    "autoUpdate",
];

/// A Copilot JSON file whose top level is an object; anything else is refused as unreadable. Copilot
/// writes `//` comment lines at the top of it.
async fn json_object(path: &str) -> Result<Map<String, Value>> {
    let text = fs::read_text(path).await.map_err(OrreryError::foreign)?;
    let json = regexp!(r"^\s*\/\/.*$", "gm").replace(&text, "");
    match json::parse(&json).map_err(OrreryError::foreign)? {
        Value::Object(object) => Ok(object),
        _ => Err(OrreryError::plain("not a JSON object")),
    }
}

/// True when anything in the value would grant: a non-empty list or a true flag, anywhere.
fn holds_grant(value: &Value) -> bool {
    match value {
        Value::Array(list) => !list.is_empty(),
        Value::Bool(flag) => *flag,
        Value::Object(object) => object.values().any(holds_grant),
        Value::Null | Value::Number(_) | Value::String(_) => false,
    }
}

/// Problems with `COPILOT_HOME` as Copilot would start from it. Deny by default: the directory
/// must be Orrery's or the person's alone, and hold only what a fresh or signed-in profile holds,
/// with no saved approvals, trusted folders, hooks, MCP servers, plugins, agents, skills or
/// settings beyond the cosmetic ones. Anything Orrery does not recognise is refused by name,
/// because it cannot tell whether it grants anything.
pub async fn copilot_home_problems(home: &str) -> Vec<String> {
    // Every read below uses `home` as given, the same spelling Copilot receives, so it must
    // already be canonical: resolving it here would inspect one path and launch another.
    let resolved = resolve(&[home]);
    if home != resolved {
        return vec![format!(
            "COPILOT_HOME {home} is not a canonical path; write it as {resolved}"
        )];
    }
    if cfg!(windows) && !is_plain_drive_path(home) {
        return vec![
            "COPILOT_HOME must be a local drive path without alternate streams or trailing dots or spaces".to_owned(),
        ];
    }
    let info = match fs::lstat(home).await {
        Ok(info) => info,
        // Only a confirmed absence is empty, and only where no one else can put a profile in its
        // place before Copilot creates it on first launch.
        Err(error) if error.is("ENOENT") => return enclosing_custody_problems(home).await,
        Err(error) => return vec![format!("COPILOT_HOME {home} cannot be inspected ({})", error.code)],
    };
    let mut problems = ownership(&format!("COPILOT_HOME {home}"), &info, EntryKind::Directory);
    if problems.is_empty() {
        problems.extend(path_custody_problems(dirname(home), home).await);
    }
    if !problems.is_empty() {
        return problems;
    }
    let names = match fs::readdir(home).await {
        Ok(names) => sorted(names),
        Err(error) => return vec![format!("COPILOT_HOME {home} cannot be listed ({})", error.code)],
    };
    for name in names {
        let Some((_, kind)) = PROFILE_ENTRIES.iter().find(|(known, _)| *known == name) else {
            problems.push(format!(
                "COPILOT_HOME holds {name}, which Orrery cannot tell is harmless"
            ));
            continue;
        };
        match entry_problems(&name, &join(&[home, &name]), *kind).await {
            Ok(found) => problems.extend(found),
            Err(_) => problems.push(format!("COPILOT_HOME {name} cannot be read")),
        }
    }
    problems
}

/// `/^[a-z]:\\/i`, with no part that ends in a dot or a space or names an alternate stream.
fn is_plain_drive_path(home: &str) -> bool {
    let Some((drive, rest)) = home.split_at_checked(3) else {
        return false;
    };
    drive.starts_with(|letter: char| letter.is_ascii_alphabetic())
        && drive.ends_with(":\\")
        && !rest
            .split('\\')
            .any(|part| part.ends_with(['.', ' ']) || part.contains(':'))
}

/// What is wrong with one of [`PROFILE_ENTRIES`].
async fn entry_problems(name: &str, path: &str, kind: EntryKind) -> Result<Vec<String>> {
    let info = fs::lstat(path).await.map_err(OrreryError::foreign)?;
    let owned = ownership(&format!("COPILOT_HOME {name}"), &info, kind);
    if !owned.is_empty() {
        return Ok(owned);
    }
    let unknown_keys = |object: &Map<String, Value>, known: &[&str]| {
        object
            .keys()
            .filter(|key| !known.contains(&key.as_str()))
            .map(|key| format!("COPILOT_HOME {name} sets {key}"))
            .collect()
    };
    Ok(match name {
        "installed-plugins" => {
            let plugins = fs::readdir(path).await.map_err(OrreryError::foreign)?;
            match plugins.as_slice() {
                [] => Vec::new(),
                _ => vec!["COPILOT_HOME has installed plugins".to_owned()],
            }
        }
        "config.json" => unknown_keys(&json_object(path).await?, CONFIG_KEYS),
        "settings.json" => unknown_keys(&json_object(path).await?, SETTINGS_KEYS),
        "permissions-config.json" => {
            if holds_grant(&Value::Object(json_object(path).await?)) {
                vec!["COPILOT_HOME permissions-config.json holds saved approvals".to_owned()]
            } else {
                Vec::new()
            }
        }
        _ => Vec::new(),
    })
}

/// Problems with the path to `COPILOT_HOME`: it must be canonical, with no link anywhere on it,
/// so the path checked is the path opened, and no one but the user or root may be able to
/// replace a directory on it and so swap the profile Copilot opens for another. Every directory
/// from the root down to `dir` must belong to the user or to root and be closed to other
/// writers; a root-owned sticky directory such as /tmp counts as closed, because no one else can
/// replace an entry in it. `dir` is the directory that holds the profile, or would hold it, and
/// must exist.
async fn path_custody_problems(dir: &str, home: &str) -> Vec<String> {
    if cfg!(windows) {
        return windows_profile_problems(home, true).await;
    }
    let mut path = dir;
    loop {
        let problem = match fs::lstat(path).await {
            Err(error) => Some(format!("cannot be inspected ({})", error.code)),
            Ok(info) => directory_problem(&info),
        };
        if let Some(problem) = problem {
            return vec![format!("{path}, on the path to COPILOT_HOME {home}, {problem}")];
        }
        if path == dirname(path) {
            return Vec::new();
        }
        path = dirname(path);
    }
}

fn directory_problem(info: &Stat) -> Option<String> {
    if info.is_symbolic_link() {
        return Some("is a symbolic link; give COPILOT_HOME as a path without links".to_owned());
    }
    if !info.is_directory() {
        return Some("is not a directory".to_owned());
    }
    custody_problem(info).map(str::to_owned)
}

/// Problems with where a missing `COPILOT_HOME` would be created. Each missing component must be
/// genuinely absent (a dangling link is refused, since Copilot would follow it), the nearest
/// existing ancestor must be a directory of the current user's that no one else can write to,
/// and the path to it must pass `path_custody_problems`. Otherwise another user could create the
/// profile, or swap the path, between this check and Copilot's first launch.
async fn enclosing_custody_problems(home: &str) -> Vec<String> {
    let mut parent = dirname(home);
    let info = loop {
        match fs::lstat(parent).await {
            Ok(info) => break info,
            Err(error) if error.is("ENOENT") && parent != dirname(parent) => parent = dirname(parent),
            Err(error) => {
                return vec![format!(
                    "COPILOT_HOME {home} does not exist, and {parent}, where it would be created, cannot be inspected \
                     ({})",
                    error.code
                )];
            }
        }
    };
    let what = format!("{parent}, where COPILOT_HOME {home} would be created,");
    let problems = ownership(&what, &info, EntryKind::Directory);
    if !problems.is_empty() {
        return problems;
    }
    if cfg!(windows) {
        return windows_profile_problems(parent, false).await;
    }
    path_custody_problems(parent, home).await
}
