//! Hooks (#1933, experimental flag `hooks`; docs/hooks.md): a path's real location and whether one
//! real path lies inside another, as the hook program checks need them.
//!
//! - **Real path.** Symbolic links (and Windows junctions) are resolved by the operating system,
//!   one component at a time: `realpath(3)` on POSIX, `GetFinalPathNameByHandle` on Windows. On
//!   POSIX `..` is passed to the system after the link before it is resolved, as the kernel reads
//!   it; on Windows the Win32 path rules fold `..` first, and so does this. A path whose tail does
//!   not exist yet keeps that tail as written, folded, after its longest existing prefix: nothing
//!   there can be a link. Any other failure (a loop, no permission) is an error, never a guess. On
//!   Windows a path must name its drive or share.
//! - **Containment** is by whole path component: `/a/b` is inside `/a` and `/a/b`, not inside
//!   `/a/bc`. Windows compares without case, as its file systems do by default. macOS compares
//!   without case too, as APFS does by default; on a case-sensitive volume that can only refuse
//!   more. Every other platform compares exactly.

use std::fmt;

use orrery_base::LocalBoxFuture;
use orrery_base::node_path::{posix, win32};
use orrery_model::hooks::PathFlavour;

/// How paths are read on a platform.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HookPathRules {
    pub flavour: PathFlavour,
    pub case_insensitive: bool,
}

/// This process's platform as Node names it (`process.platform`).
pub const NODE_PLATFORM: &str = if cfg!(windows) {
    "win32"
} else if cfg!(target_os = "macos") {
    "darwin"
} else {
    "linux"
};

/// The rules of `platform`, spelled as Node spells it.
pub fn hook_path_rules(platform: &str) -> HookPathRules {
    if platform == "win32" {
        return HookPathRules {
            flavour: PathFlavour::Win32,
            case_insensitive: true,
        };
    }
    HookPathRules {
        flavour: PathFlavour::Posix,
        case_insensitive: platform == "darwin",
    }
}

impl Default for HookPathRules {
    fn default() -> Self {
        hook_path_rules(NODE_PLATFORM)
    }
}

impl HookPathRules {
    fn windows(self) -> bool {
        self.flavour == PathFlavour::Win32
    }

    pub fn is_absolute(self, path: &str) -> bool {
        if self.windows() {
            win32::is_absolute(path)
        } else {
            posix::is_absolute(path)
        }
    }

    /// `path.resolve(...parts)`.
    pub fn resolve(self, parts: &[&str]) -> String {
        if self.windows() {
            win32::resolve(parts)
        } else {
            posix::resolve(parts)
        }
    }

    fn relative(self, from: &str, to: &str) -> String {
        if self.windows() {
            win32::relative(from, to)
        } else {
            posix::relative(from, to)
        }
    }

    fn separator(self) -> char {
        if self.windows() { '\\' } else { '/' }
    }
}

/// Resolves an existing path's links; fails with the system's error code (`ENOENT`) otherwise.
pub trait RealPathOf {
    fn real_path<'a>(&'a self, path: &'a str) -> LocalBoxFuture<'a, Result<String, Option<String>>>;
}

/// The operating system's own: `fs.realpath.native`.
pub struct NativeRealPath;

impl RealPathOf for NativeRealPath {
    fn real_path<'a>(&'a self, path: &'a str) -> LocalBoxFuture<'a, Result<String, Option<String>>> {
        let path = path.to_owned();
        Box::pin(async move {
            match tokio::task::spawn_blocking(move || std::fs::canonicalize(path)).await {
                Ok(Ok(real)) => Ok(plain_windows_path(&real.to_string_lossy())),
                Ok(Err(error)) => Err(real_path_code(&error).map(str::to_owned)),
                Err(_) => Err(None),
            }
        })
    }
}

/// Windows gives a final path as `\\?\C:\x` or `\\?\UNC\server\share`; Node takes the prefix off.
fn plain_windows_path(path: &str) -> String {
    if !cfg!(windows) {
        return path.to_owned();
    }
    if let Some(share) = path.strip_prefix(r"\\?\UNC\") {
        return format!(r"\\{share}");
    }
    path.strip_prefix(r"\\?\").unwrap_or(path).to_owned()
}

fn real_path_code(error: &std::io::Error) -> Option<&'static str> {
    use std::io::ErrorKind;
    match error.kind() {
        ErrorKind::NotFound => Some("ENOENT"),
        ErrorKind::NotADirectory => Some("ENOTDIR"),
        ErrorKind::PermissionDenied => Some("EACCES"),
        ErrorKind::InvalidFilename => Some("ENAMETOOLONG"),
        _ => None,
    }
}

/// Why a path's real location could not be found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HookPathError {
    pub message: String,
    pub code: Option<String>,
}

impl HookPathError {
    fn new(message: &str, code: Option<String>) -> Self {
        Self {
            message: message.to_owned(),
            code,
        }
    }
}

impl fmt::Display for HookPathError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for HookPathError {}

/// Whether a Windows path names its drive or its share: `C:\x`, `C:/x`, `\\server\share`.
fn names_volume(path: &str) -> bool {
    let bytes = path.as_bytes();
    let slash = |byte: u8| byte == b'\\' || byte == b'/';
    if bytes.len() >= 3 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' && slash(bytes[2]) {
        return true;
    }
    if bytes.len() < 2 || !slash(bytes[0]) || !slash(bytes[1]) {
        return false;
    }
    let mut parts = path[2..].splitn(2, ['\\', '/']);
    let server = parts.next().unwrap_or_default();
    let share = parts.next().unwrap_or_default();
    !server.is_empty() && !share.is_empty() && !share.starts_with(['\\', '/'])
}

/// `win32.parse(path).root` of a path `win32.resolve` gave: `C:\` or `\\server\share\`.
fn windows_root(path: &str) -> &str {
    let Some(unc) = path.strip_prefix(r"\\") else {
        return path.get(..3).unwrap_or(path);
    };
    let ends: Vec<usize> = unc.match_indices('\\').map(|(at, _)| at).take(2).collect();
    match ends[..] {
        [_, share] => &path[..share + 3],
        _ => path,
    }
}

/// `path`'s real location. `path` must be absolute.
pub async fn hook_real_path(
    path: &str,
    rules: HookPathRules,
    real_path_of: &dyn RealPathOf,
) -> Result<String, HookPathError> {
    if !rules.is_absolute(path) {
        return Err(HookPathError::new("not an absolute path", None));
    }
    // `\x` or `/x` on Windows is relative to whatever drive is current: refused, not guessed.
    if rules.windows() && !names_volume(path) {
        return Err(HookPathError::new(
            "on Windows an absolute path names its drive or share",
            None,
        ));
    }
    let written = if rules.windows() {
        win32::resolve(&[path])
    } else {
        path.to_owned()
    };
    let root = if rules.windows() { windows_root(&written) } else { "/" };
    let rest = &written[root.len()..];
    let parts: Vec<&str> = if rules.windows() {
        rest.split(['\\', '/']).collect()
    } else {
        rest.split('/').collect()
    };
    let parts: Vec<&str> = parts
        .into_iter()
        .filter(|part| !part.is_empty() && *part != ".")
        .collect();
    let unresolved = |code| HookPathError::new("its real path cannot be resolved", code);
    let mut current = real_path_of.real_path(root).await.map_err(unresolved)?;
    let separator = rules.separator();
    for (index, part) in parts.iter().enumerate() {
        let candidate = if current.ends_with(separator) {
            format!("{current}{part}")
        } else {
            format!("{current}{separator}{part}")
        };
        match real_path_of.real_path(&candidate).await {
            Ok(real) => current = real,
            Err(Some(code)) if code == "ENOENT" || code == "ENOTDIR" => {
                let mut tail = vec![current.as_str()];
                tail.extend(&parts[index..]);
                return Ok(rules.resolve(&tail));
            }
            Err(code) => return Err(unresolved(code)),
        }
    }
    Ok(current)
}

/// Whether real path `child` is `root` or lies inside it, by whole component.
pub fn hook_path_contains(root: &str, child: &str, rules: HookPathRules) -> bool {
    let fold = |value: &str| {
        if rules.case_insensitive {
            value.to_lowercase()
        } else {
            value.to_owned()
        }
    };
    let relative = rules.relative(&fold(root), &fold(child));
    if relative.is_empty() {
        return true;
    }
    if rules.is_absolute(&relative) {
        return false;
    }
    relative.split(rules.separator()).next() != Some("..")
}
