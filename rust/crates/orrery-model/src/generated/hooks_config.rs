//! Generated from packages/core/src/hooks/config.ts by rust/schema-export. Do not edit.

use orrery_schema::Schema;
use serde::Deserialize;
use serde::Serialize;

use super::hooks_definition::HookDefinition;

orrery_schema::string_enum! {
    /// A scope `hooks.sources` may list. `repo` is held for repository hook files, not built yet.
    pub enum HookSource {
        Daemon = "daemon",
        Workflow = "workflow",
        Node = "node",
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct HooksConfig {
    /// The scopes whose hooks run, each at most once. Default: every scope.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sources: Option<Vec<HookSource>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limits: Option<HooksConfigLimits>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub http: Option<HooksConfigHttp>,
    /// The daemon's own hooks.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub list: Option<Vec<HookDefinition>>,
}

/// An allowed URL: `http://` or `https://`, then any characters but whitespace, with `*` standing
/// for any run of characters. With each `*` replaced by a letter it must parse as a URL. How a
/// hook's URL is matched against it is the `http` handler's (#1942).
pub type HookUrlPattern = String;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HooksConfigLimits {
    /// Hook processes running at once in this daemon.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_concurrent: Option<i64>,
    /// Pending observe deliveries per hook before new ones are recorded as skipped.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub queue_per_hook: Option<i64>,
    /// Days a hook's delivery records are kept.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub retain_days: Option<i64>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HooksConfigHttp {
    /// The URLs an `http` hook may post to. Nothing is allowed when absent or empty.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub allowed_urls: Option<Vec<String>>,
}

/// `HookSourceSchema`
pub static HOOK_SOURCE_SCHEMA: Schema = Schema::at(&super::GRAPH, 1260);
/// `HookUrlPatternSchema`
pub static HOOK_URL_PATTERN_SCHEMA: Schema = Schema::at(&super::GRAPH, 1261);
/// `HooksConfigSchema`
pub static HOOKS_CONFIG_SCHEMA: Schema = Schema::at(&super::GRAPH, 1272);
orrery_schema::parsed!(HooksConfig, HOOKS_CONFIG_SCHEMA);
