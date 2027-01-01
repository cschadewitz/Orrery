//! Hooks (#1934, experimental flag `hooks`; docs/hooks.md): the absolute path a command hook's
//! interpreter or shell resolves to when the hook is trusted. The trust record keeps that path,
//! the trust hash covers it, and the hook runs it by that path, never by a later search.
//!
//! - An interpreter written as an absolute path is that path, links resolved (`hook_real_path`).
//! - A bare name (an interpreter such as `node`, or a `shell`) is looked up on `PATH` in order.
//!   Only absolute `PATH` entries count: an empty or relative entry would mean the daemon's
//!   working directory, which may be a workspace. POSIX: the first regular file the daemon may
//!   execute. Windows: the name as written when it has an extension, then the name with each
//!   `PATHEXT` extension (`.COM;.EXE;.BAT;.CMD` when unset), the first regular file found. The
//!   current directory, which Windows' own search tries first, is never tried.
//! - Nothing found is an error, never a guess.

use orrery_base::LocalBoxFuture;
use orrery_base::child_process::process_env;
use orrery_base::node_path::{posix, win32};
use orrery_core::hooks::{HookPathError, HookPathRules, NativeRealPath, PathFlavour, RealPathOf, hook_real_path};
use orrery_sys::fs::{self, Access};

/// Whether a path is a regular file this process may execute; given only by tests.
pub type HookExecutable<'a> = &'a dyn Fn(String) -> LocalBoxFuture<'static, bool>;

pub struct HookInterpreterOptions<'a> {
    /// Default: this process's environment (`PATH`, and `PATHEXT` on Windows).
    pub env: Option<&'a [(String, String)]>,
    pub rules: HookPathRules,
    pub real_path_of: &'a dyn RealPathOf,
    pub executable: Option<HookExecutable<'a>>,
}

impl Default for HookInterpreterOptions<'_> {
    fn default() -> Self {
        HookInterpreterOptions {
            env: None,
            rules: HookPathRules::default(),
            real_path_of: &NativeRealPath,
            executable: None,
        }
    }
}

/// The extensions Windows tries when `PATHEXT` is unset.
const DEFAULT_PATHEXT: &str = ".COM;.EXE;.BAT;.CMD";

async fn regular_executable(path: &str, flavour: PathFlavour) -> bool {
    match fs::stat(path).await {
        Ok(info) if info.is_file() => flavour == PathFlavour::Win32 || fs::access(path, Access::X_OK).await.is_ok(),
        _ => false,
    }
}

/// Case-insensitive lookup of `name` in `env`, as Windows reads its environment.
fn variable<'a>(env: &'a [(String, String)], name: &str, flavour: PathFlavour) -> Option<&'a str> {
    let named = |(key, _): &&(String, String)| match flavour {
        PathFlavour::Posix => key == name,
        PathFlavour::Win32 => key.to_uppercase() == name,
    };
    env.iter().find(named).map(|(_, value)| value.as_str())
}

/// `/^\.[A-Za-z0-9]+$/`
fn is_extension(text: &str) -> bool {
    text.strip_prefix('.')
        .is_some_and(|rest| !rest.is_empty() && rest.bytes().all(|byte| byte.is_ascii_alphanumeric()))
}

/// The absolute real path `word` (an absolute path or a bare name) resolves to.
pub async fn resolve_hook_interpreter(
    word: &str,
    options: HookInterpreterOptions<'_>,
) -> Result<String, HookPathError> {
    let HookInterpreterOptions {
        env,
        rules,
        real_path_of,
        executable,
    } = options;
    if word.contains(['\\', '/']) {
        return hook_real_path(word, rules, real_path_of).await;
    }
    let windows = rules.flavour == PathFlavour::Win32;
    let own_env = if env.is_none() { process_env() } else { Vec::new() };
    let env = env.unwrap_or(&own_env);
    let directories = variable(env, "PATH", rules.flavour).unwrap_or_default();
    let directories = directories.split(if windows { ';' } else { ':' });
    let mut names = Vec::new();
    if !windows || !win32::extname(word).is_empty() {
        names.push(word.to_owned());
    }
    if windows {
        let extensions = variable(env, "PATHEXT", PathFlavour::Win32).unwrap_or(DEFAULT_PATHEXT);
        let extensions = extensions.split(';').filter(|extension| is_extension(extension));
        names.extend(extensions.map(|extension| format!("{word}{}", extension.to_ascii_lowercase())));
    }
    for directory in directories.filter(|entry| !entry.is_empty() && rules.is_absolute(entry)) {
        for name in &names {
            let parts = [directory, name.as_str()];
            let candidate = if windows {
                win32::join(&parts)
            } else {
                posix::join(&parts)
            };
            let runs = match executable {
                Some(executable) => executable(candidate.clone()).await,
                None => regular_executable(&candidate, rules.flavour).await,
            };
            if runs {
                return hook_real_path(&candidate, rules, real_path_of).await;
            }
        }
    }
    Err(HookPathError {
        message: format!("'{word}' was not found on PATH"),
        code: Some("ENOENT".to_owned()),
    })
}
