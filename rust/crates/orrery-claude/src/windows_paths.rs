//! Which file paths Orrery can check on Windows (#1803).
//!
//! Windows opens one file under many spellings, and some of them do not name, to Orrery's path
//! checks, the file the tool would open: `/c/repo/x` (Git Bash's form, which Claude Code reads as
//! `C:\repo\x` and Windows as a folder `c` on the current drive), a drive-relative `C:x`, a stream
//! or short-cut of a protected file (`rules.json::$DATA`, `rules.json.`), a device path
//! (`\\?\C:\…`) or this computer's own disk through a share (`\\localhost\C$\…`). A rule or a
//! protected path would then be compared with another file. A file tool's call is decided only for
//! a path spelled plainly: on a lettered drive, or on a share one of the session's own directories
//! is on. Anything else is refused, and the model is told to spell it out.

use std::collections::HashSet;

use orrery_base::node_path::win32;

/// The share (`\\server\share\`) a path is on, lower-cased, or `None` for a path on none. Only a device path can
/// end without the last backslash, which `normalize` gives every share.
fn share_of(path: &str) -> Option<String> {
    let path = win32::normalize(path);
    let (server, rest) = path.strip_prefix(r"\\")?.split_once('\\')?;
    let share = rest.split_inclusive('\\').next()?;
    (!server.is_empty() && share != r"\").then(|| format!(r"\\{server}\{share}").to_lowercase())
}

/// The shares the session's directories are on, as written and as Windows resolves them.
pub fn windows_session_shares<'a>(dirs: impl IntoIterator<Item = &'a str>) -> HashSet<String> {
    let mut shares = HashSet::new();
    for dir in dirs {
        shares.extend(share_of(dir));
        // Not there: only its own spelling counts.
        if let Some(real) = std::fs::canonicalize(dir)
            .ok()
            .and_then(|real| real.to_str().map(plain))
        {
            shares.extend(share_of(&real));
        }
    }
    shares
}

/// Without the `\\?\` that `canonicalize` puts before a path and Node's `realpath.native` takes off.
fn plain(path: &str) -> String {
    match path.strip_prefix(r"\\?\UNC\") {
        Some(share) => format!(r"\\{share}"),
        None => path.strip_prefix(r"\\?\").unwrap_or(path).to_owned(),
    }
}

/// Whether `path`, absolute as a tool would open it, is spelled so that Orrery checks that very file.
pub fn windows_path_checkable(path: &str, shares: &HashSet<String>) -> bool {
    let rest = match path.as_bytes() {
        [letter, b':', b'\\' | b'/', ..] if letter.is_ascii_alphabetic() => &path[3..],
        _ if share_of(path).is_some_and(|share| shares.contains(&share)) => path,
        _ => return false,
    };
    if rest.contains([':', '\0']) {
        return false;
    }
    // Windows drops a trailing dot or space from a name, so `x.` opens `x`; Claude Code reads `~` as
    // the home folder.
    rest.split(['\\', '/'])
        .all(|s| s == "." || s == ".." || (s != "~" && !s.ends_with(['.', ' '])))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::testing::answer;

    #[test]
    fn checks_only_plainly_spelled_paths() {
        orrery_vectors::load("claude/windows-paths.checkable").check(|case| {
            let input = orrery_js::json::parse(&case.input).unwrap();
            let shares = input["shares"]
                .as_array()
                .unwrap()
                .iter()
                .map(|s| s.as_str().unwrap().to_owned());
            answer(Some(json!(windows_path_checkable(
                input["path"].as_str().unwrap(),
                &shares.collect()
            ))))
        });
        orrery_vectors::load("claude/windows-paths.shares").check(|case| {
            let input = orrery_js::json::parse(&case.input).unwrap();
            let dirs = input.as_array().unwrap().iter().map(|d| d.as_str().unwrap());
            let mut shares: Vec<_> = windows_session_shares(dirs).into_iter().collect();
            shares.sort();
            answer(Some(json!(shares)))
        });
    }

    #[test]
    fn a_resolved_directory_is_read_as_node_spells_it() {
        assert_eq!(plain(r"\\?\UNC\server\share\x"), r"\\server\share\x");
        assert_eq!(plain(r"\\?\C:\x"), r"C:\x");
        assert_eq!(plain(r"C:\x"), r"C:\x");
    }
}
