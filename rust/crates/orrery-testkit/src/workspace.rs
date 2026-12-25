use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use tempfile::TempDir;

/// A directory that is deleted with the value. Its path is the real one, without links, because
/// the daemon compares paths.
pub struct TempWorkspace {
    path: PathBuf,
    _dir: TempDir,
}

/// The path without links, as Node writes it: Windows puts `\\?\` in front, after which it takes no `/` for a
/// separator.
pub fn real_path(path: impl AsRef<Path>) -> PathBuf {
    let real = path.as_ref().canonicalize().expect("its real path");
    let short = real.to_str().and_then(|path| path.strip_prefix(r"\\?\"));
    short.map_or_else(|| real.clone(), PathBuf::from)
}

/// Write a file that can be run, and make the directories it is in. Another process writes it: were it open for
/// writing here, a child that another test starts at that moment would hold it open, and running it would fail
/// with "text file busy" (ETXTBSY).
#[cfg(unix)]
pub fn write_program(file: impl AsRef<Path>, text: &str) {
    use std::io::Write;
    use std::process::{Command, Stdio};

    let file = file.as_ref();
    fs::create_dir_all(file.parent().expect("a directory")).expect("directories");
    let mut writer = Command::new("/bin/sh")
        .args(["-c", r#"cat > "$0" && chmod 755 "$0""#])
        .arg(file)
        .stdin(Stdio::piped())
        .spawn()
        .expect("a shell");
    let mut stdin = writer.stdin.take().expect("its input");
    stdin.write_all(text.as_bytes()).expect("a program");
    drop(stdin);
    assert!(writer.wait().expect("the shell's exit").success());
}

impl TempWorkspace {
    pub fn new() -> Self {
        Self::within(std::env::temp_dir())
    }

    /// One in this directory, for a test that needs more of its parents than the system's directory
    /// for temporary files gives: on Windows other accounts may be able to write to that one.
    pub fn within(parent: impl AsRef<Path>) -> Self {
        let dir = tempfile::Builder::new()
            .prefix("orrery-test-")
            .tempdir_in(parent)
            .expect("a temporary directory");
        TempWorkspace {
            path: real_path(dir.path()),
            _dir: dir,
        }
    }

    /// A workspace with this `orrery.config.yaml`.
    pub fn with_config(yaml: &str) -> Self {
        let workspace = Self::new();
        workspace.write("orrery.config.yaml", yaml);
        workspace
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// With the system's separators, as Node's `join` gives it.
    pub fn join(&self, relative: &str) -> PathBuf {
        self.path.join(relative.replace('/', std::path::MAIN_SEPARATOR_STR))
    }

    /// Write a file, and make the directories it is in.
    pub fn write(&self, relative: &str, text: &str) -> PathBuf {
        let file = self.join(relative);
        fs::create_dir_all(file.parent().expect("a directory")).expect("directories");
        fs::write(&file, text).expect("a file");
        file
    }

    /// Write a program for `/bin/sh` that can be run at once.
    #[cfg(unix)]
    pub fn script(&self, relative: &str, text: &str) -> PathBuf {
        let file = self.join(relative);
        write_program(&file, &format!("#!/bin/sh\n{text}\n"));
        file
    }

    pub fn read(&self, relative: &str) -> String {
        fs::read_to_string(self.join(relative)).unwrap_or_else(|error| panic!("{relative}: {error}"))
    }

    /// Every file and directory below `relative`, sorted, as paths from it, with `/`.
    pub fn list(&self, relative: &str) -> Vec<String> {
        let root = self.join(relative);
        let mut found = Vec::new();
        let mut open = vec![root.clone()];
        while let Some(dir) = open.pop() {
            for entry in fs::read_dir(&dir).expect("a directory") {
                let entry = entry.expect("an entry");
                found.push(
                    entry
                        .path()
                        .strip_prefix(&root)
                        .expect("below the root")
                        .to_string_lossy()
                        .replace(std::path::MAIN_SEPARATOR, "/"),
                );
                if entry.file_type().expect("its type").is_dir() {
                    open.push(entry.path());
                }
            }
        }
        found.sort();
        found
    }
}

/// The environment without the names from before the rename: `orrery-daemon` says on standard error which of
/// them it ignores, and a machine may have some.
pub fn without_old_names(program: &mut Command) -> &mut Command {
    let old = std::env::vars_os().filter(|(name, _)| name.to_string_lossy().starts_with("ORCA_")); // rename-keep: the old prefix
    old.fold(program, |program, (name, _)| program.env_remove(name))
}

impl Default for TempWorkspace {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_lists_and_cleans_up() {
        let workspace = TempWorkspace::with_config("version: 1\n");
        workspace.write("a/b.txt", "b");
        assert_eq!(workspace.list("."), ["a", "a/b.txt", "orrery.config.yaml"]);
        assert_eq!(workspace.read("a/b.txt"), "b");
        let path = workspace.path().to_owned();
        drop(workspace);
        assert!(!path.exists());
    }
}
