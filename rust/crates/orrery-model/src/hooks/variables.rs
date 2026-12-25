//! Hooks (#1933, experimental flag `hooks`; docs/hooks.md): the two variables a command hook's words
//! may reference, and their expansion. `${ORRERY_CONFIG_DIR}` is the directory of the
//! configuration file the daemon loaded; `${ORRERY_HOOKS_DIR}` is its `hooks` subdirectory. They
//! are expanded where definitions are loaded (to check program locations) and when a hook is
//! trusted; no other `${…}` is accepted (the command handler's schema), and payload values are never
//! expanded. A program under either directory is still refused when that directory lies inside a
//! workspace root (`hook_program_location_issues`), so they help only with a configuration kept
//! outside every workspace.

use orrery_base::{OrreryError, Result};

/// The only `${…}` references a command's words may hold, resolved when the hook is trusted.
pub const HOOK_COMMAND_VARIABLES: [&str; 2] = ["ORRERY_HOOKS_DIR", "ORRERY_CONFIG_DIR"];

/// Which path rules a host has.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PathFlavour {
    Posix,
    Win32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HookCommandVariables {
    pub config_dir: String,
    pub hooks_dir: String,
}

impl HookCommandVariables {
    fn get(&self, name: &str) -> Option<&str> {
        match name {
            "ORRERY_CONFIG_DIR" => Some(&self.config_dir),
            "ORRERY_HOOKS_DIR" => Some(&self.hooks_dir),
            _ => None,
        }
    }
}

/// The variables for a configuration file in `config_dir` (absolute), on `platform`.
pub fn hook_command_variables(config_dir: &str, platform: PathFlavour) -> HookCommandVariables {
    let windows = platform == PathFlavour::Win32;
    let separator = if windows { "\\" } else { "/" };
    let ends = config_dir.ends_with('/') || (windows && config_dir.ends_with('\\'));
    HookCommandVariables {
        config_dir: config_dir.to_owned(),
        hooks_dir: format!("{config_dir}{}hooks", if ends { "" } else { separator }),
    }
}

/// `word` with each `${ORRERY_*}` reference replaced. A reference to anything else is an error.
pub fn expand_hook_word(word: &str, variables: &HookCommandVariables) -> Result<String> {
    // A linear scan (no backtracking regular expression): each `${` up to the next `}`.
    let mut out = String::new();
    let mut rest = word;
    while let Some(open) = rest.find("${") {
        let after = &rest[open + 2..];
        let Some(close) = after.find('}') else { break };
        let name = &after[..close];
        let value = variables
            .get(name)
            .ok_or_else(|| OrreryError::plain(format!("${{{name}}} is not a hook command variable")))?;
        out.push_str(&rest[..open]);
        out.push_str(value);
        rest = &after[close + 1..];
    }
    out.push_str(rest);
    Ok(out)
}
