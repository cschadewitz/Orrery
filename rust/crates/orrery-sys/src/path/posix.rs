//! `path.posix`.

use super::{ParsedPath, at, basename_from, cwd, last_part, normalize_string};

pub const SEP: char = '/';
pub const DELIMITER: char = ':';

fn is_separator(code: u8) -> bool {
    code == b'/'
}

fn posix_cwd() -> String {
    let cwd = cwd();
    if cfg!(windows) {
        // Converts backslashes to forward slashes and drops any drive.
        let cwd = cwd.replace('\\', "/");
        return match cwd.find('/') {
            Some(index) => cwd[index..].to_owned(),
            None => cwd.chars().next_back().map(String::from).unwrap_or_default(),
        };
    }
    cwd
}

/// `path.posix.resolve(...parts)`.
pub fn resolve_all(parts: &[&str]) -> String {
    if parts.is_empty() || (parts.len() == 1 && (parts[0].is_empty() || parts[0] == ".")) {
        let cwd = posix_cwd();
        if cwd.starts_with('/') {
            return cwd;
        }
    }
    let mut resolved = String::new();
    let mut absolute = false;
    for part in parts.iter().rev() {
        if absolute {
            break;
        }
        if part.is_empty() {
            continue;
        }
        resolved = format!("{part}/{resolved}");
        absolute = part.starts_with('/');
    }
    if !absolute {
        let cwd = posix_cwd();
        absolute = cwd.starts_with('/');
        resolved = format!("{cwd}/{resolved}");
    }
    // The path is absolute here unless the working directory is gone.
    let resolved = normalize_string(&resolved, !absolute, '/', is_separator);
    if absolute {
        return format!("/{resolved}");
    }
    if resolved.is_empty() { ".".to_owned() } else { resolved }
}

/// `path.posix.normalize(path)`.
pub fn normalize(path: &str) -> String {
    if path.is_empty() {
        return ".".to_owned();
    }
    let absolute = path.starts_with('/');
    let trailing = path.ends_with('/');
    let mut normal = normalize_string(path, !absolute, '/', is_separator);
    if normal.is_empty() {
        if absolute {
            return "/".to_owned();
        }
        return if trailing { "./".to_owned() } else { ".".to_owned() };
    }
    if trailing {
        normal.push('/');
    }
    if absolute { format!("/{normal}") } else { normal }
}

/// `path.posix.isAbsolute(path)`.
pub fn is_absolute(path: &str) -> bool {
    path.starts_with('/')
}

/// `path.posix.join(...parts)`.
pub fn join_all(parts: &[&str]) -> String {
    let parts: Vec<&str> = parts.iter().copied().filter(|part| !part.is_empty()).collect();
    if parts.is_empty() {
        return ".".to_owned();
    }
    normalize(&parts.join("/"))
}

/// `path.posix.relative(from, to)`.
pub fn relative(from: &str, to: &str) -> String {
    if from == to {
        return String::new();
    }
    let from = resolve_all(&[from]);
    let to = resolve_all(&[to]);
    if from == to {
        return String::new();
    }
    let from_bytes = from.as_bytes();
    let to_bytes = to.as_bytes();
    let from_start = 1usize;
    let from_end = from_bytes.len();
    let from_len = from_end - from_start;
    let to_start = 1usize;
    let to_len = to_bytes.len() - to_start;
    // The longest common path from the root.
    let length = from_len.min(to_len);
    let mut last_common_sep: isize = -1;
    let mut i = 0;
    while i < length {
        let code = from_bytes[from_start + i];
        if code != to_bytes[to_start + i] {
            break;
        }
        if code == b'/' {
            last_common_sep = i as isize;
        }
        i += 1;
    }
    if i == length {
        if to_len > length {
            if at(to_bytes, to_start + i) == Some(b'/') {
                // `from` is the exact base path of `to`.
                return to[to_start + i + 1..].to_owned();
            }
            if i == 0 {
                // `from` is the root.
                return to[to_start + i..].to_owned();
            }
        } else if from_len > length {
            if at(from_bytes, from_start + i) == Some(b'/') {
                // `to` is the exact base path of `from`.
                last_common_sep = i as isize;
            } else if i == 0 {
                // `to` is the root.
                last_common_sep = 0;
            }
        }
    }
    let mut out = String::new();
    let first = (from_start as isize + last_common_sep + 1) as usize;
    for i in first..=from_end {
        if i == from_end || from_bytes[i] == b'/' {
            out.push_str(if out.is_empty() { ".." } else { "/.." });
        }
    }
    out.push_str(&to[(to_start as isize + last_common_sep) as usize..]);
    out
}

/// `path.posix.toNamespacedPath(path)`, which does nothing.
pub fn to_namespaced_path(path: &str) -> String {
    path.to_owned()
}

/// `path.posix.dirname(path)`.
pub fn dirname(path: &str) -> String {
    let bytes = path.as_bytes();
    if bytes.is_empty() {
        return ".".to_owned();
    }
    let has_root = bytes[0] == b'/';
    let mut end = None;
    let mut matched_slash = true;
    for i in (1..bytes.len()).rev() {
        if bytes[i] == b'/' {
            if !matched_slash {
                end = Some(i);
                break;
            }
        } else {
            matched_slash = false;
        }
    }
    match end {
        None => if has_root { "/" } else { "." }.to_owned(),
        Some(1) if has_root => "//".to_owned(),
        Some(end) => path[..end].to_owned(),
    }
}

/// `path.posix.basename(path, suffix)`.
pub fn basename(path: &str, suffix: Option<&str>) -> String {
    basename_from(path, suffix, 0, is_separator)
}

/// `path.posix.extname(path)`.
pub fn extname(path: &str) -> String {
    let part = last_part(path, 0, 0, is_separator);
    match (part.dot, part.end) {
        (Some(dot), Some(end)) => path[dot..end].to_owned(),
        _ => String::new(),
    }
}

/// `path.posix.parse(path)`.
pub fn parse(path: &str) -> ParsedPath {
    let mut parsed = ParsedPath::default();
    if path.is_empty() {
        return parsed;
    }
    let absolute = path.starts_with('/');
    if absolute {
        "/".clone_into(&mut parsed.root);
    }
    let part = last_part(path, usize::from(absolute), 0, is_separator);
    if let Some(end) = part.end {
        let start = if part.start == 0 && absolute { 1 } else { part.start };
        path[start..end].clone_into(&mut parsed.base);
        path[start..part.dot.unwrap_or(end)].clone_into(&mut parsed.name);
        if let Some(dot) = part.dot {
            path[dot..end].clone_into(&mut parsed.ext);
        }
    }
    if part.start > 0 {
        path[..part.start - 1].clone_into(&mut parsed.dir);
    } else if absolute {
        "/".clone_into(&mut parsed.dir);
    }
    parsed
}
