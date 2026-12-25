//! Refuses a workspace that carries the marker of managed typed permissions, from
//! `assertNoUnownedTypedWorkspace` in packages/cli/src/typed-workspace-gate.ts.
//!
//! The rest of that file, the managed owner itself, is made by no command and accepts no build, so
//! it is not ported.

use std::io::ErrorKind;
use std::path::Path;

use orrery_base::{NodeResult as _, OrreryError, Result, node_path};

/// The marker's name, and its name from before the rename to Orrery: a workspace marked then is
/// still fenced.
const MARKERS: [&str; 2] = [
    ".orrery-typed-workspace",
    ".orca-typed-workspace", // rename-keep: pre-rename marker, still fences
];

/// Fails when a path or any directory above it is marked.
pub fn assert_no_unowned_typed_workspace(paths: &[&str]) -> Result<()> {
    let paths: Vec<String> = paths.iter().map(|path| node_path::resolve(&[path])).collect();
    for dir in paths.iter().flat_map(|path| Path::new(path).ancestors()) {
        for marker in MARKERS {
            let marker = dir.join(marker);
            match marker.symlink_metadata() {
                Ok(_) => {
                    return Err(OrreryError::new(
                        "CONFIG_INVALID",
                        "Typed workspace compatibility unavailable: trusted Linux inspection bridge required. Keep \
                         enrollment and recovery evidence intact.",
                    ));
                }
                Err(error) if error.kind() == ErrorKind::NotFound => {}
                Err(error) => return Err(error).node("lstat", &marker.to_string_lossy()),
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refuses_a_marked_directory_and_everything_below_it() {
        let dir = tempfile::tempdir().unwrap();
        let (inside, beside) = (dir.path().join("a/b"), dir.path().join("c"));
        let check =
            |path: &Path| assert_no_unowned_typed_workspace(&[beside.to_str().unwrap(), path.to_str().unwrap()]);
        check(&inside).unwrap();
        std::fs::create_dir(dir.path().join("a")).unwrap();
        std::fs::write(dir.path().join("a").join(MARKERS[1]), "").unwrap();
        assert!(
            check(&inside)
                .unwrap_err()
                .message()
                .contains("trusted Linux inspection bridge required")
        );
        check(&inside.join("../../../c")).unwrap();
        check(dir.path()).unwrap();
    }
}
