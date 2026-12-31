//! `node:path`, which is [`orrery_base::node_path`], and the two things about a path that only the file
//! calls need.

pub use orrery_base::node_path::*;

/// `path.win32.toNamespacedPath(path)`: the form in which Windows takes a path of any length, and which
/// Node gives it every path in.
pub fn to_namespaced_path(path: &str) -> String {
    if path.is_empty() {
        return String::new();
    }
    let resolved = win32::resolve(&[path]);
    match resolved.as_bytes() {
        [] | [_] | [_, _] => path.to_owned(),
        [b'\\', b'\\', b'?' | b'.', ..] => resolved,
        [b'\\', b'\\', ..] => format!(r"\\?\UNC\{}", &resolved[2..]),
        [letter, b':', b'\\', ..] if letter.is_ascii_alphabetic() => format!(r"\\?\{resolved}"),
        _ => resolved,
    }
}

/// The part of a path that `realpathSync` does not walk: `/`, or on Windows what Node's `splitRootRe`
/// finds, which is a drive or a share with the separators after it.
pub(crate) fn walk_root(path: &str) -> &str {
    if !cfg!(windows) {
        return "/";
    }
    let is_separator = |letter: char| letter == '\\' || letter == '/';
    let bytes = path.as_bytes();
    let share = || {
        let rest = path.strip_prefix(is_separator)?.strip_prefix(is_separator)?;
        let server = rest.find(is_separator).filter(|&end| end > 0)?;
        let share = &rest[server + 1..];
        let length = share.find(is_separator).unwrap_or(share.len());
        (length > 0).then_some(2 + server + 1 + length)
    };
    let end = match bytes {
        [letter, b':', ..] if letter.is_ascii_alphabetic() => 2,
        _ => share().unwrap_or(0),
    };
    let separators = path[end..].len() - path[end..].trim_start_matches(is_separator).len();
    &path[..end + separators]
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What Node 22.24 answered.
    #[test]
    fn namespaced_paths_are_nodes() {
        for (path, node) in [
            ("", ""),
            (r"C:\", r"\\?\C:\"),
            ("C:/a/b/../c", r"\\?\C:\a\c"),
            (r"C:\a\", r"\\?\C:\a"),
            (r"C:\a\..\..\b", r"\\?\C:\b"),
            (r"\\server\share", r"\\?\UNC\server\share\"),
            ("//server/share/a", r"\\?\UNC\server\share\a"),
            (r"\\?\C:\a\..\b", r"\\?\C:\b"),
            (r"\\?\C:\", r"\\?\C:"),
            (r"\\.\pipe\orrery", r"\\.\pipe\orrery"),
            (r"C:\é\ü 😀", r"\\?\C:\é\ü 😀"),
            (r"C:\a:b", r"\\?\C:\a:b"),
        ] {
            assert_eq!(to_namespaced_path(path), node, "{path}");
        }
    }

    #[test]
    fn a_walk_starts_after_the_root() {
        if cfg!(windows) {
            assert_eq!(walk_root(r"C:\a\b"), r"C:\");
            assert_eq!(walk_root(r"\\server\share\a"), r"\\server\share\");
            assert_eq!(walk_root(r"\\?\C:\a"), r"\\?\C:\");
        } else {
            assert_eq!(walk_root("/a/b"), "/");
        }
    }
}
