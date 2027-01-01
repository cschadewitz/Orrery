//! What Cline would load from disk for one launch: hooks, plugins, MCP servers and settings, and
//! whose they are.

use orrery_base::node_path::{SEP, dirname, join, resolve};
use orrery_js::json;
use orrery_sys::fs::{Stat, sync};
use orrery_sys::{NodeError, process};
use serde_json::Value;

use crate::providers::launch::{EntryKind, others_can_write, sorted};

/// Directories and files Cline loads code or servers from, for this launch.
pub struct ClineLoadPaths {
    pub hook_dirs: Vec<String>,
    pub plugin_dirs: Vec<String>,
    pub mcp_settings: String,
    /// Directories a Cline edit must not write into, so it cannot plant code for a later session.
    pub read_only: Vec<String>,
    /// Cline keeps provider keys and OAuth tokens here in plain files.
    pub no_access: Vec<String>,
}

pub fn cline_load_paths(config_dir: &str, cwd: &str, home: &str) -> ClineLoadPaths {
    let workspaces = workspace_chain(cwd);
    let mut hook_dirs = vec![
        join(&[home, "Documents", "Cline", "Hooks"]),
        join(&[config_dir, "hooks"]),
    ];
    let mut plugin_dirs = vec![
        join(&[home, "Documents", "Cline", "Plugins"]),
        join(&[home, ".agents", "plugins"]),
        join(&[config_dir, "plugins"]),
    ];
    let mut read_only = vec![join(&[home, "Documents", "Cline"]), join(&[home, ".agents"])];
    for workspace in &workspaces {
        hook_dirs.push(join(&[workspace, ".clinerules", "hooks"]));
        hook_dirs.push(join(&[workspace, ".cline", "hooks"]));
        plugin_dirs.push(join(&[workspace, ".cline", "plugins"]));
        read_only.push(join(&[workspace, ".cline"]));
        read_only.push(join(&[workspace, ".clinerules"]));
    }
    ClineLoadPaths {
        hook_dirs,
        plugin_dirs,
        mcp_settings: join(&[config_dir, "data", "settings", "cline_mcp_settings.json"]),
        read_only,
        no_access: vec![config_dir.to_owned()],
    }
}

/// `cwd` and each parent up to the nearest one holding `.git` (Cline's workspace root), inclusive.
fn workspace_chain(cwd: &str) -> Vec<String> {
    let start = resolve(&[cwd]);
    let mut chain = vec![start.clone()];
    let mut dir = start.clone();
    loop {
        if sync::exists(join(&[&dir, ".git"])) {
            return chain;
        }
        let parent = dirname(&dir).to_owned();
        if parent == dir {
            // Without a `.git` above, Cline's workspace is `cwd` itself.
            return vec![start];
        }
        chain.push(parent.clone());
        dir = parent;
    }
}

/// What is at a path, as Cline would find it. Only a missing entry counts as absent.
enum Entry {
    Absent,
    Present(Stat),
    Unreadable(NodeError),
}

fn is_missing(error: &NodeError) -> bool {
    error.is("ENOENT") || error.is("ENOTDIR")
}

fn entry_at(path: &str) -> Entry {
    match sync::stat(path) {
        Ok(info) => Entry::Present(info),
        Err(error) if is_missing(&error) => Entry::Absent,
        Err(error) => Entry::Unreadable(error),
    }
}

/// A problem unless `dir` is positively absent or an empty directory Orrery could list.
fn load_dir_problem(dir: &str, what: &str) -> Option<String> {
    let unchecked = |error: &NodeError| format!("files: {dir} cannot be checked for Cline {what} ({error})");
    let info = match entry_at(dir) {
        Entry::Absent => return None,
        Entry::Unreadable(error) => return Some(unchecked(&error)),
        Entry::Present(info) => info,
    };
    if !info.is_directory() {
        return Some(format!(
            "files: {dir} is where Cline looks for {what} and is not a directory; remove it"
        ));
    }
    match sync::readdir(dir) {
        Ok(entries) if entries.is_empty() => None,
        Ok(_) => Some(format!(
            "files: {dir} holds Cline {what}, which run without asking Orrery"
        )),
        Err(error) => Some(unchecked(&error)),
    }
}

/// The path with every link resolved; for a missing tail, its nearest existing parent's real path
/// plus the rest.
fn canonical(path: &str) -> String {
    let resolved = resolve(&[path]);
    if let Ok(real) = sync::realpath_native(&resolved) {
        return real;
    }
    let parent = dirname(&resolved);
    if parent == resolved {
        return resolved;
    }
    let rest = resolved[parent.len()..].trim_start_matches(SEP);
    join(&[&canonical(parent), rest])
}

fn within(path: &str, dir: &str) -> bool {
    path == dir
        || path
            .strip_prefix(dir)
            .is_some_and(|rest| dir.ends_with(SEP) || rest.starts_with(SEP))
}

/// Each recognised entry of Cline's config directory must be what it is named as (a directory
/// or a regular file), not a link to somewhere Orrery did not check, and on POSIX belong to the
/// user Orrery runs as and be writable by nobody else, so no other account can change what Cline
/// loads between Orrery's check and Cline's read. A missing entry is skipped; anything that cannot
/// be inspected is refused.
fn entry_problem(path: &str, kind: EntryKind) -> Option<String> {
    let info = match sync::lstat(path) {
        Ok(info) => info,
        Err(error) if is_missing(&error) => return None,
        Err(error) => return Some(format!("files: {path} cannot be checked ({error})")),
    };
    if info.is_symbolic_link() {
        let own = match kind {
            EntryKind::Directory => "directories",
            EntryKind::File => "files",
        };
        return Some(format!(
            "files: {path} is a link; Cline's config must hold its own {own}, not links"
        ));
    }
    if !kind.is(&info) {
        return Some(format!("files: {path} is not a {}", kind.as_str()));
    }
    let uid = process::getuid()?;
    if info.uid != uid {
        return Some(format!(
            "files: {path} belongs to another user; Cline's config must be yours alone"
        ));
    }
    others_can_write(&info)
        .then(|| format!("files: {path} is writable by other users; make it writable by you alone (chmod go-w)"))
}

/// Hooks, plugins and Cline-configured MCP servers present for this launch.
pub fn cline_file_problems(config_dir: &str, cwd: &str, home: &str) -> Vec<String> {
    // What Orrery inspects must be exactly what Cline receives: its config directory, and the home
    // and directory it discovers hooks, plugins and the workspace from. A path with a link on it,
    // or written any other way than its real path, is refused before anything is inspected.
    let named = [
        ("--config", config_dir, "give --config"),
        ("HOME", home, "set HOME to"),
        ("the session directory", cwd, "start the session in"),
    ];
    let noncanonical: Vec<String> = named
        .into_iter()
        .filter_map(|(what, path, fix)| {
            let real = canonical(path);
            (real != path).then(|| {
                format!(
                    "files: {what} {path} is not a real path (it is {real}); {fix} its real path, with no link on it"
                )
            })
        })
        .collect();
    if !noncanonical.is_empty() {
        return noncanonical;
    }
    let paths = cline_load_paths(config_dir, cwd, home);
    let mut problems = Vec::new();
    let default_dir = join(&[home, ".cline"]);
    let shared = canonical(&default_dir);
    if within(config_dir, &shared) || within(&shared, config_dir) {
        problems.push(format!(
            "files: {config_dir} is Cline's own default directory ({default_dir}), shared with Cline run outside \
             Orrery; give Orrery's Cline a directory of its own"
        ));
    }
    // The workspace is Cline's: from the session directory up to the repository root that holds it.
    if let Some(root) = workspace_chain(cwd).last()
        && within(config_dir, root)
    {
        problems.push(format!(
            "files: {config_dir} is inside the workspace ({root}); keep Cline's config directory outside it"
        ));
    }
    problems.extend(cline_config_dir_problems(config_dir));
    problems.extend(paths.hook_dirs.iter().filter_map(|dir| load_dir_problem(dir, "hooks")));
    problems.extend(
        paths
            .plugin_dirs
            .iter()
            .filter_map(|dir| load_dir_problem(dir, "plugins")),
    );
    let settings = &paths.mcp_settings;
    // Unreadable is treated as configured.
    if !matches!(entry_at(settings), Entry::Absent) && configured_servers(settings).is_none_or(|servers| servers > 0) {
        problems.push(format!(
            "files: {settings} configures MCP servers for Cline, or cannot be read; Orrery does not see them, so \
             remove them"
        ));
    }
    problems
}

/// `JSON.parse(readFileSync(path, "utf8"))`; `null` counts as unreadable, as nothing can be read
/// from it.
fn read_json(path: &str) -> Option<Value> {
    let text = sync::read_text(path).ok()?;
    json::parse(&text).ok().filter(|value| !value.is_null())
}

/// How many MCP servers a Cline settings file configures, or `None` when it cannot be read.
fn configured_servers(path: &str) -> Option<usize> {
    Some(match read_json(path)?.get("mcpServers") {
        Some(Value::Object(servers)) => servers.len(),
        Some(Value::Array(servers)) => servers.len(),
        _ => 0,
    })
}

/// What Cline's config directory may hold: its state under `data`, and nothing else.
const CONFIG_DIR_ENTRIES: &[&str] = &["data"];
/// The settings files Orrery reads before a start. Any other file there is refused.
const SETTINGS_FILES: &[&str] = &["providers.json", GLOBAL_SETTINGS, "cline_mcp_settings.json"];
const GLOBAL_SETTINGS: &str = "global-settings.json";

/// Cline's config directory, deny by default. Cline reads rules, skills, workflows, agent
/// definitions, hooks, plugins, cron and task specs from beside `data`; Orrery accepts only `data`
/// there, only the settings files it knows inside `data/settings`, and refuses a global
/// `toolAutoApprove`.
pub fn cline_config_dir_problems(config_dir: &str) -> Vec<String> {
    let Ok(entries) = sync::readdir(config_dir) else {
        return vec![format!(
            "files: Cline's config directory {config_dir} cannot be read; create it and sign in with cline auth --config"
        )];
    };
    let mut problems: Vec<String> = sorted(entries)
        .iter()
        .filter(|entry| !CONFIG_DIR_ENTRIES.contains(&entry.as_str()))
        .map(|entry| {
            format!(
                "files: {} is not something Orrery lets Cline load; remove it",
                join(&[config_dir, entry])
            )
        })
        .collect();
    let data = join(&[config_dir, "data"]);
    let settings = join(&[&data, "settings"]);
    let mut files = Vec::new();
    match entry_at(&settings) {
        Entry::Absent => {}
        Entry::Unreadable(error) => problems.push(format!("files: {settings} cannot be checked ({error})")),
        Entry::Present(_) => match sync::readdir(&settings) {
            Ok(names) => files = names,
            Err(error) => problems.push(format!("files: {settings} cannot be listed ({error})")),
        },
    }
    let known = |file: &&String| SETTINGS_FILES.contains(&file.as_str());
    for dir in [config_dir, &data, &settings] {
        problems.extend(entry_problem(dir, EntryKind::Directory));
    }
    for file in files.iter().filter(known) {
        problems.extend(entry_problem(&join(&[&settings, file]), EntryKind::File));
    }
    let files = sorted(files);
    for file in files.iter().filter(|file| !known(file)) {
        problems.push(format!(
            "files: {} is a Cline setting Orrery does not check; remove it",
            join(&[&settings, file])
        ));
    }
    if files.iter().any(|file| file == GLOBAL_SETTINGS) {
        let path = join(&[&settings, GLOBAL_SETTINGS]);
        // Unreadable is treated as on.
        let auto_approve =
            read_json(&path).is_none_or(|parsed| parsed.get("toolAutoApprove") == Some(&Value::Bool(true)));
        if auto_approve {
            problems.push(format!("files: {path} turns toolAutoApprove on; turn it off"));
        }
    }
    problems
}
