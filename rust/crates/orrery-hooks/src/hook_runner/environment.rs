//! Hooks (#1935, experimental flag `hooks`; docs/hooks.md "The `command` handler's contract"): the
//! environment a command hook starts with. Pure: built from an explicit base, never by copying
//! the daemon's environment and removing what looks secret.
//!
//! In order, each later layer replacing an earlier one's variable of the same name:
//!
//! 1. From the daemon's environment, only [`HOOK_INHERITED_ENV`] (plus [`HOOK_INHERITED_ENV_WINDOWS`]
//!    on Windows), each only when set.
//! 2. The hook's own `env`, its secret references already read (`resolve_hook_secret_env`).
//! 3. Orrery's `ORRERY_HOOK_*` variables. A hook's `env` may not name any `ORRERY_` variable.
//!
//! Windows variable names are case-insensitive, so there a name is matched without regard to case
//! and one spelling is kept.

use indexmap::IndexMap;
use orrery_model::HookEventName;
use orrery_model::hooks::PathFlavour;

use super::command_line::HookCommandRefused;

/// What a hook inherits from the daemon on every platform, when set.
pub const HOOK_INHERITED_ENV: [&str; 8] = ["PATH", "HOME", "USERPROFILE", "TMPDIR", "TEMP", "TMP", "LANG", "LC_ALL"];
/// What a hook also inherits on Windows, when set.
pub const HOOK_INHERITED_ENV_WINDOWS: [&str; 2] = ["SystemRoot", "ComSpec"];

/// An environment, in the order its variables were set.
pub type HookEnv = IndexMap<String, String>;

/// Where a delivery stands: its event, hook and delivery, and the run and step it is for.
#[derive(Debug, Clone)]
pub struct HookEnvironmentContext {
    pub event: HookEventName,
    pub hook_id: String,
    pub delivery_id: String,
    pub run_id: Option<String>,
    pub step_run_id: Option<String>,
    /// Informational only: a hook never runs in the workspace.
    pub workspace_dir: Option<String>,
    /// The hook's fresh scratch directory, also its working directory.
    pub scratch: String,
}

/// The `ORRERY_HOOK_*` and run variables for `context`; absent ones are left out.
pub fn orrery_hook_variables(context: &HookEnvironmentContext) -> HookEnv {
    [
        ("ORRERY_HOOK_EVENT", Some(context.event.as_str())),
        ("ORRERY_HOOK_ID", Some(context.hook_id.as_str())),
        ("ORRERY_HOOK_DELIVERY_ID", Some(context.delivery_id.as_str())),
        ("ORRERY_RUN_ID", context.run_id.as_deref()),
        ("ORRERY_STEP_RUN_ID", context.step_run_id.as_deref()),
        ("ORRERY_WORKSPACE_DIR", context.workspace_dir.as_deref()),
        ("ORRERY_HOOK_SCRATCH", Some(context.scratch.as_str())),
    ]
    .into_iter()
    .filter_map(|(name, value)| Some((name.to_owned(), value?.to_owned())))
    .collect()
}

/// The name `name` is stored under in `env` on `platform`, if any.
fn existing_name(env: &HookEnv, name: &str, platform: PathFlavour) -> Option<String> {
    if platform != PathFlavour::Win32 {
        return env.contains_key(name).then(|| name.to_owned());
    }
    let folded = name.to_uppercase();
    env.keys().find(|key| key.to_uppercase() == folded).cloned()
}

/// The environment a hook starts with. Refuses a hook `env` that names an `ORRERY_` variable.
///
/// - `base`: the daemon's environment. Only the inherited names are read from it.
/// - `hook_env`: the hook's own variables, every secret reference already read.
pub fn hook_environment(
    base: &HookEnv,
    platform: PathFlavour,
    context: &HookEnvironmentContext,
    hook_env: &HookEnv,
) -> Result<HookEnv, HookCommandRefused> {
    let mut env = HookEnv::new();
    let mut set = |name: &str, value: &str| {
        if let Some(previous) = existing_name(&env, name, platform) {
            env.shift_remove(&previous);
        }
        env.insert(name.to_owned(), value.to_owned());
    };
    let windows: &[&str] = match platform {
        PathFlavour::Win32 => &HOOK_INHERITED_ENV_WINDOWS,
        PathFlavour::Posix => &[],
    };
    for name in HOOK_INHERITED_ENV.iter().chain(windows) {
        if let Some(value) = existing_name(base, name, platform).and_then(|key| base.get(&key)) {
            set(name, value);
        }
    }
    for (name, value) in hook_env {
        if name.to_uppercase().starts_with("ORRERY_") {
            return Err(HookCommandRefused(
                "a hook's env may not name an ORRERY_ variable; Orrery sets those".to_owned(),
            ));
        }
        // No operating system passes a NUL in the environment: refused before the holder starts (#1948).
        if name.contains('\0') || value.contains('\0') {
            return Err(HookCommandRefused(
                "a hook's env may not hold a NUL character".to_owned(),
            ));
        }
        set(name, value);
    }
    for (name, value) in orrery_hook_variables(context) {
        set(&name, &value);
    }
    Ok(env)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn context() -> HookEnvironmentContext {
        HookEnvironmentContext {
            event: HookEventName::ToolPre,
            hook_id: "no-prod".into(),
            delivery_id: "hd_1".into(),
            run_id: None,
            step_run_id: None,
            workspace_dir: None,
            scratch: "/tmp/orrery-hook-x".into(),
        }
    }

    fn vars(vars: &[(&str, &str)]) -> HookEnv {
        vars.iter()
            .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
            .collect()
    }

    fn daemon() -> HookEnv {
        vars(&[
            ("PATH", "/usr/bin"),
            ("HOME", "/home/d"),
            ("LANG", "C.UTF-8"),
            ("TMPDIR", "/tmp"),
            ("ANTHROPIC_API_KEY", "sk-daemon"),
            ("ORRERY_EXPERIMENTAL", "hooks"),
            ("SystemRoot", "C:\\Windows"),
        ])
    }

    #[test]
    fn takes_only_the_allow_list_from_the_daemon_and_orrerys_variables_last() {
        let env = hook_environment(&daemon(), PathFlavour::Posix, &context(), &vars(&[("EXTRA", "1")]));
        assert_eq!(
            env.unwrap(),
            vars(&[
                ("PATH", "/usr/bin"),
                ("HOME", "/home/d"),
                ("TMPDIR", "/tmp"),
                ("LANG", "C.UTF-8"),
                ("EXTRA", "1"),
                ("ORRERY_HOOK_EVENT", "tool.pre"),
                ("ORRERY_HOOK_ID", "no-prod"),
                ("ORRERY_HOOK_DELIVERY_ID", "hd_1"),
                ("ORRERY_HOOK_SCRATCH", "/tmp/orrery-hook-x"),
            ])
        );
    }

    #[test]
    fn adds_the_run_step_and_workspace_when_the_delivery_has_them() {
        let context = HookEnvironmentContext {
            run_id: Some("run_1".into()),
            step_run_id: Some("step_1".into()),
            workspace_dir: Some("/w".into()),
            ..context()
        };
        let env = hook_environment(&HookEnv::new(), PathFlavour::Posix, &context, &HookEnv::new()).unwrap();
        assert_eq!(env["ORRERY_RUN_ID"], "run_1");
        assert_eq!(env["ORRERY_STEP_RUN_ID"], "step_1");
        assert_eq!(env["ORRERY_WORKSPACE_DIR"], "/w");
    }

    #[test]
    fn on_windows_names_are_matched_without_regard_to_case_and_one_spelling_is_kept() {
        let base = vars(&[
            ("Path", "C:\\bin"),
            ("SYSTEMROOT", "C:\\Windows"),
            ("ComSpec", "C:\\Windows\\System32\\cmd.exe"),
            ("Secret", "x"),
        ]);
        let env = hook_environment(
            &base,
            PathFlavour::Win32,
            &context(),
            &vars(&[("path", "C:\\hook-bin")]),
        );
        let env = env.unwrap();
        assert_eq!(env["path"], "C:\\hook-bin");
        assert_eq!(env["SystemRoot"], "C:\\Windows");
        assert_eq!(env["ComSpec"], "C:\\Windows\\System32\\cmd.exe");
        let paths: Vec<&String> = env.keys().filter(|name| name.to_uppercase() == "PATH").collect();
        assert_eq!(paths, ["path"]);
        assert!(!env.contains_key("Secret"));
    }

    #[test]
    fn on_posix_names_are_exact() {
        let env = hook_environment(
            &vars(&[("Path", "/x")]),
            PathFlavour::Posix,
            &context(),
            &HookEnv::new(),
        );
        assert!(!env.unwrap().contains_key("PATH"));
    }

    #[test]
    fn a_hook_env_naming_an_orrery_variable_or_holding_a_nul_is_refused() {
        for (name, value) in [
            ("ORRERY_HOOK_ID", "x"),
            ("orrery_anything", "x"),
            ("A\0", "x"),
            ("A", "\0"),
        ] {
            let env = hook_environment(&HookEnv::new(), PathFlavour::Posix, &context(), &vars(&[(name, value)]));
            assert!(env.is_err(), "{name:?}");
        }
    }
}
