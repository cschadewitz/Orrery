//! One hook as an owner writes it, in any scope (the daemon's configuration, a workflow, a node).
//! Defaults (timeout, `payload: summary`, `enabled: true`, `onFailure: block`) are left unapplied,
//! so the definition stays as written: the trust hash covers it whole.

use super::names;
use crate::{EnvValue, HookDefinition, HookEventName, HookEvents, HookHttpHandlerHeaders};

names! {
    /// The handler kinds a definition may name, exactly one of.
    HookHandlerKind {
        Command = "command",
        Http = "http",
        Mcp = "mcp",
        Orrery = "orrery",
    }
}

/// The one handler kind `definition` names.
pub fn hook_handler_kind(definition: &HookDefinition) -> HookHandlerKind {
    if definition.command.is_some() {
        HookHandlerKind::Command
    } else if definition.http.is_some() {
        HookHandlerKind::Http
    } else if definition.mcp.is_some() {
        HookHandlerKind::Mcp
    } else {
        HookHandlerKind::Orrery
    }
}

/// The events a definition names, as a list.
pub fn hook_events(hook: &HookDefinition) -> &[HookEventName] {
    match &hook.event {
        HookEvents::HookEventName(event) => std::slice::from_ref(event),
        HookEvents::List(events) => events,
    }
}

/// A secret a definition names and where, with the path below the definition.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocatedHookSecret {
    pub path: Vec<super::PathSegment>,
    pub secret: String,
}

/// Each secret reference in `hook`, with its path below the definition.
pub fn hook_secret_refs(hook: &HookDefinition) -> Vec<LocatedHookSecret> {
    let mut refs = Vec::new();
    for (name, value) in hook.env.iter().flatten() {
        if let EnvValue::SecretRef(secret) = value {
            refs.push(LocatedHookSecret {
                path: vec!["env".into(), name.as_str().into()],
                secret: secret.secret.clone(),
            });
        }
    }
    let Some(http) = &hook.http else { return refs };
    if let Some(key) = &http.signing_key {
        refs.push(LocatedHookSecret {
            path: vec!["http".into(), "signingKey".into()],
            secret: key.secret.clone(),
        });
    }
    for (name, value) in http.headers.iter().flatten() {
        if let HookHttpHandlerHeaders::SecretRef(secret) = value {
            refs.push(LocatedHookSecret {
                path: vec!["http".into(), "headers".into(), name.as_str().into()],
                secret: secret.secret.clone(),
            });
        }
    }
    refs
}
