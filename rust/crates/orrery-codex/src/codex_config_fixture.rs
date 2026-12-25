//! What a stock Codex 0.171.0 answers for Orrery's config checks (#1160), as the real one did.
//! From packages/agents/test/codex-config-fixture.ts.

use std::rc::Rc;

use orrery_guards::codex_image::{CODEX_VERIFIED_IMAGES, ImageIdentity, SealedInstall, pin};
use serde_json::{Map, Value, json};

use crate::codex_app_server_session::options::CodexSessionOverrides;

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

/// `mcpServerStatus/list` of a thread that runs no MCP server (#1163).
pub(crate) fn no_mcp_servers() -> Value {
    json!({ "data": [], "nextCursor": null })
}

/// The file Orrery starts, and the process it then runs, on a scripted machine: the verified Codex
/// 0.171.0 build for linux-x64 (#1162).
pub(crate) fn pinned_image() -> ImageIdentity {
    ImageIdentity {
        sha256: pin(CODEX_VERIFIED_IMAGES, "0.171.0")
            .and_then(|targets| pin(targets, "linux-x64"))
            .expect("a pinned build")
            .to_owned(),
        dev: 64769,
        ino: 1162,
    }
}

/// The image checks a scripted app-server passes (#1162).
pub(crate) fn verified_image() -> CodexSessionOverrides {
    CodexSessionOverrides {
        image_target: Some("linux-x64".to_owned()),
        image_file: Some(Rc::new(|_| Box::pin(async { Ok(pinned_image()) }))),
        image_digest: Some(Rc::new(|_| Box::pin(async { Ok(pinned_image()) }))),
        package_check: Some(Rc::new(|_| Box::pin(async { Ok(None) }))),
        install_seal_check: Some(Rc::new(|command, _| {
            Box::pin(async move { Ok(Ok(sealed_at(&command, &pinned_image()))) })
        })),
        ..CodexSessionOverrides::default()
    }
}

/// A sealed install whose lookup of `command` reaches the file `image` was read from.
pub(crate) fn sealed_at(command: &str, image: &ImageIdentity) -> SealedInstall {
    SealedInstall {
        files: [(command.to_owned(), format!("{}:{}", image.dev, image.ino))].into(),
    }
}

/// The command a scripted app-server lists for Orrery's hook (#1161).
pub(crate) const HOOK_COMMAND: &str = "orrery-hook-command";

/// `hooks/list` showing exactly Orrery's hook, trusted, from its session flags (#1161).
pub(crate) fn orrery_hook_listed() -> Value {
    json!({ "data": [{
        "cwd": "/",
        "hooks": [{
            "key": "/<session-flags>/config.toml:pre_tool_use:0:0",
            "eventName": "preToolUse",
            "handlerType": "command",
            "command": HOOK_COMMAND,
            "async": false,
            "matcher": "*",
            "source": "sessionFlags",
            "enabled": true,
            "trustStatus": "trusted",
            "currentHash": "sha256:x",
        }],
        "warnings": [],
        "errors": [],
    }] })
}
