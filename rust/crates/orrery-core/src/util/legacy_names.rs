//! The names from before the rename to Orrery (0.9). 0.9 read them beside the new ones; since 0.10
//! a person's settings under an old name are not read, and a variable that is ignored is named on
//! stderr. What Orrery itself recorded in a workspace under an old name is used where it is.
//!
//! The old names are marked `rename-keep` so the rename audit allows them.

use std::io::Write as _;
use std::path::{Path, PathBuf};

/// The prefix of every environment variable Orrery reads.
pub const ENV_PREFIX: &str = "ORRERY_";
/// The prefix before the rename. Not read since 0.10.
pub const LEGACY_ENV_PREFIX: &str = "ORCA_"; // rename-keep: named in the warning that it is no longer read

/// Say which variables in `env` are set only under their name from before the rename, and so are
/// ignored. One whose new name is set too is not mentioned: a server's launcher sets both, for the
/// releases on either side of the rename. Names only, never values. Returns those names.
pub fn warn_ignored_legacy_env<'a>(env: impl IntoIterator<Item = &'a str>, warn: impl FnOnce(&str)) -> Vec<String> {
    let names: Vec<&str> = env.into_iter().collect();
    let ignored: Vec<String> = names
        .iter()
        .filter(|name| {
            name.strip_prefix(LEGACY_ENV_PREFIX)
                .is_some_and(|rest| !names.iter().any(|n| n.strip_prefix(ENV_PREFIX) == Some(rest)))
        })
        .map(|name| (*name).to_owned())
        .collect();
    if !ignored.is_empty() {
        warn(&format!(
            "warning: {} ignored: since 0.10 only the {ENV_PREFIX} names are read (docs/UPDATING.md, \"Renaming from ORCA\")", // rename-keep: the section's title
            ignored.join(", ")
        ));
    }
    ignored
}

/// [`warn_ignored_legacy_env`] for this process, on stderr.
pub fn warn_ignored_legacy_process_env() -> Vec<String> {
    let names: Vec<String> = std::env::vars_os()
        .filter_map(|(name, _)| name.into_string().ok())
        .collect();
    warn_ignored_legacy_env(names.iter().map(String::as_str), |message| {
        // A closed standard error must not stop the start.
        let _ = writeln!(std::io::stderr(), "{message}");
    })
}

/// The file to use for `name` in `dir`: `legacy_name` when only that one exists, otherwise `name`.
/// For a workspace's own records that must outlive an update that is rolled back: moved to the new
/// name, the release from before the rename that resumes would not find them. So they are read and
/// written where they are, and a workspace without one gets the current name.
pub fn path_in_place(dir: &Path, name: &str, legacy_name: &str) -> PathBuf {
    let path = dir.join(name);
    let legacy = dir.join(legacy_name);
    if !path.exists() && legacy.exists() {
        legacy
    } else {
        path
    }
}
