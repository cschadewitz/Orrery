//! `node:path` over `&str`: the exact text Node's functions give, for both platforms.
//!
//! `std::path` normalises nothing and joins differently, and a great deal of what Orrery compares,
//! stores and prints is the text these functions return. `posix` and `win32` are always there;
//! the functions at the top are the platform's own, as the default export is in Node.

#[cfg(not(windows))]
pub use posix::{SEP, basename, dirname, extname, is_absolute, join, normalize, relative, resolve};
#[cfg(windows)]
pub use win32::{SEP, basename, dirname, extname, is_absolute, join, normalize, relative, resolve};

/// `process.cwd()`, or `""` when it is gone.
fn cwd() -> String {
    std::env::current_dir()
        .map(|dir| dir.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// Node's `normalizeString`: resolves `.` and `..` by segment.
fn normalize_string(path: &str, above_root: bool, sep: &str, is_sep: fn(char) -> bool) -> String {
    let mut out: Vec<&str> = Vec::new();
    for segment in path.split(is_sep) {
        match segment {
            "" | "." => {}
            ".." => match out.last() {
                Some(&last) if last != ".." => {
                    out.pop();
                }
                _ if above_root => out.push(".."),
                _ => {}
            },
            _ => out.push(segment),
        }
    }
    out.join(sep)
}

/// The last component, trailing separators aside. `from` is where the component may start.
fn last_component(path: &str, from: usize, is_sep: fn(char) -> bool) -> &str {
    let trimmed = path[from..].trim_end_matches(is_sep);
    trimmed.rsplit(is_sep).next().unwrap_or("")
}

/// `basename(path, suffix)`. `from` is where the component may start.
fn without_suffix<'a>(path: &'a str, from: usize, suffix: &str, is_sep: fn(char) -> bool) -> &'a str {
    let units = |text: &str| text.encode_utf16().count();
    let base = last_component(path, from, is_sep);
    if suffix.is_empty() || units(suffix) > units(path) {
        return base;
    }
    if path == suffix {
        return "";
    }
    if suffix.len() > base.len() && suffix.ends_with(base) {
        // The component ran out before the suffix did, and Node then keeps the trailing separators.
        let trimmed = path[from..].trim_end_matches(is_sep);
        return &path[from + trimmed.len() - base.len()..];
    }
    base.strip_suffix(suffix)
        .filter(|stem| !stem.is_empty())
        .unwrap_or(base)
}

/// `extname` of a last component: from its last dot, when something other than dots comes before it.
fn extension(base: &str) -> &str {
    match base.rfind('.') {
        Some(0) | None => "",
        Some(_) if base == ".." => "",
        Some(at) => &base[at..],
    }
}

fn from_units(units: &[u16]) -> String {
    String::from_utf16_lossy(units)
}

pub mod posix {
    use super::{cwd, extension, from_units, last_component, normalize_string, without_suffix};

    pub const SEP: &str = "/";

    fn is_sep(c: char) -> bool {
        c == '/'
    }

    pub fn is_absolute(path: &str) -> bool {
        path.starts_with('/')
    }

    pub fn normalize(path: &str) -> String {
        if path.is_empty() {
            return ".".to_owned();
        }
        let absolute = is_absolute(path);
        let trailing = path.ends_with('/');
        let body = normalize_string(path, !absolute, SEP, is_sep);
        match (body.is_empty(), absolute, trailing) {
            (true, true, _) => "/".to_owned(),
            (true, false, true) => "./".to_owned(),
            (true, false, false) => ".".to_owned(),
            _ => format!(
                "{}{body}{}",
                if absolute { "/" } else { "" },
                if trailing { "/" } else { "" }
            ),
        }
    }

    pub fn join(parts: &[&str]) -> String {
        let parts: Vec<&str> = parts.iter().copied().filter(|p| !p.is_empty()).collect();
        if parts.is_empty() {
            ".".to_owned()
        } else {
            normalize(&parts.join("/"))
        }
    }

    pub fn resolve(parts: &[&str]) -> String {
        resolve_from(&cwd(), parts)
    }

    /// `resolve` against `cwd` in place of the process's own.
    pub fn resolve_from(cwd: &str, parts: &[&str]) -> String {
        if matches!(parts, [] | ["" | "."]) && is_absolute(cwd) {
            return cwd.to_owned();
        }
        let mut resolved = String::new();
        let mut absolute = false;
        for path in parts.iter().rev().filter(|p| !p.is_empty()) {
            resolved = format!("{path}/{resolved}");
            absolute = is_absolute(path);
            if absolute {
                break;
            }
        }
        if !absolute {
            resolved = format!("{cwd}/{resolved}");
            absolute = is_absolute(cwd);
        }
        let body = normalize_string(&resolved, !absolute, SEP, is_sep);
        match (absolute, body.is_empty()) {
            (true, _) => format!("/{body}"),
            (false, true) => ".".to_owned(),
            (false, false) => body,
        }
    }

    pub fn relative(from: &str, to: &str) -> String {
        if from == to {
            return String::new();
        }
        relative_from(&cwd(), from, to)
    }

    /// `relative` with `cwd` in place of the process's own.
    pub fn relative_from(cwd: &str, from: &str, to: &str) -> String {
        if from == to {
            return String::new();
        }
        relative_resolved(&resolve_from(cwd, &[from]), &resolve_from(cwd, &[to]))
    }

    fn relative_resolved(from: &str, to: &str) -> String {
        if from == to {
            return String::new();
        }
        const SLASH: u16 = b'/' as u16;
        let from: Vec<u16> = from.encode_utf16().collect();
        let to: Vec<u16> = to.encode_utf16().collect();
        let (from_len, to_len) = (from.len() - 1, to.len() - 1);
        let length = from_len.min(to_len);
        // One past the last common separator, counted from after the root; 0 when there is none.
        let mut common = 0;
        let mut i = 0;
        while i < length && from[1 + i] == to[1 + i] {
            if from[1 + i] == SLASH {
                common = i + 1;
            }
            i += 1;
        }
        if i == length {
            if to_len > length {
                if to[1 + i] == SLASH {
                    return from_units(&to[i + 2..]);
                }
                if i == 0 {
                    return from_units(&to[1..]);
                }
            } else if from_len > length {
                if from[1 + i] == SLASH {
                    common = i + 1;
                } else if i == 0 {
                    common = 1;
                }
            }
        }
        let mut out = String::new();
        if common < from.len() {
            let rest = &from[1 + common..];
            out.push_str("..");
            out.push_str(&"/..".repeat(rest.iter().filter(|&&unit| unit == SLASH).count()));
        }
        out + &from_units(&to[common..])
    }

    pub fn dirname(path: &str) -> &str {
        if path.is_empty() {
            return ".";
        }
        let rooted = path.starts_with('/');
        // The separator before the last component; one at the very start is the root itself.
        let end = path.trim_end_matches('/').rfind('/').filter(|&at| at > 0);
        match end {
            None if rooted => "/",
            None => ".",
            Some(1) if rooted => "//",
            Some(end) => &path[..end],
        }
    }

    pub fn basename(path: &str) -> &str {
        last_component(path, 0, is_sep)
    }

    /// `basename(path, suffix)`.
    pub fn basename_without<'a>(path: &'a str, suffix: &str) -> &'a str {
        without_suffix(path, 0, suffix, is_sep)
    }

    pub fn extname(path: &str) -> &str {
        extension(basename(path))
    }
}

pub mod win32 {
    use super::{cwd, extension, from_units, last_component, normalize_string, without_suffix};

    pub const SEP: &str = "\\";

    const RESERVED: &[&str] = &[
        "CON",
        "PRN",
        "AUX",
        "NUL",
        "COM1",
        "COM2",
        "COM3",
        "COM4",
        "COM5",
        "COM6",
        "COM7",
        "COM8",
        "COM9",
        "LPT1",
        "LPT2",
        "LPT3",
        "LPT4",
        "LPT5",
        "LPT6",
        "LPT7",
        "LPT8",
        "LPT9",
        "COM\u{b9}",
        "COM\u{b2}",
        "COM\u{b3}",
        "LPT\u{b9}",
        "LPT\u{b2}",
        "LPT\u{b3}",
    ];

    fn is_sep(c: char) -> bool {
        c == '/' || c == '\\'
    }

    fn sep_at(path: &str, at: usize) -> bool {
        matches!(path.as_bytes().get(at), Some(b'/' | b'\\'))
    }

    /// `C:` at the start.
    fn has_drive(path: &str) -> bool {
        matches!(path.as_bytes(), [letter, b':', ..] if letter.is_ascii_alphabetic())
    }

    /// Whether the text before the colon at `colon` names a device. With no colon Node drops the last
    /// character instead, and so does this.
    fn is_reserved(path: &str, colon: Option<usize>) -> bool {
        let device = match colon {
            Some(at) => &path[..at],
            // Half of a surrogate pair stays behind, which names nothing.
            None if path.ends_with(|last: char| last.len_utf16() == 2) => return false,
            None => path.char_indices().next_back().map_or("", |(at, _)| &path[..at]),
        };
        RESERVED.contains(&device.to_uppercase().as_str())
    }

    /// A `\\server\share` or `\\?\` start.
    struct Unc<'a> {
        server: &'a str,
        share: &'a str,
        /// Where the share ends.
        end: usize,
    }

    /// The UNC parts of a path that starts with two separators, when both are there.
    fn unc(path: &str) -> Option<Unc<'_>> {
        if !(sep_at(path, 0) && sep_at(path, 1)) {
            return None;
        }
        let rest = &path[2..];
        let server_end = rest.find(is_sep).filter(|&at| at > 0)?;
        let share_at = server_end + rest[server_end..].find(|c| !is_sep(c))?;
        let share_len = rest[share_at..].find(is_sep).unwrap_or(rest.len() - share_at);
        Some(Unc {
            server: &rest[..server_end],
            share: &rest[share_at..share_at + share_len],
            end: 2 + share_at + share_len,
        })
    }

    pub fn is_absolute(path: &str) -> bool {
        sep_at(path, 0) || (has_drive(path) && sep_at(path, 2))
    }

    pub fn normalize(path: &str) -> String {
        if path.is_empty() {
            return ".".to_owned();
        }
        if path.len() == 1 {
            return if path == "/" { "\\".to_owned() } else { path.to_owned() };
        }
        let colon = path.find(':');
        let mut root_end = 0;
        let mut device: Option<String> = None;
        let mut absolute = false;
        if sep_at(path, 0) {
            absolute = true;
            if !sep_at(path, 1) {
                root_end = 1;
            } else if let Some(unc) = unc(path) {
                if unc.server == "." || unc.server == "?" {
                    device = Some(format!(r"\\{}", unc.server));
                    root_end = 4;
                    let possible = colon.and_then(|at| path.get(4..=at)).unwrap_or("");
                    if is_reserved(possible, possible.len().checked_sub(1)) {
                        device = Some(format!(r"\\?\{possible}"));
                        root_end = 4 + possible.len();
                    }
                } else if unc.end == path.len() {
                    return format!(r"\\{}\{}\", unc.server, unc.share);
                } else {
                    device = Some(format!(r"\\{}\{}", unc.server, unc.share));
                    root_end = unc.end;
                }
            }
        } else if let Some(at) = colon.filter(|&at| at > 0) {
            if at == 1 && has_drive(path) {
                device = Some(path[..2].to_owned());
                root_end = 2;
                if sep_at(path, 2) {
                    absolute = true;
                    root_end = 3;
                }
            } else if is_reserved(path, colon) {
                device = Some(path[..=at].to_owned());
                root_end = at + 1;
            }
        }
        let mut tail = normalize_string(path.get(root_end..).unwrap_or(""), !absolute, SEP, is_sep);
        if tail.is_empty() && !absolute {
            tail.push('.');
        }
        if !tail.is_empty() && sep_at(path, path.len() - 1) {
            tail.push('\\');
        }
        if !absolute && device.is_none() && colon.is_some() {
            // The tail of a path with no root must not have become something Windows reads as one
            // (CVE-2024-36139).
            let ends_component = |(at, _): (usize, &str)| at == path.len() - 1 || sep_at(path, at + 1);
            if has_drive(&tail) || path.match_indices(':').any(ends_component) {
                return format!(r".\{tail}");
            }
        }
        if is_reserved(path, colon) {
            return format!(r".\{}{tail}", device.unwrap_or_default());
        }
        format!(
            "{}{}{tail}",
            device.unwrap_or_default(),
            if absolute { "\\" } else { "" }
        )
    }

    pub fn join(parts: &[&str]) -> String {
        let parts: Vec<&str> = parts.iter().copied().filter(|p| !p.is_empty()).collect();
        let Some(first) = parts.first() else {
            return ".".to_owned();
        };
        let mut joined = parts.join("\\");
        // Only a first part that is itself `\\x` means a UNC path; slashes that meet by joining do not.
        let names_unc = sep_at(first, 0) && sep_at(first, 1) && first.len() > 2 && !sep_at(first, 2);
        if !names_unc {
            let slashes = joined.len() - joined.trim_start_matches(is_sep).len();
            if slashes >= 2 {
                joined.replace_range(..slashes, "\\");
            }
        }
        // A reserved device name is left as it is.
        if joined
            .split('\\')
            .any(|part| part.contains(':') && is_reserved(part, part.find(':')))
        {
            return joined.replace('/', "\\");
        }
        normalize(&joined)
    }

    pub fn resolve(parts: &[&str]) -> String {
        resolve_from(&cwd(), parts)
    }

    /// `resolve` against `cwd` in place of the process's own.
    pub fn resolve_from(cwd: &str, parts: &[&str]) -> String {
        let mut device = String::new();
        let mut tail = String::new();
        let mut absolute = false;
        let given = parts.iter().rev().filter(|p| !p.is_empty()).map(|p| Some(*p));
        for part in given.chain([None]) {
            let of_drive;
            let path = match part {
                Some(path) => path,
                None if device.is_empty() => {
                    if parts.is_empty() || (matches!(parts, ["" | "."]) && sep_at(cwd, 0)) {
                        return if cfg!(windows) {
                            cwd.to_owned()
                        } else {
                            cwd.replace('/', "\\")
                        };
                    }
                    cwd
                }
                None => {
                    // Windows keeps a working directory per drive.
                    of_drive = std::env::var(format!("={device}"))
                        .ok()
                        .filter(|dir| !dir.is_empty())
                        .unwrap_or_else(|| cwd.to_owned());
                    let same_drive = of_drive
                        .get(..2)
                        .is_some_and(|drive| drive.to_lowercase() == device.to_lowercase());
                    if !same_drive && of_drive.as_bytes().get(2) == Some(&b'\\') {
                        &format!("{device}\\")
                    } else {
                        &of_drive
                    }
                }
            };
            let mut root_end = 0;
            let mut own_device = String::new();
            let mut own_absolute = false;
            if sep_at(path, 0) {
                own_absolute = true;
                if path.len() == 1 || !sep_at(path, 1) {
                    root_end = 1;
                } else if let Some(unc) = unc(path) {
                    if unc.server == "." || unc.server == "?" {
                        own_device = format!(r"\\{}", unc.server);
                        root_end = 4;
                    } else {
                        own_device = format!(r"\\{}\{}", unc.server, unc.share);
                        root_end = unc.end;
                    }
                }
            } else if has_drive(path) {
                path[..2].clone_into(&mut own_device);
                root_end = 2;
                if sep_at(path, 2) {
                    own_absolute = true;
                    root_end = 3;
                }
            }
            if !own_device.is_empty() {
                if device.is_empty() {
                    device = own_device;
                } else if own_device.to_lowercase() != device.to_lowercase() {
                    // Another device's path does not apply.
                    continue;
                }
            }
            if !absolute {
                tail = format!("{}\\{tail}", path.get(root_end..).unwrap_or(""));
                absolute = own_absolute;
            }
            if absolute && !device.is_empty() {
                break;
            }
        }
        let tail = normalize_string(&tail, !absolute, SEP, is_sep);
        let resolved = format!("{device}{}{tail}", if absolute { "\\" } else { "" });
        if resolved.is_empty() { ".".to_owned() } else { resolved }
    }

    pub fn relative(from: &str, to: &str) -> String {
        if from == to {
            return String::new();
        }
        relative_from(&cwd(), from, to)
    }

    /// `relative` with `cwd` in place of the process's own.
    pub fn relative_from(cwd: &str, from: &str, to: &str) -> String {
        if from == to {
            return String::new();
        }
        relative_resolved(&resolve_from(cwd, &[from]), &resolve_from(cwd, &[to]))
    }

    fn relative_resolved(from_orig: &str, to_orig: &str) -> String {
        if from_orig == to_orig {
            return String::new();
        }
        const BACKSLASH: u16 = b'\\' as u16;
        let units = |s: &str| s.encode_utf16().collect::<Vec<u16>>();
        let to_units = units(to_orig);
        let from = units(&from_orig.to_lowercase());
        let to = units(&to_orig.to_lowercase());
        if from == to {
            return String::new();
        }
        if from.len() != units(from_orig).len() || to.len() != to_units.len() {
            return relative_by_segment(from_orig, to_orig);
        }
        let bounds = |path: &[u16]| {
            let start = path.iter().take_while(|&&c| c == BACKSLASH).count();
            let mut end = path.len();
            while end > start + 1 && path[end - 1] == BACKSLASH {
                end -= 1;
            }
            (start, end)
        };
        let (from_start, from_end) = bounds(&from);
        let (mut to_start, to_end) = bounds(&to);
        let (from_len, to_len) = (from_end - from_start, to_end - to_start);
        let length = from_len.min(to_len);
        // Where the last common separator is, or `None`.
        let mut common: Option<usize> = None;
        let mut i = 0;
        while i < length && from[from_start + i] == to[to_start + i] {
            if from[from_start + i] == BACKSLASH {
                common = Some(i);
            }
            i += 1;
        }
        let common = if i != length {
            // Nothing in common: another drive or share.
            let Some(common) = common else {
                return to_orig.to_owned();
            };
            common
        } else {
            if to_len > length {
                if to[to_start + i] == BACKSLASH {
                    return from_units(&to_units[to_start + i + 1..]);
                }
                if i == 2 {
                    return from_units(&to_units[to_start + i..]);
                }
            }
            if from_len > length {
                if from[from_start + i] == BACKSLASH {
                    common = Some(i);
                } else if i == 2 {
                    common = Some(3);
                }
            }
            common.unwrap_or(0)
        };
        let mut out = String::new();
        if from_start + common < from_end {
            let rest = &from[from_start + common + 1..from_end];
            out.push_str("..");
            out.push_str(&r"\..".repeat(rest.iter().filter(|&&unit| unit == BACKSLASH).count()));
        }
        to_start += common;
        if out.is_empty() && to_units.get(to_start) == Some(&BACKSLASH) {
            to_start += 1;
        }
        out + &from_units(to_units.get(to_start..to_end).unwrap_or(&[]))
    }

    /// `relative` for text whose case folding changes its length.
    fn relative_by_segment(from: &str, to: &str) -> String {
        let split = |path: &str| {
            let mut segments: Vec<String> = path.split('\\').map(str::to_owned).collect();
            segments.pop_if(|last| last.is_empty());
            segments
        };
        let (from, to_segments) = (split(from), split(to));
        let length = from.len().min(to_segments.len());
        let same = (0..length)
            .take_while(|&i| from[i].to_lowercase() == to_segments[i].to_lowercase())
            .count();
        if same == 0 {
            return to.to_owned();
        }
        if same == length {
            if to_segments.len() > length {
                return to_segments[same..].join("\\");
            }
            if from.len() > length {
                return "..\\".repeat(from.len() - 1 - same) + "..";
            }
            return String::new();
        }
        "..\\".repeat(from.len() - same) + &to_segments[same..].join("\\")
    }

    pub fn dirname(path: &str) -> &str {
        if path.is_empty() {
            return ".";
        }
        if path.len() == 1 {
            return if sep_at(path, 0) { path } else { "." };
        }
        let mut root_end = None;
        if sep_at(path, 0) {
            root_end = Some(1);
            if let Some(unc) = unc(path) {
                if unc.end == path.len() {
                    return path;
                }
                root_end = Some(unc.end + 1);
            }
        } else if has_drive(path) {
            root_end = Some(if sep_at(path, 2) { 3 } else { 2 });
        }
        let offset = root_end.unwrap_or(0);
        let body = &path[offset..];
        match body.trim_end_matches(is_sep).rfind(is_sep) {
            Some(end) => &path[..offset + end],
            None => root_end.map_or(".", |end| &path[..end]),
        }
    }

    pub fn basename(path: &str) -> &str {
        last_component(path, if has_drive(path) { 2 } else { 0 }, is_sep)
    }

    /// `basename(path, suffix)`.
    pub fn basename_without<'a>(path: &'a str, suffix: &str) -> &'a str {
        without_suffix(path, if has_drive(path) { 2 } else { 0 }, suffix, is_sep)
    }

    pub fn extname(path: &str) -> &str {
        extension(basename(path))
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    /// What Node 22.24 answered. See rust/vectors/node_path/generate.mjs.
    const RECORDED: &str = include_str!("../../../vectors/node_path/cases.jsonl");

    fn answer(variant: &str, name: &str, cwd: &str, args: &[&str]) -> Value {
        macro_rules! call {
            ($of:ident) => {
                match (name, args) {
                    ("normalize", [path]) => json!(super::$of::normalize(path)),
                    ("join", parts) => json!(super::$of::join(parts)),
                    ("resolve", parts) => json!(super::$of::resolve_from(cwd, parts)),
                    ("relative", [from, to]) => json!(super::$of::relative_from(cwd, from, to)),
                    ("dirname", [path]) => json!(super::$of::dirname(path)),
                    ("basename", [path]) => json!(super::$of::basename(path)),
                    ("basename", [path, suffix]) => json!(super::$of::basename_without(path, suffix)),
                    ("extname", [path]) => json!(super::$of::extname(path)),
                    ("isAbsolute", [path]) => json!(super::$of::is_absolute(path)),
                    _ => panic!("no such case: {name}"),
                }
            };
        }
        if variant == "posix" { call!(posix) } else { call!(win32) }
    }

    #[test]
    #[allow(clippy::disallowed_methods, reason = "orrery_js sits above this crate")]
    fn answers_as_node_does() {
        let recorded = std::env::var("ORRERY_NODE_PATH_CASES")
            .map(|path| std::fs::read_to_string(path).unwrap())
            .unwrap_or_else(|_| RECORDED.to_owned());
        let mut wrong = Vec::new();
        for line in recorded.lines() {
            let case: (String, String, String, Vec<String>, Value) = serde_json::from_str(line).unwrap();
            let (variant, name, cwd, args, expected) = case;
            let args: Vec<&str> = args.iter().map(String::as_str).collect();
            let got = answer(&variant, &name, &cwd, &args);
            if got != expected {
                wrong.push(format!("{variant}.{name}({args:?}) in {cwd:?}: {got}, not {expected}"));
            }
        }
        assert!(
            wrong.is_empty(),
            "{} wrong:\n{}",
            wrong.len(),
            wrong[..wrong.len().min(25)].join("\n")
        );
    }
}
