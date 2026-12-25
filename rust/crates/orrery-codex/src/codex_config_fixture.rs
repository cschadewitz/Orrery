//! What a stock Codex 0.171.0 answers for Orrery's config checks (#1160), as the real one did.
//! From packages/agents/test/codex-config-fixture.ts.

use serde_json::{Map, Value, json};

pub(crate) fn write_sandbox() -> Value {
    json!({
        "type": "workspaceWrite",
        "writableRoots": [],
        "networkAccess": false,
        "excludeTmpdirEnvVar": false,
        "excludeSlashTmp": false,
    })
}

/// What a test changes in [`config_read`]'s answer. An origin set to nothing is left out.
#[derive(Default)]
pub(crate) struct ConfigRead {
    pub policy: Value,
    pub config: Value,
    pub origins: Vec<(&'static str, Option<Value>)>,
    pub layers: Option<Vec<Value>>,
}

fn merged(base: Value, over: Value) -> Value {
    let mut base = base;
    if let (Some(base), Value::Object(over)) = (base.as_object_mut(), over) {
        base.extend(over);
    }
    base
}

/// `config/read` with Orrery's session flags in force and nothing else set.
pub(crate) fn config_read(change: ConfigRead) -> Value {
    let session_flags = json!({ "name": { "type": "sessionFlags" }, "version": "sha256:flags" });
    let flags = merged(
        json!({
            "approval_policy": "on-request",
            "approvals_reviewer": "user",
            "sandbox_mode": "workspace-write",
        }),
        change.policy,
    );
    let mut origins = Map::new();
    for key in ["approval_policy", "approvals_reviewer", "sandbox_mode"] {
        origins.insert(key.to_owned(), session_flags.clone());
    }
    for (key, origin) in change.origins {
        match origin {
            Some(origin) => origins.insert(key.to_owned(), origin),
            None => origins.shift_remove(key),
        };
    }
    json!({
        "config": merged(merged(flags.clone(), json!({ "mcp_servers": {} })), change.config),
        "origins": origins,
        "layers": change.layers.unwrap_or_else(|| vec![
            // as the real Codex answers: no disabledReason at all on a layer in force
            json!({ "name": { "type": "sessionFlags" }, "version": "sha256:flags", "config": flags }),
            json!({
                "name": { "type": "user", "file": "/home/u/.codex/config.toml", "profile": null },
                "version": "v",
                "config": {},
                "disabledReason": null,
            }),
            json!({
                "name": { "type": "system", "file": "/etc/codex/config.toml" },
                "version": "v",
                "config": {},
                "disabledReason": null,
            }),
        ]),
    })
}

pub(crate) fn no_requirements() -> Value {
    json!({ "supportsIndependentSpeedModes": true, "requirements": null })
}

pub(crate) fn no_hooks() -> Value {
    json!({ "data": [{ "cwd": "/", "hooks": [], "warnings": [], "errors": [] }] })
}
