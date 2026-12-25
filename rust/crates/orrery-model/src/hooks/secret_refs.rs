//! Hooks (#1933, experimental flag `hooks`; docs/hooks.md): the secret references in a hook's
//! definition. A hook runs on the daemon's host, so every `{ secret: <id> }` it names (in `env`, in an
//! `http` handler's `headers` or as its `signingKey`) must be defined in `secrets:` and bound to a local
//! host, where the daemon reads it. A secret pinned to a destination is only for Orrery's own connection
//! to that destination and is refused here. Issues name secret ids, never values.
//!
//! Piece: CORE. The references themselves are [`hook_secret_refs`].

use super::{HookDefinition, LocatedHookSecret, PathIssue, hook_secret_refs};
use crate::secrets::SecretRealm;
use crate::{HostSpec, SecretsConfig};

/// Why each secret reference in `hook` cannot be read on the daemon's host, if it cannot. The paths are
/// below the hook definition.
pub fn hook_secret_issues(
    hook: &HookDefinition,
    secrets: Option<&SecretsConfig>,
    hosts: &[HostSpec],
) -> Vec<PathIssue> {
    let realm = SecretRealm::Hosts(hosts);
    let issue = |LocatedHookSecret { path, secret }| {
        let message = match secrets.and_then(|secrets| secrets.get(&secret)) {
            None => format!("no secret '{secret}' is defined in secrets"),
            Some(def) if def.destination().is_some() => format!(
                "secret '{secret}' is pinned to a destination, which only Orrery's own connection to it may use"
            ),
            Some(def) if realm.of(def.host()) != "local" => format!(
                "secret '{secret}' is bound to host '{}', but hooks run on the daemon's own host",
                def.host()
            ),
            Some(_) => return None,
        };
        Some(PathIssue { path, message })
    };
    hook_secret_refs(hook).into_iter().filter_map(issue).collect()
}
