//! `path.win32`.

use super::{ParsedPath, at, basename_from, cwd, last_part, normalize_string};

pub const SEP: char = '\\';
pub const DELIMITER: char = ';';

const RESERVED_NAMES: [&str; 28] = [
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

fn is_separator(code: u8) -> bool {
    code == b'/' || code == b'\\'
}

fn separator_at(path: &[u8], index: usize) -> bool {
    at(path, index).is_some_and(is_separator)
}

/// Whether the part before the colon is a reserved device name. With no colon Node slices off the last
/// character instead, and so does this.
fn is_reserved_name(path: &str, colon: Option<usize>) -> bool {
    let device = match colon {
        Some(colon) => &path[..colon],
        None => {
            let mut chars = path.chars();
            chars.next_back();
            chars.as_str()
        }
    };
    RESERVED_NAMES.contains(&device.to_uppercase().as_str())
}

fn is_drive_letter(code: Option<u8>) -> bool {
    code.is_some_and(|code| code.is_ascii_alphabetic())
}

fn has_drive(path: &[u8]) -> bool {
    is_drive_letter(at(path, 0)) && at(path, 1) == Some(b':')
}

/// What a leading double separator turned out to be.
enum Unc {
    /// Not a UNC root after all.
    None,
    /// `\\server\share`, and the offset just past the share.
    Root {
        server: (usize, usize),
        share: (usize, usize),
    },
}

/// Matches `\\server\share` at the start of a path that begins with two separators.
fn match_unc(path: &[u8]) -> Unc {
    let len = path.len();
    let skip = |mut index: usize, separators: bool| {
        while index < len && is_separator(path[index]) == separators {
            index += 1;
        }
        index
    };
    let server_end = skip(2, false);
    if server_end >= len || server_end == 2 {
        return Unc::None;
    }
    let share_start = skip(server_end, true);
    if share_start >= len || share_start == server_end {
        return Unc::None;
    }
    let share_end = skip(share_start, false);
    Unc::Root {
        server: (2, server_end),
        share: (share_start, share_end),
    }
}

fn is_device_server(server: &str) -> bool {
    server == "." || server == "?"
}

/// `path.win32.resolve(...parts)`.
pub fn resolve_all(parts: &[&str]) -> String {
    let mut resolved_device = String::new();
    let mut resolved_tail = String::new();
    let mut resolved_absolute = false;

    let mut remaining = parts.iter().rev();
    let mut done = false;
    while !done {
        let path: String = match remaining.next() {
            Some(part) => {
                if part.is_empty() {
                    continue;
                }
                (*part).to_owned()
            }
            None => {
                done = true;
                if resolved_device.is_empty() {
                    let path = cwd();
                    let only_here = parts.is_empty() || (parts.len() == 1 && (parts[0].is_empty() || parts[0] == "."));
                    if parts.is_empty() || (only_here && separator_at(path.as_bytes(), 0)) {
                        return if cfg!(windows) { path } else { path.replace('/', "\\") };
                    }
                    path
                } else {
                    // Windows has a working directory for each drive. With a drive but no absolute path
                    // yet, take that drive's, or the process's when there is none. The device is not a
                    // UNC path here, because UNC paths are always absolute.
                    let of_drive = std::env::var_os(format!("={resolved_device}"))
                        .map(|value| value.to_string_lossy().into_owned())
                        .filter(|value| !value.is_empty());
                    let path = of_drive.unwrap_or_else(cwd);
                    // If it does not point to our drive, default to the drive's root.
                    let drive: String = path.chars().take(2).collect();
                    if drive.to_lowercase() != resolved_device.to_lowercase() && path.chars().nth(2) == Some('\\') {
                        format!("{resolved_device}\\")
                    } else {
                        path
                    }
                }
            }
        };

        let bytes = path.as_bytes();
        let len = bytes.len();
        let mut root_end = 0;
        let mut device = String::new();
        let mut absolute = false;
        if len == 1 {
            if separator_at(bytes, 0) {
                root_end = 1;
                absolute = true;
            }
        } else if separator_at(bytes, 0) {
            // A leading separator means an absolute path of some kind, UNC or otherwise.
            absolute = true;
            if separator_at(bytes, 1) {
                if let Unc::Root { server, share } = match_unc(bytes) {
                    let server = &path[server.0..server.1];
                    if is_device_server(server) {
                        // A device root, for example \\.\PHYSICALDRIVE0.
                        device = format!("\\\\{server}");
                        root_end = 4;
                    } else {
                        device = format!("\\\\{server}\\{}", &path[share.0..share.1]);
                        root_end = share.1;
                    }
                }
            } else {
                root_end = 1;
            }
        } else if has_drive(bytes) {
            path[..2].clone_into(&mut device);
            root_end = 2;
            if separator_at(bytes, 2) {
                absolute = true;
                root_end = 3;
            }
        }

        if !device.is_empty() {
            if !resolved_device.is_empty() {
                if device.to_lowercase() != resolved_device.to_lowercase() {
                    // This path points to another device, so it does not apply.
                    continue;
                }
            } else {
                resolved_device = device;
            }
        }
        if resolved_absolute {
            if !resolved_device.is_empty() {
                break;
            }
        } else {
            resolved_tail = format!("{}\\{resolved_tail}", &path[root_end..]);
            resolved_absolute = absolute;
            if absolute && !resolved_device.is_empty() {
                break;
            }
        }
    }

    let tail = normalize_string(&resolved_tail, !resolved_absolute, '\\', is_separator);
    if resolved_absolute {
        return format!("{resolved_device}\\{tail}");
    }
    let path = format!("{resolved_device}{tail}");
    if path.is_empty() { ".".to_owned() } else { path }
}

/// `path.win32.normalize(path)`.
pub fn normalize(path: &str) -> String {
    let bytes = path.as_bytes();
    let len = bytes.len();
    if len == 0 {
        return ".".to_owned();
    }
    if len == 1 {
        return if path == "/" { "\\".to_owned() } else { path.to_owned() };
    }
    let mut root_end = 0;
    let mut device: Option<String> = None;
    let mut absolute = false;
    if separator_at(bytes, 0) {
        absolute = true;
        if separator_at(bytes, 1) {
            if let Unc::Root { server, share } = match_unc(bytes) {
                let server = &path[server.0..server.1];
                if is_device_server(server) {
                    // A device root, for example \\.\PHYSICALDRIVE0.
                    device = Some(format!("\\\\{server}"));
                    root_end = 4;
                    // \\?\COM1: and the other reserved device paths.
                    let colon = path.find(':');
                    let possible = colon.filter(|colon| *colon >= 4).map_or("", |colon| &path[4..=colon]);
                    if !possible.is_empty() && is_reserved_name(possible, Some(possible.len() - 1)) {
                        device = Some(format!("\\\\?\\{possible}"));
                        root_end = 4 + possible.len();
                    }
                } else if share.1 == len {
                    // Nothing but a UNC root.
                    return format!("\\\\{server}\\{}\\", &path[share.0..]);
                } else {
                    device = Some(format!("\\\\{server}\\{}", &path[share.0..share.1]));
                    root_end = share.1;
                }
            }
        } else {
            root_end = 1;
        }
    } else if let Some(colon) = path.find(':').filter(|colon| *colon > 0) {
        if is_drive_letter(at(bytes, 0)) && colon == 1 {
            device = Some(path[..2].to_owned());
            root_end = 2;
            if separator_at(bytes, 2) {
                absolute = true;
                root_end = 3;
            }
        } else if is_reserved_name(path, Some(colon)) {
            device = Some(path[..=colon].to_owned());
            root_end = colon + 1;
        }
    }

    let mut tail = if root_end < len {
        normalize_string(&path[root_end..], !absolute, '\\', is_separator)
    } else {
        String::new()
    };
    if tail.is_empty() && !absolute {
        tail.push('.');
    }
    if !tail.is_empty() && separator_at(bytes, len - 1) {
        tail.push('\\');
    }
    if !absolute && device.is_none() && path.contains(':') {
        // The path was not absolute and names no device, so the tail must not have become something
        // Windows takes for an absolute path. See CVE-2024-36139.
        if has_drive(tail.as_bytes()) {
            return format!(".\\{tail}");
        }
        for (index, _) in path.match_indices(':') {
            if index == len - 1 || separator_at(bytes, index + 1) {
                return format!(".\\{tail}");
            }
        }
    }
    if is_reserved_name(path, path.find(':')) {
        return format!(".\\{}{tail}", device.unwrap_or_default());
    }
    match (device, absolute) {
        (None, true) => format!("\\{tail}"),
        (None, false) => tail,
        (Some(device), true) => format!("{device}\\{tail}"),
        (Some(device), false) => format!("{device}{tail}"),
    }
}

/// `path.win32.isAbsolute(path)`.
pub fn is_absolute(path: &str) -> bool {
    let bytes = path.as_bytes();
    separator_at(bytes, 0) || (has_drive(bytes) && separator_at(bytes, 2))
}

/// `path.win32.join(...parts)`.
pub fn join_all(parts: &[&str]) -> String {
    let parts: Vec<&str> = parts.iter().copied().filter(|part| !part.is_empty()).collect();
    let Some(first) = parts.first() else {
        return ".".to_owned();
    };
    let mut joined = parts.join("\\");

    // The joined path must not start with two separators, because `normalize` would mistake it for a UNC
    // path. That is skipped when it is clear that a UNC path was meant: when the first part starts with
    // exactly two separators followed by something else.
    let first = first.as_bytes();
    let mut needs_replace = true;
    let mut slash_count = 0;
    if separator_at(first, 0) {
        slash_count += 1;
        if separator_at(first, 1) {
            slash_count += 1;
            if first.len() > 2 {
                if separator_at(first, 2) {
                    slash_count += 1;
                } else {
                    needs_replace = false;
                }
            }
        }
    }
    if needs_replace {
        while separator_at(joined.as_bytes(), slash_count) {
            slash_count += 1;
        }
        if slash_count >= 2 {
            joined = format!("\\{}", &joined[slash_count..]);
        }
    }

    // No normalizing when a component is a reserved device name.
    let reserved = joined
        .split('\\')
        .any(|part| part.find(':').is_some_and(|colon| is_reserved_name(part, Some(colon))));
    if reserved {
        return joined.replace('/', "\\");
    }
    normalize(&joined)
}

/// `path.win32.relative(from, to)`.
pub fn relative(from: &str, to: &str) -> String {
    if from == to {
        return String::new();
    }
    let from_orig = resolve_all(&[from]);
    let to_orig = resolve_all(&[to]);
    if from_orig == to_orig {
        return String::new();
    }
    let from_lower = from_orig.to_lowercase();
    let to_lower = to_orig.to_lowercase();
    if from_lower == to_lower {
        return String::new();
    }

    // The positions below are found in the lower-case text and used in the original one, so both are
    // counted in UTF-16 units as in Node.
    const BACKSLASH: u16 = b'\\' as u16;
    let units = |text: &str| text.encode_utf16().collect::<Vec<u16>>();
    let from_units = units(&from_lower);
    let to_units = units(&to_lower);
    let to_orig_units = units(&to_orig);
    let text = |units: &[u16]| String::from_utf16_lossy(units);

    if units(&from_orig).len() != from_units.len() || to_orig_units.len() != to_units.len() {
        let split = |path: &str| {
            let mut parts: Vec<String> = path.split('\\').map(str::to_owned).collect();
            if parts.last().is_some_and(String::is_empty) {
                parts.pop();
            }
            parts
        };
        let from_split = split(&from_orig);
        let to_split = split(&to_orig);
        let length = from_split.len().min(to_split.len());
        let same = from_split
            .iter()
            .zip(&to_split)
            .take_while(|(a, b)| a.to_lowercase() == b.to_lowercase())
            .count();
        if same == 0 {
            return to_orig;
        }
        if same == length {
            if to_split.len() > length {
                return to_split[same..].join("\\");
            }
            if from_split.len() > length {
                return format!("{}..", "..\\".repeat(from_split.len() - 1 - same));
            }
            return String::new();
        }
        return format!(
            "{}{}",
            "..\\".repeat(from_split.len() - same),
            to_split[same..].join("\\")
        );
    }

    // Leading backslashes, then trailing ones, which only UNC paths have.
    let bounds = |path: &[u16]| {
        let start = path.iter().take_while(|unit| **unit == BACKSLASH).count();
        let mut end = path.len();
        while end > start + 1 && path[end - 1] == BACKSLASH {
            end -= 1;
        }
        (start, end)
    };
    let (from_start, from_end) = bounds(&from_units);
    let from_len = from_end - from_start;
    let (mut to_start, to_end) = bounds(&to_units);
    let to_len = to_end - to_start;

    // The longest common path from the root.
    let length = from_len.min(to_len);
    let mut last_common_sep: isize = -1;
    let mut i = 0;
    while i < length {
        let code = from_units[from_start + i];
        if code != to_units[to_start + i] {
            break;
        }
        if code == BACKSLASH {
            last_common_sep = i as isize;
        }
        i += 1;
    }
    if i != length {
        // They differ before the first common separator, so nothing is shared.
        if last_common_sep == -1 {
            return to_orig;
        }
    } else {
        if to_len > length {
            if to_units.get(to_start + i) == Some(&BACKSLASH) {
                // `from` is the exact base path of `to`.
                return text(&to_orig_units[to_start + i + 1..]);
            }
            if i == 2 {
                // `from` is the device root.
                return text(&to_orig_units[to_start + i..]);
            }
        }
        if from_len > length {
            if from_units.get(from_start + i) == Some(&BACKSLASH) {
                // `to` is the exact base path of `from`.
                last_common_sep = i as isize;
            } else if i == 2 {
                // `to` is the device root.
                last_common_sep = 3;
            }
        }
        if last_common_sep == -1 {
            last_common_sep = 0;
        }
    }

    let shared = last_common_sep.max(0) as usize;
    let mut out = String::new();
    for i in from_start + shared + 1..=from_end {
        if i == from_end || from_units[i] == BACKSLASH {
            out.push_str(if out.is_empty() { ".." } else { "\\.." });
        }
    }
    to_start += shared;
    let rest = |start: usize| {
        if start < to_end {
            text(&to_orig_units[start..to_end])
        } else {
            String::new()
        }
    };
    if !out.is_empty() {
        return format!("{out}{}", rest(to_start));
    }
    if to_orig_units.get(to_start) == Some(&BACKSLASH) {
        to_start += 1;
    }
    rest(to_start)
}

/// `path.win32.toNamespacedPath(path)`.
pub fn to_namespaced_path(path: &str) -> String {
    if path.is_empty() {
        return String::new();
    }
    let resolved = resolve_all(&[path]);
    let bytes = resolved.as_bytes();
    if bytes.len() <= 2 {
        return path.to_owned();
    }
    if bytes[0] == b'\\' {
        if bytes[1] == b'\\' && bytes[2] != b'?' && bytes[2] != b'.' {
            return format!("\\\\?\\UNC\\{}", &resolved[2..]);
        }
    } else if has_drive(bytes) && bytes[2] == b'\\' {
        return format!("\\\\?\\{resolved}");
    }
    resolved
}

/// `path.win32.dirname(path)`.
pub fn dirname(path: &str) -> String {
    let bytes = path.as_bytes();
    let len = bytes.len();
    if len == 0 {
        return ".".to_owned();
    }
    if len == 1 {
        return if separator_at(bytes, 0) {
            path.to_owned()
        } else {
            ".".to_owned()
        };
    }
    let mut root_end: Option<usize> = None;
    let mut offset = 0;
    if separator_at(bytes, 0) {
        offset = 1;
        if separator_at(bytes, 1)
            && let Unc::Root { share, .. } = match_unc(bytes)
        {
            if share.1 == len {
                // Nothing but a UNC root.
                return path.to_owned();
            }
            // Offset by one to take in the separator after the UNC root, which makes it an ordinary root.
            offset = share.1 + 1;
        }
        root_end = Some(offset);
    } else if has_drive(bytes) {
        offset = if separator_at(bytes, 2) { 3 } else { 2 };
        root_end = Some(offset);
    }

    let mut end = None;
    let mut matched_slash = true;
    for i in (offset..len).rev() {
        if is_separator(bytes[i]) {
            if !matched_slash {
                end = Some(i);
                break;
            }
        } else {
            matched_slash = false;
        }
    }
    match end.or(root_end) {
        None => ".".to_owned(),
        Some(end) => path[..end].to_owned(),
    }
}

/// `path.win32.basename(path, suffix)`.
pub fn basename(path: &str, suffix: Option<&str>) -> String {
    // A drive letter is not part of the name, and the separator after it is not a trailing one.
    let start = if has_drive(path.as_bytes()) { 2 } else { 0 };
    basename_from(path, suffix, start, is_separator)
}

/// `path.win32.extname(path)`.
pub fn extname(path: &str) -> String {
    let start = if has_drive(path.as_bytes()) { 2 } else { 0 };
    let part = last_part(path, start, start, is_separator);
    match (part.dot, part.end) {
        (Some(dot), Some(end)) => path[dot..end].to_owned(),
        _ => String::new(),
    }
}

/// `path.win32.parse(path)`.
pub fn parse(path: &str) -> ParsedPath {
    let mut parsed = ParsedPath::default();
    let bytes = path.as_bytes();
    let len = bytes.len();
    if len == 0 {
        return parsed;
    }
    if len == 1 {
        if separator_at(bytes, 0) {
            path.clone_into(&mut parsed.root);
            path.clone_into(&mut parsed.dir);
        } else {
            path.clone_into(&mut parsed.base);
            path.clone_into(&mut parsed.name);
        }
        return parsed;
    }
    let mut root_end = 0;
    if separator_at(bytes, 0) {
        root_end = 1;
        if separator_at(bytes, 1)
            && let Unc::Root { share, .. } = match_unc(bytes)
        {
            root_end = if share.1 == len { share.1 } else { share.1 + 1 };
        }
    } else if has_drive(bytes) {
        if len <= 2 || (len == 3 && separator_at(bytes, 2)) {
            path.clone_into(&mut parsed.root);
            path.clone_into(&mut parsed.dir);
            return parsed;
        }
        root_end = if separator_at(bytes, 2) { 3 } else { 2 };
    }
    path[..root_end].clone_into(&mut parsed.root);

    let part = last_part(path, root_end, root_end, is_separator);
    if let Some(end) = part.end {
        path[part.start..end].clone_into(&mut parsed.base);
        path[part.start..part.dot.unwrap_or(end)].clone_into(&mut parsed.name);
        if let Some(dot) = part.dot {
            path[dot..end].clone_into(&mut parsed.ext);
        }
    }
    // When the directory is the root, `dir` is all of the root with its separator (`C:\abc` gives `C:\`).
    // Otherwise the trailing separator is left out (`C:\abc\def` gives `C:\abc`).
    if part.start > 0 && part.start != root_end {
        path[..part.start - 1].clone_into(&mut parsed.dir);
    } else {
        parsed.dir.clone_from(&parsed.root);
    }
    parsed
}
