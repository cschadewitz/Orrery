//! #1933: a hook's program or interpreter whose real path lies inside a directory agents can write
//! is refused, on Linux (real symbolic links) and on Windows (a simulated file system with a
//! junction, since this runs on Linux too).

use orrery_base::{LocalBoxFuture, json};
use orrery_core::hooks::*;

fn command(program: &str, interpreter: Option<&str>) -> HookDefinition {
    let mut value = json!({ "id": "h", "event": "run.finished", "command": { "program": program } });
    if let Some(interpreter) = interpreter {
        value["command"]["interpreter"] = json!(interpreter);
    }
    orrery_js::json::from_value(value).unwrap()
}

async fn issues(
    definition: &HookDefinition,
    root: &str,
    variables: &HookCommandVariables,
    rules: HookPathRules,
    real_path_of: &dyn RealPathOf,
) -> Vec<(String, String)> {
    hook_program_location_issues(
        &[LocatedHook {
            path: vec!["hooks".into(), "list".into(), 0.into()],
            definition,
        }],
        &[HookRefusedRoot {
            source: "workspace.root".into(),
            path: root.into(),
        }],
        &HookLocationOptions {
            variables,
            rules,
            real_path_of,
        },
    )
    .await
    .unwrap()
    .into_iter()
    .map(|issue| (format_hook_issue_path(&issue.path), issue.message))
    .collect()
}

#[cfg(unix)]
mod real_links {
    use super::*;
    use std::fs;
    use std::os::unix::fs::symlink;

    struct Dirs {
        _temp: tempfile::TempDir,
        base: String,
        workspace: String,
        outside: String,
    }

    fn dirs() -> Dirs {
        let temp = tempfile::tempdir().unwrap();
        let base = fs::canonicalize(temp.path()).unwrap();
        let (workspace, outside) = (base.join("workspace"), base.join("outside"));
        fs::create_dir_all(workspace.join("hooks")).unwrap();
        fs::create_dir_all(outside.join("hooks")).unwrap();
        fs::write(workspace.join("hooks/deny.sh"), "#!/bin/sh\nexit 2\n").unwrap();
        fs::write(outside.join("hooks/ok.sh"), "#!/bin/sh\nexit 0\n").unwrap();
        // A link outside the workspace to a program inside it, and a link to the workspace itself.
        symlink(workspace.join("hooks/deny.sh"), outside.join("hooks/linked.sh")).unwrap();
        symlink(&workspace, outside.join("ws-link")).unwrap();
        let text = |path: std::path::PathBuf| path.to_str().unwrap().to_owned();
        Dirs {
            _temp: temp,
            base: text(base),
            workspace: text(workspace),
            outside: text(outside),
        }
    }

    impl Dirs {
        async fn issues(&self, program: &str, interpreter: Option<&str>) -> Vec<(String, String)> {
            let variables = hook_command_variables(&format!("{}/config", self.base), PathFlavour::Posix);
            issues(
                &command(program, interpreter),
                &self.workspace,
                &variables,
                hook_path_rules("linux"),
                &NativeRealPath,
            )
            .await
        }
    }

    #[tokio::test]
    async fn a_program_outside_every_workspace_is_taken() {
        let dirs = dirs();
        assert_eq!(
            dirs.issues(&format!("{}/hooks/ok.sh", dirs.outside), None).await,
            vec![]
        );
    }

    #[tokio::test]
    async fn a_program_inside_the_workspace_is_refused_however_it_is_reached() {
        let dirs = dirs();
        let (workspace, outside) = (&dirs.workspace, &dirs.outside);
        for program in [
            format!("{workspace}/hooks/deny.sh"),
            format!("{outside}/hooks/linked.sh"),
            format!("{outside}/ws-link/hooks/deny.sh"),
            format!("{outside}/../workspace/hooks/deny.sh"),
            format!("{outside}/ws-link/hooks/../hooks/deny.sh"),
            format!("{workspace}/hooks/later/x.sh"),
        ] {
            let found = dirs.issues(&program, None).await;
            assert_eq!(found.len(), 1, "{program}");
            assert_eq!(found[0].0, "hooks.list[0].command.program");
            assert_eq!(
                found[0].1,
                "the program's real path is inside workspace.root, which agents can write; keep hook programs where no agent can write"
            );
            assert!(!found[0].1.contains(&dirs.base));
        }
    }

    #[tokio::test]
    async fn dot_dot_after_a_link_is_read_as_the_kernel_reads_it() {
        let dirs = dirs();
        // outside/ws-link/.. is base (the link's target's parent), so this names base/outside/hooks/ok.sh.
        let program = format!("{}/ws-link/../outside/hooks/ok.sh", dirs.outside);
        assert_eq!(
            hook_real_path(&program, hook_path_rules("linux"), &NativeRealPath)
                .await
                .unwrap(),
            format!("{}/hooks/ok.sh", dirs.outside)
        );
        assert_eq!(dirs.issues(&program, None).await, vec![]);
    }

    #[tokio::test]
    async fn an_absolute_interpreter_is_checked_and_a_bare_name_is_left_to_trust_time() {
        let dirs = dirs();
        let program = format!("{}/hooks/ok.sh", dirs.outside);
        let inside = format!("{}/ws-link/hooks/deny.sh", dirs.outside);
        let found = dirs.issues(&program, Some(&inside)).await;
        assert_eq!(
            found.iter().map(|(path, _)| path.as_str()).collect::<Vec<_>>(),
            ["hooks.list[0].command.interpreter"]
        );
        assert_eq!(dirs.issues(&program, Some("node")).await, vec![]);
    }

    #[tokio::test]
    async fn the_hooks_directory_is_expanded_before_the_check() {
        let dirs = dirs();
        let variables = hook_command_variables(&dirs.workspace, PathFlavour::Posix);
        let found = issues(
            &command("${ORRERY_HOOKS_DIR}/deny.sh", None),
            &dirs.workspace,
            &variables,
            hook_path_rules("linux"),
            &NativeRealPath,
        )
        .await;
        assert_eq!(found.len(), 1);
    }
}

struct Loop;

impl RealPathOf for Loop {
    fn real_path<'a>(&'a self, path: &'a str) -> LocalBoxFuture<'a, Result<String, Option<String>>> {
        Box::pin(async move {
            if path.ends_with("loop") {
                Err(Some("ELOOP".into()))
            } else {
                Ok(path.to_owned())
            }
        })
    }
}

#[tokio::test]
async fn a_real_path_that_cannot_be_found_is_refused_and_not_guessed() {
    let variables = hook_command_variables("/c", PathFlavour::Posix);
    let found = issues(
        &command("/x/loop", None),
        "/w",
        &variables,
        hook_path_rules("linux"),
        &Loop,
    )
    .await;
    assert_eq!(
        found,
        [(
            "hooks.list[0].command.program".to_owned(),
            "the program's real path cannot be found: its real path cannot be resolved".to_owned()
        )]
    );
    let found = issues(
        &command("/x", None),
        "/w/loop",
        &variables,
        hook_path_rules("linux"),
        &Loop,
    )
    .await;
    assert_eq!(
        found[0].1,
        "the real path of workspace.root cannot be found, so the program cannot be shown to lie outside it"
    );
}

/// A Windows file system: `C:\Work` holds the workspace, `D:\Hooks\link` is a junction to it.
struct Windows;

impl RealPathOf for Windows {
    fn real_path<'a>(&'a self, path: &'a str) -> LocalBoxFuture<'a, Result<String, Option<String>>> {
        Box::pin(async move {
            let lower = path.to_lowercase().replace('/', "\\");
            for (from, to) in [
                ("d:\\hooks\\link", "C:\\Work"),
                ("c:\\work", "C:\\Work"),
                ("d:\\hooks", "D:\\Hooks"),
                ("c:\\", "C:\\"),
                ("d:\\", "D:\\"),
            ] {
                if lower == from || lower.starts_with(&format!("{from}\\")) {
                    let rest = &path[from.len()..];
                    let resolved = format!("{to}{}", rest.replace('/', "\\"));
                    let known = ["", "\\ok.cmd", "\\hooks", "\\hooks\\deny.cmd"]
                        .iter()
                        .any(|tail| resolved.to_lowercase() == format!("{}{tail}", to.to_lowercase()));
                    return if known || rest.is_empty() {
                        Ok(resolved)
                    } else {
                        Err(Some("ENOENT".into()))
                    };
                }
            }
            Err(Some("ENOENT".into()))
        })
    }
}

async fn on_windows(program: &str) -> Vec<String> {
    let variables = hook_command_variables("D:\\Config", PathFlavour::Win32);
    issues(
        &command(program, None),
        "c:\\WORK",
        &variables,
        hook_path_rules("win32"),
        &Windows,
    )
    .await
    .into_iter()
    .map(|(_, message)| message)
    .collect()
}

#[tokio::test]
async fn on_windows_a_program_on_another_drive_is_taken() {
    assert_eq!(on_windows("D:\\Hooks\\ok.cmd").await, Vec::<String>::new());
}

#[tokio::test]
async fn on_windows_a_program_inside_the_workspace_is_refused_however_it_is_reached() {
    for program in [
        "c:\\work\\hooks\\deny.cmd",
        "D:\\Hooks\\link\\hooks\\deny.cmd",
        "C:\\Work\\hooks\\..\\hooks\\deny.cmd",
        "C:\\Other\\..\\Work\\hooks\\deny.cmd",
        "C:/Work/hooks/deny.cmd",
        "C:\\Work\\new\\x.cmd",
    ] {
        let found = on_windows(program).await;
        assert_eq!(found.len(), 1, "{program}: {found:?}");
        assert!(found[0].contains("inside workspace.root"), "{program}");
    }
}

#[tokio::test]
async fn on_windows_a_path_names_its_drive() {
    let error = hook_real_path("\\Work\\hooks\\deny.cmd", hook_path_rules("win32"), &Windows)
        .await
        .unwrap_err();
    assert_eq!(error.message, "on Windows an absolute path names its drive or share");
    let found = on_windows("/Work/hooks/deny.cmd").await;
    assert!(found[0].contains("drive or share"));
}

#[test]
fn a_root_holds_what_is_in_it_by_whole_path_component() {
    let posix = hook_path_rules("linux");
    for (root, child, inside) in [
        ("/a", "/a", true),
        ("/a", "/a/b", true),
        ("/a/", "/a/b/c", true),
        ("/a", "/ab", false),
        ("/a", "/", false),
        ("/a/b", "/a", false),
        ("/a", "/a/..b", true),
        ("/A", "/a/b", false),
    ] {
        assert_eq!(hook_path_contains(root, child, posix), inside, "{root} {child}");
    }
    let windows = hook_path_rules("win32");
    for (root, child, inside) in [
        ("C:\\Work", "c:\\work\\hooks\\x.cmd", true),
        ("C:\\Work", "C:\\Workshop\\x.cmd", false),
        ("C:\\Work", "D:\\Work\\x.cmd", false),
        ("\\\\server\\share\\repo", "\\\\SERVER\\share\\repo\\x.ps1", true),
    ] {
        assert_eq!(hook_path_contains(root, child, windows), inside, "{root} {child}");
    }
    let mac = hook_path_rules("darwin");
    assert!(mac.case_insensitive && !posix.case_insensitive);
    assert!(hook_path_contains("/Users/me/Repo", "/users/me/repo/x", mac));
}

#[test]
fn the_hooks_directory_is_written_as_its_system_writes_paths() {
    let directory = |config_dir: &str, flavour| hook_command_variables(config_dir, flavour).hooks_dir;
    assert_eq!(directory("D:\\Config", PathFlavour::Win32), "D:\\Config\\hooks");
    assert_eq!(directory("D:\\", PathFlavour::Win32), "D:\\hooks");
    assert_eq!(directory("/", PathFlavour::Posix), "/hooks");
}
