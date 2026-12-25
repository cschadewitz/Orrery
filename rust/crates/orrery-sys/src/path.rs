//! Node's `path` module.
//!
//! Paths reach refusals, hashes, stored records and comparisons as strings, so they must be joined and
//! resolved exactly the way Node does it: `std::path` keeps `..`, keeps repeated separators, and treats
//! Windows devices differently. The functions here are a port of `lib/path.js` of the Node release the
//! daemon ships with, and are checked against it with recorded vectors.
//!
//! The functions at this level are the ones of the platform the daemon runs on, like `import path from
//! "node:path"`. [`posix`] and [`win32`] are always there, as `path.posix` and `path.win32` are.

pub mod posix;
pub mod win32;

#[cfg(not(windows))]
use posix as host;
#[cfg(windows)]
use win32 as host;

pub use host::{DELIMITER, SEP};

/// What `path.parse` returns.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ParsedPath {
    pub root: String,
    pub dir: String,
    pub base: String,
    pub ext: String,
    pub name: String,
}

/// `path.join(a, b)`. For another number of parts use [`join_all`].
pub fn join(a: impl AsRef<str>, b: impl AsRef<str>) -> String {
    host::join_all(&[a.as_ref(), b.as_ref()])
}

/// `path.join(...parts)`.
pub fn join_all(parts: &[&str]) -> String {
    host::join_all(parts)
}

/// `path.resolve(path)`. For several parts use [`resolve_all`].
pub fn resolve(path: impl AsRef<str>) -> String {
    host::resolve_all(&[path.as_ref()])
}

/// `path.resolve(...parts)`.
pub fn resolve_all(parts: &[&str]) -> String {
    host::resolve_all(parts)
}

/// `path.normalize(path)`.
pub fn normalize(path: impl AsRef<str>) -> String {
    host::normalize(path.as_ref())
}

/// `path.isAbsolute(path)`.
pub fn is_absolute(path: impl AsRef<str>) -> bool {
    host::is_absolute(path.as_ref())
}

/// `path.relative(from, to)`.
pub fn relative(from: impl AsRef<str>, to: impl AsRef<str>) -> String {
    host::relative(from.as_ref(), to.as_ref())
}

/// `path.dirname(path)`.
pub fn dirname(path: impl AsRef<str>) -> String {
    host::dirname(path.as_ref())
}

/// `path.basename(path)`. To drop an extension use [`basename_without`].
pub fn basename(path: impl AsRef<str>) -> String {
    host::basename(path.as_ref(), None)
}

/// `path.basename(path, suffix)`.
pub fn basename_without(path: impl AsRef<str>, suffix: impl AsRef<str>) -> String {
    host::basename(path.as_ref(), Some(suffix.as_ref()))
}

/// `path.extname(path)`.
pub fn extname(path: impl AsRef<str>) -> String {
    host::extname(path.as_ref())
}

/// `path.parse(path)`.
pub fn parse(path: impl AsRef<str>) -> ParsedPath {
    host::parse(path.as_ref())
}

/// `path.toNamespacedPath(path)`.
pub fn to_namespaced_path(path: impl AsRef<str>) -> String {
    host::to_namespaced_path(path.as_ref())
}

/// `process.cwd()`. Empty when the working directory is gone, which makes `resolve` answer a relative
/// path, as Node's own code allows for.
fn cwd() -> String {
    std::env::current_dir()
        .map(|dir| dir.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// The byte at `index`, or `None` past the end, as `charCodeAt` answers `NaN`.
fn at(path: &[u8], index: usize) -> Option<u8> {
    path.get(index).copied()
}

fn utf16_len(text: &str) -> usize {
    text.encode_utf16().count()
}

/// Resolves `.` and `..` elements in a path with directory names.
///
/// Every byte this looks for is ASCII, so walking UTF-8 bytes finds the same places Node finds walking
/// UTF-16 units, and every cut falls on a character boundary.
fn normalize_string(path: &str, allow_above_root: bool, separator: char, is_separator: fn(u8) -> bool) -> String {
    let bytes = path.as_bytes();
    let mut res = String::new();
    let mut last_segment_length: usize = 0;
    let mut last_slash: isize = -1;
    let mut dots: i32 = 0;
    let mut code: u8 = 0;
    for i in 0..=bytes.len() {
        if let Some(byte) = at(bytes, i) {
            code = byte;
        } else if is_separator(code) {
            break;
        } else {
            code = b'/';
        }
        let position = i as isize;
        if is_separator(code) {
            if last_slash == position - 1 || dots == 1 {
                // Nothing between two separators, or a single dot.
            } else if dots == 2 {
                if res.len() < 2 || last_segment_length != 2 || !res.ends_with("..") {
                    if res.len() > 2 {
                        match res.len().checked_sub(last_segment_length + 1) {
                            None => {
                                res.clear();
                                last_segment_length = 0;
                            }
                            Some(last_slash_index) => {
                                res.truncate(last_slash_index);
                                last_segment_length = match res.rfind(separator) {
                                    Some(found) => res.len() - 1 - found,
                                    None => res.len(),
                                };
                            }
                        }
                        last_slash = position;
                        dots = 0;
                        continue;
                    } else if !res.is_empty() {
                        res.clear();
                        last_segment_length = 0;
                        last_slash = position;
                        dots = 0;
                        continue;
                    }
                }
                if allow_above_root {
                    if !res.is_empty() {
                        res.push(separator);
                    }
                    res.push_str("..");
                    last_segment_length = 2;
                }
            } else {
                let segment = &path[(last_slash + 1) as usize..i];
                if !res.is_empty() {
                    res.push(separator);
                }
                res.push_str(segment);
                last_segment_length = segment.len();
            }
            last_slash = position;
            dots = 0;
        } else if code == b'.' && dots != -1 {
            dots += 1;
        } else {
            dots = -1;
        }
    }
    res
}

/// The part of `basename` that is the same for both kinds of path: `start` is where the name may begin.
fn basename_from(path: &str, suffix: Option<&str>, start: usize, is_separator: fn(u8) -> bool) -> String {
    let bytes = path.as_bytes();
    let mut start = start;
    let mut end: Option<usize> = None;
    let mut matched_slash = true;
    if let Some(suffix) = suffix.filter(|suffix| !suffix.is_empty() && utf16_len(suffix) <= utf16_len(path)) {
        if suffix == path {
            return String::new();
        }
        let wanted = suffix.as_bytes();
        // How many bytes of the suffix are still to be matched, from its end. `None` once it is decided.
        let mut left: Option<usize> = Some(wanted.len());
        let mut first_non_slash_end: Option<usize> = None;
        for i in (start..bytes.len()).rev() {
            let code = bytes[i];
            if is_separator(code) {
                if !matched_slash {
                    start = i + 1;
                    break;
                }
            } else {
                if first_non_slash_end.is_none() {
                    // Remembered in case the extension ends up not matching.
                    matched_slash = false;
                    first_non_slash_end = Some(i + 1);
                }
                if let Some(remaining) = left {
                    if code == wanted[remaining - 1] {
                        left = if remaining == 1 { None } else { Some(remaining - 1) };
                        if left.is_none() {
                            end = Some(i);
                        }
                    } else {
                        // The extension does not match, so the result is the entire component.
                        left = None;
                        end = first_non_slash_end;
                    }
                }
            }
        }
        let end = if end == Some(start) { first_non_slash_end } else { end };
        // `slice(start, -1)` cannot happen here: `end` is only `None` when nothing was decided, and then
        // Node uses the length of the path.
        let end = end.unwrap_or(bytes.len());
        return if start < end {
            path[start..end].to_owned()
        } else {
            String::new()
        };
    }
    for i in (start..bytes.len()).rev() {
        if is_separator(bytes[i]) {
            if !matched_slash {
                start = i + 1;
                break;
            }
        } else if end.is_none() {
            matched_slash = false;
            end = Some(i + 1);
        }
    }
    match end {
        None => String::new(),
        Some(end) => path[start..end].to_owned(),
    }
}

/// Where the last component of a path starts and ends, and where its extension starts.
struct LastPart {
    start: usize,
    end: Option<usize>,
    dot: Option<usize>,
}

/// Finds the last component and its extension, looking no further back than `from`. `part` is the start
/// the component has when no separator is found.
fn last_part(path: &str, from: usize, part: usize, is_separator: fn(u8) -> bool) -> LastPart {
    let bytes = path.as_bytes();
    let mut start_dot: Option<usize> = None;
    let mut start_part = part;
    let mut end: Option<usize> = None;
    let mut matched_slash = true;
    // The characters, if any, seen before the first dot and after any path separator.
    let mut pre_dot_state = 0;
    for i in (from..bytes.len()).rev() {
        let code = bytes[i];
        if is_separator(code) {
            if !matched_slash {
                start_part = i + 1;
                break;
            }
            continue;
        }
        if end.is_none() {
            matched_slash = false;
            end = Some(i + 1);
        }
        if code == b'.' {
            if start_dot.is_none() {
                start_dot = Some(i);
            } else if pre_dot_state != 1 {
                pre_dot_state = 1;
            }
        } else if start_dot.is_some() {
            // A character that is neither a dot nor a separator before the dot: likely an extension.
            pre_dot_state = -1;
        }
    }
    let dot = match (start_dot, end) {
        (Some(dot), Some(end)) => {
            // Nothing but dots before the dot, or the component is exactly `..`.
            let none = pre_dot_state == 0 || (pre_dot_state == 1 && dot + 1 == end && dot == start_part + 1);
            if none { None } else { Some(dot) }
        }
        _ => None,
    };
    LastPart {
        start: start_part,
        end,
        dot,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    /// The functions of one kind of path.
    struct Kind {
        normalize: fn(&str) -> String,
        is_absolute: fn(&str) -> bool,
        dirname: fn(&str) -> String,
        basename: fn(&str, Option<&str>) -> String,
        extname: fn(&str) -> String,
        parse: fn(&str) -> ParsedPath,
        join: fn(&[&str]) -> String,
        resolve: fn(&[&str]) -> String,
        relative: fn(&str, &str) -> String,
        namespaced: fn(&str) -> String,
    }

    fn text(value: &Value) -> &str {
        value.as_str().unwrap()
    }

    fn list(value: &Value) -> &[Value] {
        value.as_array().unwrap()
    }

    fn check(name: &str, kind: &Kind) {
        let recorded: Value = include_str!("../../../vectors/sys/path.json").parse().unwrap();
        let recorded = &recorded[name];
        let suffixes = list(&recorded["suffixes"]);
        let mut checked = 0;
        let mut same = |what: &str, given: &str, ours: &str, node: &str| {
            assert_eq!(ours, node, "{name} {what} of {given:?}");
            checked += 1;
        };
        for entry in list(&recorded["one"]) {
            let path = text(&entry["path"]);
            same("normalize", path, &(kind.normalize)(path), text(&entry["normalize"]));
            assert_eq!(
                (kind.is_absolute)(path),
                entry["absolute"].as_bool().unwrap(),
                "{name} {path:?}"
            );
            same("dirname", path, &(kind.dirname)(path), text(&entry["dirname"]));
            same("basename", path, &(kind.basename)(path, None), text(&entry["basename"]));
            same("extname", path, &(kind.extname)(path), text(&entry["extname"]));
            for (suffix, node) in suffixes.iter().zip(list(&entry["without"])) {
                let given = format!("{path} without {}", text(suffix));
                same(
                    "basename",
                    &given,
                    &(kind.basename)(path, Some(text(suffix))),
                    text(node),
                );
            }
            let parsed = (kind.parse)(path);
            let node = &entry["parse"];
            same("parse root", path, &parsed.root, text(&node["root"]));
            same("parse dir", path, &parsed.dir, text(&node["dir"]));
            same("parse base", path, &parsed.base, text(&node["base"]));
            same("parse ext", path, &parsed.ext, text(&node["ext"]));
            same("parse name", path, &parsed.name, text(&node["name"]));
        }
        for case in list(&recorded["join"]) {
            let parts = [text(&case[0]), text(&case[1])];
            same("join", &format!("{parts:?}"), &(kind.join)(&parts), text(&case[2]));
        }
        for case in list(&recorded["join3"]) {
            let parts: Vec<&str> = list(&case[0]).iter().map(text).collect();
            same("join", &format!("{parts:?}"), &(kind.join)(&parts), text(&case[1]));
        }
        for case in list(&recorded["resolve"]) {
            let parts = [text(&case[0]), text(&case[1])];
            same(
                "resolve",
                &format!("{parts:?}"),
                &(kind.resolve)(&parts),
                text(&case[2]),
            );
        }
        for case in list(&recorded["relative"]) {
            let parts = [text(&case[0]), text(&case[1])];
            same(
                "relative",
                &format!("{parts:?}"),
                &(kind.relative)(parts[0], parts[1]),
                text(&case[2]),
            );
        }
        for case in list(&recorded["namespaced"]) {
            same(
                "namespaced",
                text(&case[0]),
                &(kind.namespaced)(text(&case[0])),
                text(&case[1]),
            );
        }
        assert!(checked > 4000, "only {checked} answers were compared");
    }

    #[test]
    fn posix_paths_are_nodes() {
        check(
            "posix",
            &Kind {
                normalize: posix::normalize,
                is_absolute: posix::is_absolute,
                dirname: posix::dirname,
                basename: posix::basename,
                extname: posix::extname,
                parse: posix::parse,
                join: posix::join_all,
                resolve: posix::resolve_all,
                relative: posix::relative,
                namespaced: posix::to_namespaced_path,
            },
        );
    }

    #[test]
    fn windows_paths_are_nodes() {
        check(
            "win32",
            &Kind {
                normalize: win32::normalize,
                is_absolute: win32::is_absolute,
                dirname: win32::dirname,
                basename: win32::basename,
                extname: win32::extname,
                parse: win32::parse,
                join: win32::join_all,
                resolve: win32::resolve_all,
                relative: win32::relative,
                namespaced: win32::to_namespaced_path,
            },
        );
    }

    #[test]
    fn a_relative_path_resolves_from_the_working_directory() {
        let cwd = std::env::current_dir().unwrap().to_string_lossy().into_owned();
        assert_eq!(resolve(""), cwd);
        assert_eq!(resolve("."), cwd);
        assert_eq!(resolve("a/../b"), join(&cwd, "b"));
        assert_eq!(resolve_all(&[]), cwd);
        assert_eq!(relative("a", "a/b"), "b");
    }
}
