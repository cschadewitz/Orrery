//! #1934: an interpreter or shell named by a bare name is resolved on PATH when a hook is trusted,
//! to the absolute path the trust records; never through the working directory, never guessed.

use std::cell::RefCell;

use orrery_base::LocalBoxFuture;
use orrery_core::hooks::{RealPathOf, hook_path_rules};
use orrery_store::{HookInterpreterOptions, resolve_hook_interpreter};
use orrery_testkit::local;
use pretty_assertions::assert_eq;

type Env = Vec<(String, String)>;

fn env(entries: &[(&str, &str)]) -> Env {
    let entries = entries.iter();
    entries
        .map(|(name, value)| (name.to_string(), value.to_string()))
        .collect()
}

#[cfg(unix)]
mod posix {
    use std::os::unix::fs::symlink;

    use pretty_assertions::assert_eq;

    use super::*;
    use crate::support::{TempDir, executable};

    #[test]
    fn takes_the_first_executable_regular_file_on_path_links_resolved() {
        local(async {
            let base = TempDir::new();
            let base = std::fs::canonicalize(base.path()).unwrap();
            let at = |name: &str| format!("{}/{name}", base.to_str().unwrap());
            executable(&at("first/node"), "#!/bin/sh\n", 0o644); // not executable: skipped
            std::fs::create_dir(at("first/python3")).unwrap(); // a directory: skipped
            executable(&at("real/node-22"), "#!/bin/sh\n", 0o755);
            std::fs::create_dir(at("second")).unwrap();
            symlink(at("real/node-22"), at("second/node")).unwrap();
            executable(&at("third/node"), "#!/bin/sh\n", 0o755);
            let path = ["first", "second", "third"].map(at).join(":");
            let env = env(&[("PATH", &path)]);
            let options = HookInterpreterOptions {
                env: Some(&env),
                ..Default::default()
            };
            assert_eq!(
                resolve_hook_interpreter("node", options).await.unwrap(),
                at("real/node-22")
            );
        });
    }

    #[test]
    fn an_absolute_interpreter_is_its_real_path_and_a_missing_name_is_an_error() {
        local(async {
            let base = TempDir::new();
            let base = std::fs::canonicalize(base.path()).unwrap();
            let base = base.to_str().unwrap();
            let (real, link) = (format!("{base}/bin/sh-real"), format!("{base}/bin/sh-link"));
            executable(&real, "#!/bin/sh\n", 0o755);
            symlink(&real, &link).unwrap();
            let found = resolve_hook_interpreter(&link, HookInterpreterOptions::default()).await;
            assert_eq!(found.unwrap(), real);
            let env = env(&[("PATH", base)]);
            let options = HookInterpreterOptions {
                env: Some(&env),
                ..Default::default()
            };
            let missing = resolve_hook_interpreter("no-such-interpreter", options).await;
            let missing = missing.unwrap_err();
            assert_eq!(missing.message, "'no-such-interpreter' was not found on PATH");
        });
    }
}

/// A path's own spelling, as if no link were on it.
struct AsWritten;

impl RealPathOf for AsWritten {
    fn real_path<'a>(&'a self, path: &'a str) -> LocalBoxFuture<'a, Result<String, Option<String>>> {
        Box::pin(async move { Ok(path.to_owned()) })
    }
}

/// What `word` resolves to on `platform` when only `files` may be executed, and the paths tried.
async fn lookup(platform: &str, word: &str, env: Env, files: &[&str]) -> (Result<String, String>, Vec<String>) {
    let tried = RefCell::new(Vec::new());
    let executable = |path: String| -> LocalBoxFuture<'static, bool> {
        let runs = files.contains(&path.as_str());
        tried.borrow_mut().push(path);
        Box::pin(async move { runs })
    };
    let options = HookInterpreterOptions {
        env: Some(&env),
        rules: hook_path_rules(platform),
        real_path_of: &AsWritten,
        executable: Some(&executable),
    };
    let found = resolve_hook_interpreter(word, options).await;
    (found.map_err(|error| error.message), tried.into_inner())
}

#[test]
fn never_looks_in_the_working_directory() {
    local(async {
        let env = env(&[("PATH", "::.:node_modules/.bin:/opt/tools")]);
        let (found, tried) = lookup("linux", "node", env, &[]).await;
        assert!(found.is_err());
        assert_eq!(tried, ["/opt/tools/node"]);
    });
}

#[test]
fn windows_tries_the_name_as_written_then_each_pathext_extension() {
    local(async {
        let files = [r"C:\Tools\pwsh.exe", r"C:\Python\py.cmd", r"D:\Bin\node.EXE"];
        let tools = env(&[("Path", r"relative;C:\Tools"), ("PATHEXT", ".COM;.EXE")]);
        let (found, tried) = lookup("win32", "pwsh", tools, &files).await;
        assert_eq!(found.unwrap(), r"C:\Tools\pwsh.exe");
        // `relative` was never tried; .com before .exe.
        assert_eq!(tried, [r"C:\Tools\pwsh.com", r"C:\Tools\pwsh.exe"]);
        let python = env(&[("PATH", r"C:\Python")]);
        let (found, _) = lookup("win32", "py.cmd", python, &files).await;
        assert_eq!(found.unwrap(), r"C:\Python\py.cmd");
        // PATHEXT unset: .COM;.EXE;.BAT;.CMD.
        let elsewhere = env(&[("PATH", r"D:\Elsewhere")]);
        let (found, tried) = lookup("win32", "node", elsewhere, &files).await;
        assert_eq!(found.unwrap_err(), "'node' was not found on PATH");
        let expected = ["com", "exe", "bat", "cmd"].map(|name| format!(r"D:\Elsewhere\node.{name}"));
        assert_eq!(tried, expected);
    });
}
