//! The Rust for the functions that this crate's schemas call: refinements, transforms and messages.
//!
//! Each module lists its own. A schema that calls one that is missing accepts nothing, and the test here
//! names the missing ones.

use orrery_base::Json;
use orrery_js::string;
use orrery_schema::Function;

/// The lists. Add a line for a module.
pub static FUNCTIONS: &[&[Function]] = &[RECOVERY_MANIFEST];

/// No command of the daemon reads a recovery manifest. Its schemas have types here all the same, so they
/// accept what they should.
const RECOVERY_MANIFEST: &[Function] = &[
    Function::is(
        "store/src/recovery-manifest.ts#safeRecoveryPath",
        "44e3a4b5befbfd02",
        |path| path.as_str().is_some_and(safe_recovery_path),
    ),
    Function::is(
        "store/src/recovery-manifest.ts#RecoveryEntrySchema",
        "ded17bcf6ccaa7e4",
        |entry| (entry.get("kind").and_then(Json::as_str) == Some("file")) == entry.get("sha256").is_some(),
    ),
];

fn safe_recovery_path(path: &str) -> bool {
    /// `RECOVERY_LIMITS.maxPathLength`
    const MAX_PATH_LENGTH: usize = 1024;
    let reserved = orrery_js::regexp!(r"^(con|prn|aux|nul|com[1-9]|lpt[1-9])(?:\.|$)", "i");
    !path.is_empty()
        && string::len(path) <= MAX_PATH_LENGTH
        && !path.contains(['\\', ':'])
        && !path.chars().any(|character| character.is_ascii_control())
        && path
            .split('/')
            .all(|part| !matches!(part, "" | "." | "..") && !part.ends_with([' ', '.']) && !reserved.test(part))
}

#[cfg(test)]
mod tests {
    #[test]
    fn every_function_of_a_schema_is_written() {
        crate::generated::GRAPH.check();
    }

    #[test]
    fn a_recovery_path_is_safe_on_every_platform() {
        for path in [
            "runs",
            "runs/run_1.jsonl",
            ".hidden/x",
            "console/com0",
            "a".repeat(1024).as_str(),
        ] {
            assert!(super::safe_recovery_path(path), "{path}");
        }
        for path in [
            "",
            "/runs",
            "runs/",
            "a//b",
            ".",
            "a/../b",
            "a\\b",
            "c:x",
            "a\u{1f}",
            "a\u{7f}",
            "a ",
            "a./b",
            "CON",
            "x/nul.txt",
            "Lpt9",
            "a".repeat(1025).as_str(),
        ] {
            assert!(!super::safe_recovery_path(path), "{path:?}");
        }
    }
}
