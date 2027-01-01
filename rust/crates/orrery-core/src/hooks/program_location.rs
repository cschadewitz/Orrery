//! Hooks (#1933, experimental flag `hooks`; docs/hooks.md): where a command hook's program and
//! interpreter may not be. An agent can write its workspace, its git worktrees, its sandbox's
//! `writePaths` and its session's additional directories, so a program or interpreter whose real
//! path lies inside any of them is refused: otherwise an agent could edit a hook it is subject to.
//! Only roots on the daemon's own machine count (a local host), since a hook runs there.
//!
//! An interpreter given as a bare name is looked up on `PATH` when the hook is trusted (#1934) and
//! checked then; an absolute one is checked here. Issues name the root's configuration key, never a
//! path from the file.

use orrery_base::Result;
use orrery_model::hooks::{HookCommandVariables, HookDefinition, PathIssue, PathSegment, expand_hook_word};

use super::real_path::{HookPathError, HookPathRules, NativeRealPath, RealPathOf, hook_path_contains, hook_real_path};

/// A directory agents can write, by the configuration key that names it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HookRefusedRoot {
    pub source: String,
    pub path: String,
}

/// A hook and where its definition sits in its file.
#[derive(Debug, Clone)]
pub struct LocatedHook<'a> {
    pub path: Vec<PathSegment>,
    pub definition: &'a HookDefinition,
}

pub struct HookLocationOptions<'a> {
    pub variables: &'a HookCommandVariables,
    pub rules: HookPathRules,
    pub real_path_of: &'a dyn RealPathOf,
}

impl<'a> HookLocationOptions<'a> {
    pub fn new(variables: &'a HookCommandVariables) -> Self {
        Self {
            variables,
            rules: HookPathRules::default(),
            real_path_of: &NativeRealPath,
        }
    }
}

/// Why a command hook's program or absolute interpreter may not run where it is. The issue's path
/// starts with the hook's own.
pub async fn hook_program_location_issues(
    hooks: &[LocatedHook<'_>],
    roots: &[HookRefusedRoot],
    options: &HookLocationOptions<'_>,
) -> Result<Vec<PathIssue>> {
    let rules = options.rules;
    let mut real_roots = Vec::with_capacity(roots.len());
    for root in roots {
        real_roots.push((root, hook_real_path(&root.path, rules, options.real_path_of).await.ok()));
    }
    let mut issues = Vec::new();
    for hook in hooks {
        let Some(command) = &hook.definition.command else {
            continue;
        };
        let mut words = vec![("program", &command.program)];
        if let Some(interpreter) = &command.interpreter
            && interpreter.contains(['\\', '/'])
        {
            words.push(("interpreter", interpreter));
        }
        for (key, word) in words {
            let mut at = hook.path.clone();
            at.extend(["command".into(), key.into()]);
            let mut issue = |message: String| {
                issues.push(PathIssue {
                    path: at.clone(),
                    message,
                });
            };
            let word = expand_hook_word(word, options.variables)?;
            let real = match hook_real_path(&word, rules, options.real_path_of).await {
                Ok(real) => real,
                Err(HookPathError { message, .. }) => {
                    issue(format!("the {key}'s real path cannot be found: {message}"));
                    continue;
                }
            };
            for (HookRefusedRoot { source, .. }, root) in &real_roots {
                match root {
                    None => issue(format!(
                        "the real path of {source} cannot be found, so the {key} cannot be shown to lie outside it"
                    )),
                    Some(root) if hook_path_contains(root, &real, rules) => issue(format!(
                        "the {key}'s real path is inside {source}, which agents can write; keep hook programs where no agent can write"
                    )),
                    Some(_) => {}
                }
            }
        }
    }
    Ok(issues)
}
