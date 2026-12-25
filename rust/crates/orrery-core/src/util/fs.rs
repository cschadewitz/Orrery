//! Reading a text file as `readFile(path, "utf8")` does.

use std::io;
use std::path::{Path, PathBuf};

/// Why a file could not be read, with Node's message, since people and tests see that text.
#[derive(Debug)]
pub struct FsError {
    pub kind: io::ErrorKind,
    /// Node's `code`: `ENOENT`, `EACCES`.
    pub code: &'static str,
    message: String,
}

impl std::fmt::Display for FsError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for FsError {}

/// `code` and the text libuv gives for it.
fn describe(error: &io::Error) -> (&'static str, String) {
    use io::ErrorKind as K;
    let (code, text) = match error.kind() {
        K::NotFound => ("ENOENT", "no such file or directory"),
        K::PermissionDenied => ("EACCES", "permission denied"),
        K::IsADirectory => ("EISDIR", "illegal operation on a directory"),
        K::NotADirectory => ("ENOTDIR", "not a directory"),
        K::AlreadyExists => ("EEXIST", "file already exists"),
        K::DirectoryNotEmpty => ("ENOTEMPTY", "directory not empty"),
        K::InvalidFilename => ("ENAMETOOLONG", "name too long"),
        _ => return ("EIO", error.to_string()),
    };
    (code, text.to_owned())
}

/// The error Node reports when `syscall` fails on `path`: `ENOENT: no such file or directory, open
/// '/a'`.
pub fn node_error(error: &io::Error, syscall: &str, path: &Path) -> orrery_base::OrreryError {
    let (code, text) = describe(error);
    // Reading a directory opens it first, so Node's message for that names no path.
    let message = if error.kind() == io::ErrorKind::IsADirectory {
        format!("{code}: {text}, read")
    } else {
        format!("{code}: {text}, {syscall} '{}'", path.display())
    };
    orrery_base::OrreryError::foreign(FsError {
        kind: error.kind(),
        code,
        message,
    })
}

/// `readFile(path, "utf8")`: bytes that are not UTF-8 become replacement characters.
pub fn read_text(path: impl AsRef<Path>) -> Result<String, orrery_base::OrreryError> {
    let path: PathBuf = path.as_ref().to_owned();
    match std::fs::read(&path) {
        Ok(bytes) => Ok(match String::from_utf8(bytes) {
            Ok(text) => text,
            Err(error) => String::from_utf8_lossy(error.as_bytes()).into_owned(),
        }),
        Err(error) => Err(node_error(&error, "open", &path)),
    }
}

/// Whether `error` is Node's `code`.
pub fn is_fs_code(error: &orrery_base::OrreryError, code: &str) -> bool {
    error.downcast_ref::<FsError>().is_some_and(|error| error.code == code)
}

/// `realpath(path)`, without the `\\?\` prefix Windows puts in front.
pub fn real_path(path: impl AsRef<Path>) -> Result<PathBuf, orrery_base::OrreryError> {
    let path = path.as_ref();
    let real = std::fs::canonicalize(path).map_err(|error| node_error(&error, "realpath", path))?;
    let Some(text) = real.to_str().filter(|_| cfg!(windows)) else {
        return Ok(real);
    };
    Ok(match text.strip_prefix(r"\\?\UNC\") {
        Some(share) => PathBuf::from(format!(r"\\{share}")),
        None => PathBuf::from(text.strip_prefix(r"\\?\").unwrap_or(text)),
    })
}
