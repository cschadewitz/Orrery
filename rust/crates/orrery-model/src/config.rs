//! `orrery.config.yaml`: project-level configuration (packages/core/src/config.ts).
//!
//! Everything the engine needs to know about *where* agents run and *which* agents fill which roles
//! lives there, so workflow definitions stay portable between machines and teams. The types are
//! generated; here are the checks of the whole file, which its schema calls.
//!
//! Piece: CORE.

use std::collections::HashSet;

use orrery_base::OrreryError;
use orrery_js::json::{Exotic, Value, from_value};
use orrery_schema::{Parse as _, RefineCtx, path};
use serde_json::json;

use crate::capabilities::validate_capabilities_config;
use crate::features::{FEATURES, FeatureStage, experimental_opt_ins};
use crate::hooks::{
    HOOKS_FLAG_OFF_MESSAGE, HookDefinition, hook_http_url_message, hook_http_url_refusal, hook_mcp_server_issue,
    hook_secret_issues, hooks_enabled,
};
use crate::model_agent::ConfiguredPermissionRule;
use crate::secrets::{SecretReferences, SecretReferencesAgent, validate_secret_references};
use crate::{AgentType, CONFIG_COMMAND_RULES_VERSION, CONFIG_HOOKS_VERSION, OrreryConfig};

/// `OrreryConfigSchema.parse(raw ?? {})`: the configuration with its defaults, or a `ZodError`.
pub fn parse_orrery_config(raw: &Value) -> Result<OrreryConfig, OrreryError> {
    let absent = raw.is_null() || Exotic::of(raw) == Some(Exotic::Undefined);
    let config = if absent {
        OrreryConfig::parse(&json!({}))
    } else {
        OrreryConfig::parse(raw)
    };
    Ok(config?)
}

/// The check of a key of `experimental:` (`ExperimentalOptInsSchema`): the owner's opt-ins to
/// `experimental` feature flags, by flag name: `experimental: { claude-agent-sdk: true }`. Each is off
/// unless set to `true` there. A name that is not an experimental flag is refused, so a typo or an
/// incubating flag (which only a developer's environment turns on) fails loudly instead of reading as
/// on.
pub fn check_experimental_name(name: &Value, ctx: &mut RefineCtx) {
    let name = name.as_str().unwrap_or_default();
    let flag = FEATURES.iter().find(|flag| flag.name == name);
    ctx.add_message(match flag.map(|flag| flag.stage) {
        Some(FeatureStage::Experimental | FeatureStage::Stable) => return,
        Some(stage) => format!(
            "\"{name}\" is {}, not experimental: it cannot be turned on from configuration",
            stage.as_str()
        ),
        None => {
            let known: Vec<&str> = FEATURES
                .iter()
                .filter(|flag| flag.stage == FeatureStage::Experimental)
                .map(|flag| flag.name)
                .collect();
            let known = if known.is_empty() {
                "none".to_owned()
            } else {
                known.join(", ")
            };
            format!("\"{name}\" is not an experimental feature; known: {known}")
        }
    });
}

/// The checks of `OrreryConfigSchema` that need the whole file: references between its sections, and
/// what each `version` may hold.
pub fn check_config(value: &Value, ctx: &mut RefineCtx) {
    let config: OrreryConfig = match from_value(value.clone()) {
        Ok(config) => config,
        // Only a value that its schema accepted comes here.
        Err(error) => return ctx.add_message(error.to_string()),
    };
    let remotes: HashSet<&str> = config.remotes.iter().map(|remote| remote.id.as_str()).collect();
    check_coordinator(&config, &remotes, ctx);
    // Catalog references in the config scopes are checked here, so a typo fails the config rather than
    // the first run that reaches the agent (#335).
    let (capabilities, _) = validate_capabilities_config(&config);
    let capabilities = capabilities.into_iter().map(|issue| (issue.path, issue.message));
    for (path, message) in capabilities.chain(secret_issues(&config)) {
        ctx.add_issue(path.split('.'), message);
    }
    let mut seen = HashSet::new();
    for (i, remote) in config.remotes.iter().enumerate() {
        if !seen.insert(&remote.id) {
            ctx.add_issue(path!["remotes", i, "id"], format!("duplicate remote id {}", remote.id));
        }
        if remote.tailnet.is_some() && remote.jump.is_some() {
            ctx.add_issue(
                path!["remotes", i, "tailnet"],
                format!(
                    "remote {} is bound to a tailnet node, which is dialled directly: remove jump",
                    remote.id
                ),
            );
        }
    }
    check_command_rules(&config, ctx);
    check_hooks(value, &config, ctx);
    check_pools(&config, &remotes, ctx);
    let mut members = HashSet::new();
    let dashboard = config.dashboard.iter().flat_map(|dashboard| &dashboard.members);
    for (i, member) in dashboard.enumerate() {
        if !remotes.contains(member.as_str()) {
            ctx.add_issue(
                path!["dashboard", "members", i],
                format!("no remotes[] entry has id {member}"),
            );
        }
        if !members.insert(member) {
            ctx.add_issue(
                path!["dashboard", "members", i],
                format!("remote {member} is listed twice in dashboard.members"),
            );
        }
    }
    for (i, agent) in config.agents.iter().enumerate() {
        if agent.r#type != AgentType::OrreryDaemon {
            continue;
        }
        if let Some(pool) = &agent.pool
            && !config.pools.iter().any(|known| known.id == *pool)
        {
            ctx.add_issue(path!["agents", i, "pool"], format!("no pools[] entry has id {pool}"));
        }
        if let Some(profile) = &agent.profile
            && !remotes.contains(profile.as_str())
        {
            ctx.add_issue(
                path!["agents", i, "profile"],
                format!("no remotes[] entry has id {profile}"),
            );
        }
    }
}

fn check_coordinator(config: &OrreryConfig, remotes: &HashSet<&str>, ctx: &mut RefineCtx) {
    let Some(coordinator) = &config.coordinator else {
        return;
    };
    if let Some(agent) = &coordinator.agent
        && !config.agents.iter().any(|known| known.id == *agent)
    {
        ctx.add_issue(["coordinator", "agent"], format!("no agents[] entry has id {agent}"));
    }
    // Linked daemons (#1898) are configured remotes, each named once.
    let mut seen = HashSet::new();
    for (index, id) in coordinator.linked_daemons.iter().enumerate() {
        let first = seen.insert(id);
        let message = if !remotes.contains(id.as_str()) {
            format!("no remotes[] entry has id {id}")
        } else if !first {
            format!("{id} is listed twice")
        } else {
            continue;
        };
        ctx.add_issue(path!["coordinator", "linkedDaemons", index], message);
    }
}

fn secret_issues(config: &OrreryConfig) -> impl Iterator<Item = (String, String)> {
    let servers: Vec<Vec<_>> = config
        .agents
        .iter()
        .map(|agent| agent.mcp_servers.iter().map(|server| &server.env).collect())
        .collect();
    let agents: Vec<_> = config
        .agents
        .iter()
        .zip(&servers)
        .map(|(agent, mcp_servers)| SecretReferencesAgent {
            host_id: &agent.host_id,
            env: &agent.env,
            mcp_servers,
        })
        .collect();
    let catalog: Vec<_> = config
        .capabilities
        .iter()
        .flat_map(|catalog| &catalog.mcp_servers)
        .map(|(id, server)| (id.as_str(), &server.env))
        .collect();
    let issues = validate_secret_references(&SecretReferences {
        secrets: config.secrets.as_ref(),
        hosts: &config.hosts,
        agents: &agents,
        capability_servers: &catalog,
    });
    issues.into_iter().map(|issue| (issue.path, issue.message))
}

fn check_command_rules(config: &OrreryConfig, ctx: &mut RefineCtx) {
    if config.version >= CONFIG_COMMAND_RULES_VERSION {
        return;
    }
    for (i, agent) in config.agents.iter().enumerate() {
        for (j, rule) in agent.permissions.rules.iter().enumerate() {
            let matcher = match rule {
                ConfiguredPermissionRule::Decision(rule) => &rule.r#match,
                ConfiguredPermissionRule::JudgedPermissionRule(rule) => &rule.r#match,
            };
            if matcher.command.is_some() {
                ctx.add_issue(
                    path!["agents", i, "permissions", "rules", j, "match", "command"],
                    format!(
                        "a command rule needs version: {CONFIG_COMMAND_RULES_VERSION} at the top of the config, so \
                         releases before 0.8 refuse it rather than read it as every command"
                    ),
                );
            }
        }
    }
}

fn check_hooks(value: &Value, config: &OrreryConfig, ctx: &mut RefineCtx) {
    if config.hooks.is_none() && config.version != CONFIG_HOOKS_VERSION {
        return;
    }
    if !hooks_enabled(Some(&experimental_opt_ins(value))) {
        let at = if config.hooks.is_some() { "hooks" } else { "version" };
        return ctx.add_issue([at], HOOKS_FLAG_OFF_MESSAGE);
    }
    if config.hooks.is_some() && config.version != CONFIG_HOOKS_VERSION {
        return ctx.add_issue(
            ["version"],
            format!(
                "hooks need version: {CONFIG_HOOKS_VERSION} at the top of the config, so releases without hooks \
                 refuse the file rather than run without them"
            ),
        );
    }
    let allowed_urls = config
        .hooks
        .as_ref()
        .and_then(|hooks| hooks.http.as_ref()?.allowed_urls.as_deref());
    let list = value.pointer("/hooks/list").and_then(Value::as_array);
    for (i, hook) in list.into_iter().flatten().enumerate() {
        let hook: HookDefinition = match from_value(hook.clone()) {
            Ok(hook) => hook,
            Err(error) => {
                ctx.add_issue(path!["hooks", "list", i], error.to_string());
                continue;
            }
        };
        for issue in hook_secret_issues(&hook, config.secrets.as_ref(), &config.hosts) {
            let below = issue.path.iter().map(|segment| match segment {
                crate::hooks::PathSegment::Key(key) => key.into(),
                crate::hooks::PathSegment::Index(index) => (*index).into(),
            });
            let path: Vec<_> = path!["hooks", "list", i].into_iter().chain(below).collect();
            ctx.add_issue(path, issue.message);
        }
        // The allow-list, checked here and again at every send (#1942).
        if let Some(refusal) = hook
            .http
            .and_then(|http| hook_http_url_refusal(&http.url, allowed_urls))
        {
            ctx.add_issue(path!["hooks", "list", i, "http", "url"], hook_http_url_message(refusal));
        }
        // An mcp hook's server comes from the capability catalog (#1943).
        let in_catalog = |server: &str| {
            let catalog = config.capabilities.as_ref();
            catalog.is_some_and(|catalog| catalog.mcp_servers.contains_key(server))
        };
        if let Some(missing) = hook
            .mcp
            .and_then(|mcp| hook_mcp_server_issue(&mcp.server, in_catalog(&mcp.server)))
        {
            ctx.add_issue(path!["hooks", "list", i, "mcp", "server"], missing);
        }
    }
}

fn check_pools(config: &OrreryConfig, remotes: &HashSet<&str>, ctx: &mut RefineCtx) {
    let mut pools = HashSet::new();
    for (i, pool) in config.pools.iter().enumerate() {
        let id = &pool.id;
        if !pools.insert(id) {
            ctx.add_issue(path!["pools", i, "id"], format!("duplicate pool id {id}"));
        }
        let mut members = HashSet::new();
        for (j, member) in pool.remotes.iter().enumerate() {
            let at = path!["pools", i, "remotes", j];
            if !remotes.contains(member.as_str()) {
                ctx.add_issue(&at, format!("no remotes[] entry has id {member}"));
            }
            if !members.insert(member) {
                ctx.add_issue(&at, format!("remote {member} is listed twice in pool {id}"));
            }
        }
        let mut draining = HashSet::new();
        for (j, member) in pool.draining.iter().flatten().enumerate() {
            let at = path!["pools", i, "draining", j];
            if !members.contains(member) {
                ctx.add_issue(
                    &at,
                    format!("remote {member} is not a member of pool {id}, so it cannot be draining there"),
                );
            }
            if !draining.insert(member) {
                ctx.add_issue(
                    &at,
                    format!("remote {member} is listed twice under draining in pool {id}"),
                );
            }
        }
    }
}
