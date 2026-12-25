//! Reading files as Node does. Synchronous: a caller on the runtime wraps a whole job of these in
//! `spawn_blocking`.

use orrery_base::{NodeError, NodeResult as _, OrreryError};

/// `readFile(path, "utf8")`: bytes that are not UTF-8 become replacement characters.
pub fn read_text(path: &str) -> Result<String, OrreryError> {
    match std::fs::read(path) {
        Ok(bytes) => Ok(orrery_js::buffer::to_utf8(&bytes)),
        // Node opens a directory without trouble and fails on the read, which names no path.
        Err(error) if error.kind() == std::io::ErrorKind::IsADirectory => {
            Err(OrreryError::foreign(NodeError::new(&error, "read")))
        }
        Err(error) => Err(error).node("open", path),
    }
}

/// `realpath(path)`, without the `\\?\` prefix Windows puts in front.
pub fn real_path(path: &str) -> Result<String, OrreryError> {
    let real = std::fs::canonicalize(path)
        .node("realpath", path)?
        .to_string_lossy()
        .into_owned();
    if !cfg!(windows) {
        return Ok(real);
    }
    Ok(match real.strip_prefix(r"\\?\UNC\") {
        Some(share) => format!(r"\\{share}"),
        None => real.strip_prefix(r"\\?\").unwrap_or(&real).to_owned(),
    })
}
