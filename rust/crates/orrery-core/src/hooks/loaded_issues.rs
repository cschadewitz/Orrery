//! Hooks (#1933, experimental flag `hooks`; docs/hooks.md): the checks on hooks that need more than
//! one file or the file system, run wherever definitions are loaded (a configuration generation is
//! prepared, `orrery validate`). The schemas have already checked each file on its own:
//!
//! - a workflow's and its nodes' secret references against the configuration's `secrets`
//!   (`hook_secret_issues`; the daemon's own are checked by `OrreryConfigSchema`);
//! - every command hook's program and absolute interpreter against the directories agents can
//!   write (`hook_program_location_issues`);
//! - a workflow's and its nodes' `http` hook URLs against the configuration's
//!   `hooks.http.allowedUrls` (`hook_http_url_refusal`, #1942; the daemon's own are checked by
//!   `OrreryConfigSchema`);
//! - a workflow's and its nodes' `mcp` hook servers against the capability catalog
//!   (`hook_mcp_server_issue`, #1943; the daemon's own are checked by `OrreryConfigSchema`).
//!
//! Paths are written as `hooks.list[2].command.program` for the daemon's hooks and
//! `workflows.<id>.hooks[0]…` or `workflows.<id>.nodes.<node>.hooks[0]…` for a workflow's.

use orrery_base::Result;
use orrery_model::hooks::{
    HookDefinition, PathSegment, format_hook_issue_path, hook_command_variables, hook_http_url_message,
    hook_http_url_refusal, hook_mcp_server_issue, hook_secret_issues,
};
use orrery_model::workflow::ValidationIssue;
use orrery_model::{OrreryConfig, WorkflowDefinition};

use super::program_location::{HookLocationOptions, LocatedHook, hook_program_location_issues};
use super::real_path::{HookPathRules, NativeRealPath, RealPathOf};
use super::refused_roots::{HookRefusedRootsOptions, hook_refused_roots};

pub struct HookLoadInput<'a> {
    pub config: &'a OrreryConfig,
    pub workflows: &'a [&'a WorkflowDefinition],
    /// The absolute directory of the configuration file.
    pub config_dir: &'a str,
    pub kepler_task_dir: Option<&'a str>,
    pub rules: HookPathRules,
    pub real_path_of: &'a dyn RealPathOf,
}

impl<'a> HookLoadInput<'a> {
    pub fn new(config: &'a OrreryConfig, workflows: &'a [&'a WorkflowDefinition], config_dir: &'a str) -> Self {
        HookLoadInput {
            config,
            workflows,
            config_dir,
            kepler_task_dir: None,
            rules: HookPathRules::default(),
            real_path_of: &NativeRealPath,
        }
    }
}

/// Every problem with the hooks of `config` and `workflows` that the schemas cannot see.
pub async fn hook_load_issues(input: &HookLoadInput<'_>) -> Result<Vec<ValidationIssue>> {
    let config = input.config;
    let mut issues = Vec::new();
    let mut located = locate(vec!["hooks".into(), "list".into()], daemon_list(config));
    for workflow in input.workflows {
        let base = || -> Vec<PathSegment> { vec!["workflows".into(), workflow.id.as_str().into()] };
        let mut own = base();
        own.push("hooks".into());
        let mut hooks = locate(own, workflow.hooks.as_deref().unwrap_or_default());
        for (id, node) in &workflow.nodes {
            let mut at = base();
            at.extend(["nodes".into(), id.as_str().into(), "hooks".into()]);
            hooks.extend(locate(at, node.hooks().map(Vec::as_slice).unwrap_or_default()));
        }
        for hook in &hooks {
            issues.extend(workflow_hook_issues(hook, config));
        }
        located.extend(hooks);
    }
    if located.iter().all(|hook| hook.definition.command.is_none()) {
        return Ok(issues);
    }
    let roots = hook_refused_roots(
        config,
        &HookRefusedRootsOptions {
            kepler_task_dir: input.kepler_task_dir,
            rules: input.rules,
            ..HookRefusedRootsOptions::new(input.config_dir)
        },
    );
    let options = HookLocationOptions {
        variables: &hook_command_variables(input.config_dir, input.rules.flavour),
        rules: input.rules,
        real_path_of: input.real_path_of,
    };
    let locations = hook_program_location_issues(&located, &roots, &options).await?;
    let locations = locations.into_iter();
    issues.extend(locations.map(|issue| ValidationIssue::new(format_hook_issue_path(&issue.path), issue.message)));
    Ok(issues)
}

fn daemon_list(config: &OrreryConfig) -> &[HookDefinition] {
    let list = config.hooks.as_ref().and_then(|hooks| hooks.list.as_deref());
    list.unwrap_or_default()
}

fn locate(base: Vec<PathSegment>, hooks: &[HookDefinition]) -> Vec<LocatedHook<'_>> {
    let at = |index: usize| {
        let mut path = base.clone();
        path.push(index.into());
        path
    };
    let hooks = hooks.iter().enumerate();
    hooks
        .map(|(index, definition)| LocatedHook {
            path: at(index),
            definition,
        })
        .collect()
}

fn workflow_hook_issues(hook: &LocatedHook<'_>, config: &OrreryConfig) -> Vec<ValidationIssue> {
    let issue = |rest: &[PathSegment], message: String| {
        ValidationIssue::new(format_hook_issue_path(&[&hook.path, rest].concat()), message)
    };
    let definition = hook.definition;
    let secrets = hook_secret_issues(definition, config.secrets.as_ref(), &config.hosts);
    let secrets = secrets.into_iter().map(|found| issue(&found.path, found.message));
    // A workflow's http hook posts only where the daemon's configuration allows (#1942).
    let http = config.hooks.as_ref().and_then(|hooks| hooks.http.as_ref());
    let allowed_urls = http.and_then(|http| http.allowed_urls.as_deref());
    let refusal = definition.http.as_ref();
    let refusal = refusal.and_then(|http| hook_http_url_refusal(&http.url, allowed_urls));
    let refusal = refusal.map(|refusal| issue(&["http".into(), "url".into()], hook_http_url_message(refusal).into()));
    // A workflow's mcp hook calls only a catalog server (#1943).
    let missing = definition.mcp.as_ref().and_then(|mcp| {
        let catalog = config.capabilities.as_ref();
        let in_catalog = catalog.is_some_and(|catalog| catalog.mcp_servers.contains_key(&mcp.server));
        hook_mcp_server_issue(&mcp.server, in_catalog)
    });
    let missing = missing.map(|missing| issue(&["mcp".into(), "server".into()], missing));
    secrets.chain(refusal).chain(missing).collect()
}
