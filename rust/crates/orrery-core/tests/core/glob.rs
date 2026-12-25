//! File patterns, against what Node's `glob` finds (rust/vectors/core/glob.rec.mjs).

use orrery_core::util::glob::{expand_patterns, posix_matches_glob};
use orrery_vectors::Answer;
use serde::Deserialize;

#[derive(Deserialize)]
struct Tree {
    files: Vec<String>,
    links: Vec<(String, String)>,
}

/// These find `README.md` too where case does not count.
const ONLY_CASE_KEEPS_FROM_README: [&str; 2] = ["*a!(a)", "**[a-c]!(a)!(a){,b}{a,}"];

/// Node takes no notice of case on macOS, and an error that names a regular expression shows it by the flag `i`.
/// The answers are recorded on Linux.
fn error_as_recorded(message: &str) -> Answer {
    if cfg!(target_os = "macos") && message.starts_with("Invalid regular expression: ") {
        assert!(message.contains("/iu: "), "{message}");
        return Answer::error(None, &message.replacen("/iu: ", "/u: ", 1), None);
    }
    Answer::error(None, message, None)
}

#[test]
fn finds_what_node_finds() {
    // One deeper than the temporary directory, so that a pattern with `..` finds nothing of other programs.
    let outside = tempfile::tempdir().unwrap();
    let dir = outside.path().join("in");
    let root = dir.to_str().unwrap();
    let tree: Tree = orrery_vectors::load("core/glob.tree").cases()[0].answer.output();
    for file in &tree.files {
        let path = dir.join(file);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, "").unwrap();
    }
    for (link, target) in &tree.links {
        std::os::unix::fs::symlink(target, dir.join(link)).unwrap();
    }
    orrery_vectors::load("core/glob.expand").check(|case| {
        let patterns: Vec<String> = case.input();
        let patterns: Vec<String> = patterns
            .iter()
            .map(|pattern| pattern.replacen("$DIR", root, 1))
            .collect();
        let found = match expand_patterns(&patterns, root) {
            Ok(found) => found,
            Err(error) => return error_as_recorded(error.message()),
        };
        let cut = |path: &String| {
            if path == root {
                "$DIR".into()
            } else {
                path.replacen(&format!("{root}/"), "", 1)
            }
        };
        let mut found: Vec<String> = found.iter().map(cut).collect();
        if cfg!(target_os = "macos")
            && patterns
                .iter()
                .any(|pattern| ONLY_CASE_KEEPS_FROM_README.contains(&pattern.as_str()))
        {
            let readme = found
                .iter()
                .position(|path| path == "README.md")
                .expect("README.md, whatever its case");
            found.remove(readme);
        }
        Answer::json(&found)
    });
}

#[derive(Deserialize)]
struct Match {
    path: String,
    pattern: String,
    times: Option<usize>,
}

#[test]
fn matches_what_node_matches() {
    orrery_vectors::load("core/glob.match").check(|case| {
        let Match { path, pattern, times } = case.input();
        match posix_matches_glob(&path, &pattern.repeat(times.unwrap_or(1))) {
            Ok(matched) => Answer::json(&matched),
            Err(error) => error_as_recorded(error.message()),
        }
    });
}

/// Node runs out of stack at some depth and throws; the same pattern must not end the daemon.
#[test]
fn refuses_groups_nested_too_deeply() {
    let braces = |n: usize| format!("{}x{}", "{a,".repeat(n), "}".repeat(n));
    let globs = |n: usize| format!("{}x{}", "*(a|".repeat(n), ")".repeat(n));
    let test = |pattern: &str| posix_matches_glob("x", pattern);
    assert!(test(&braces(100)).unwrap());
    assert!(test(&globs(2)).unwrap());
    assert!(test(&format!("{{a{},x}}", "{b,c}".repeat(12))).unwrap());
    test(&globs(100)).unwrap();
    for pattern in [braces(10_000), globs(10_000)] {
        assert_eq!(
            test(&pattern).unwrap_err().to_string(),
            "Maximum call stack size exceeded"
        );
    }
}
