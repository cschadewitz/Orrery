//! Hooks (#1935, experimental flag `hooks`; docs/hooks.md "A definition's fields"): a command hook's
//! `env`, with each `{ secret: <id> }` reference read on the daemon's own host.
//!
//! - A hook runs on the daemon's host, so a reference must name a secret bound to that host
//!   (`HookSecrets::host_id`). One bound elsewhere, or pinned to a destination (#701), is refused:
//!   there is no fallback to a value found anywhere else.
//! - Every use is put to `authorize` in one call before anything is read, so an unauthorized use
//!   reads nothing. `authorize` is where the use is decided and audited as `secret.use`; the
//!   dispatcher (#1937) supplies it. Without one, no secret is delivered at all.
//! - Values are read with `read_local_secret` at every run; nothing is cached, so a rotated value is
//!   picked up and a removed one stops the hook.
//!
//! A refusal is a [`HookSecretUnavailable`] with a fixed reason and the secret's id, never a value.

use std::rc::Rc;

use indexmap::{IndexMap, IndexSet};
use orrery_base::{LocalBoxFuture, Result};
use orrery_hosts::read_local_secret;
use orrery_model::hooks::EnvValue;
use orrery_model::{SecretDefinition, SecretSource, SecretSourceEnv, SecretSourceFile, SecretsConfig};

use super::environment::HookEnv;

/// One use of a secret a command hook is about to make: what the use check decides on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HookSecretUse {
    pub secret: String,
    /// `env` or `file`.
    pub provider: &'static str,
    pub host_id: String,
    pub hook_id: String,
    pub delivery_id: String,
}

/// Resolves when every use is allowed now (and is audited as `secret.use`); an error when not.
pub type AuthorizeHookSecretUse = Rc<dyn Fn(Vec<HookSecretUse>) -> LocalBoxFuture<'static, Result<()>>>;
/// `(id, source, host_id)`.
pub type ReadHookSecret = Rc<dyn Fn(String, SecretSource, String) -> LocalBoxFuture<'static, Result<String>>>;

#[derive(Clone)]
pub struct HookSecrets {
    /// The `secrets:` catalogue as configured now.
    pub catalog: SecretsConfig,
    /// The id of the local host that is the daemon's own machine.
    pub host_id: String,
    pub authorize: AuthorizeHookSecretUse,
    /// Reads one value; `read_local_secret` unless a test replaces it.
    pub read: Option<ReadHookSecret>,
}

orrery_schema::string_enum! {
    /// Why a hook's secret could not be delivered. Never a value or a provider's own words.
    pub enum HookSecretRefusal {
        Unauthorized = "unauthorized",
        Undefined = "undefined",
        WrongHost = "wrong-host",
        Pinned = "pinned",
        Missing = "missing",
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("secret '{secret}' is unavailable to the hook: {reason}")]
pub struct HookSecretUnavailable {
    pub secret: String,
    pub reason: HookSecretRefusal,
}

fn unavailable(secret: &str, reason: HookSecretRefusal) -> HookSecretUnavailable {
    HookSecretUnavailable {
        secret: secret.to_owned(),
        reason,
    }
}

/// What `secretSource` in core makes of a definition: where the value is, without who may use it.
pub fn secret_source(definition: &SecretDefinition) -> SecretSource {
    match definition {
        SecretDefinition::Env(def) => SecretSourceEnv { name: def.name.clone() }.into(),
        SecretDefinition::File(def) => SecretSourceFile { path: def.path.clone() }.into(),
    }
}

/// A hook's `env` with every reference read, and the values read (for redaction).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ResolvedHookEnv {
    pub env: HookEnv,
    pub values: Vec<String>,
}

/// `env` with every reference read, and the values read (for redaction).
pub async fn resolve_hook_secret_env(
    env: &IndexMap<String, EnvValue>,
    hook_id: &str,
    delivery_id: &str,
    secrets: Option<&HookSecrets>,
) -> std::result::Result<ResolvedHookEnv, HookSecretUnavailable> {
    let mut resolved = HookEnv::new();
    let mut refs: Vec<(&str, &str)> = Vec::new();
    for (name, value) in env {
        match value {
            EnvValue::SecretRef(secret) => refs.push((name, &secret.secret)),
            EnvValue::String(value) => {
                resolved.insert(name.clone(), value.clone());
            }
        }
    }
    let Some((_, first)) = refs.first().copied() else {
        return Ok(ResolvedHookEnv {
            env: resolved,
            values: Vec::new(),
        });
    };

    let Some(secrets) = secrets else {
        return Err(unavailable(first, HookSecretRefusal::Unauthorized));
    };
    let ids: IndexSet<&str> = refs.iter().map(|(_, id)| *id).collect();
    let mut definitions = Vec::with_capacity(ids.len());
    for id in ids {
        let def = secrets
            .catalog
            .get(id)
            .ok_or_else(|| unavailable(id, HookSecretRefusal::Undefined))?;
        if def.host() != secrets.host_id {
            return Err(unavailable(id, HookSecretRefusal::WrongHost));
        }
        if def.destination().is_some() {
            return Err(unavailable(id, HookSecretRefusal::Pinned));
        }
        definitions.push((id, def));
    }
    let uses = definitions
        .iter()
        .map(|(id, def)| HookSecretUse {
            secret: (*id).to_owned(),
            provider: def.provider(),
            host_id: secrets.host_id.clone(),
            hook_id: hook_id.to_owned(),
            delivery_id: delivery_id.to_owned(),
        })
        .collect();
    if (secrets.authorize)(uses).await.is_err() {
        return Err(unavailable(first, HookSecretRefusal::Unauthorized));
    }
    let mut values: IndexMap<&str, String> = IndexMap::with_capacity(definitions.len());
    for (id, def) in definitions {
        let source = secret_source(def);
        let value = match &secrets.read {
            Some(read) => read(id.to_owned(), source, secrets.host_id.clone()).await,
            None => read_local_secret(id, &source, &secrets.host_id).await,
        };
        let value = value.map_err(|_| unavailable(id, HookSecretRefusal::Missing))?;
        values.insert(id, value);
    }
    for (name, id) in refs {
        if let Some(value) = values.get(id) {
            resolved.insert(name.to_owned(), value.clone());
        }
    }
    Ok(ResolvedHookEnv {
        env: resolved,
        values: values.into_values().collect(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use orrery_base::{OrreryError, json};
    use orrery_testkit::local;
    use std::cell::RefCell;

    fn catalog() -> SecretsConfig {
        orrery_js::json::from_value(json!({
            "tok": { "host": "local", "provider": "env", "name": "TOK" },
            "file": { "host": "local", "provider": "file", "path": "/etc/x" },
            "remote": { "host": "build-box", "provider": "env", "name": "TOK" },
            "judge": { "host": "local", "provider": "env", "name": "JUDGE", "destination": "https://judge.example" },
        }))
        .unwrap()
    }

    fn env(value: &orrery_base::Json) -> IndexMap<String, EnvValue> {
        orrery_js::json::from_value(value.clone()).unwrap()
    }

    #[derive(Default)]
    struct Seen {
        reads: RefCell<Vec<String>>,
        asked: RefCell<Vec<HookSecretUse>>,
    }

    fn secrets(seen: &Rc<Seen>) -> HookSecrets {
        let (asked, reads) = (seen.clone(), seen.clone());
        HookSecrets {
            catalog: catalog(),
            host_id: "local".into(),
            authorize: Rc::new(move |uses| {
                asked.asked.borrow_mut().extend(uses);
                Box::pin(async { Ok(()) })
            }),
            read: Some(Rc::new(move |id, _, _| {
                reads.reads.borrow_mut().push(id.clone());
                Box::pin(async move { Ok(format!("value-of-{id}")) })
            })),
        }
    }

    fn used(secret: &str, provider: &'static str) -> HookSecretUse {
        HookSecretUse {
            secret: secret.into(),
            provider,
            host_id: "local".into(),
            hook_id: "h".into(),
            delivery_id: "d".into(),
        }
    }

    #[test]
    fn keeps_literals_and_reads_each_reference_once_after_one_use_check() {
        local(async {
            let seen = Rc::new(Seen::default());
            let wanted = env(&json!({
                "PLAIN": "x",
                "A": { "secret": "tok" },
                "B": { "secret": "tok" },
                "C": { "secret": "file" },
            }));
            let resolved = resolve_hook_secret_env(&wanted, "h", "d", Some(&secrets(&seen)))
                .await
                .unwrap();
            let expected: HookEnv = [
                ("PLAIN", "x"),
                ("A", "value-of-tok"),
                ("B", "value-of-tok"),
                ("C", "value-of-file"),
            ]
            .map(|(name, value)| (name.to_owned(), value.to_owned()))
            .into_iter()
            .collect();
            assert_eq!(resolved.env, expected);
            assert_eq!(resolved.values, ["value-of-tok", "value-of-file"]);
            assert_eq!(*seen.asked.borrow(), [used("tok", "env"), used("file", "file")]);
            assert_eq!(*seen.reads.borrow(), ["tok", "file"]);
        });
    }

    #[test]
    fn needs_no_use_check_for_literals_only() {
        local(async {
            let resolved = resolve_hook_secret_env(&env(&json!({ "A": "1" })), "h", "d", None)
                .await
                .unwrap();
            assert_eq!(resolved.env["A"], "1");
            assert_eq!(resolved.values, [""; 0]);
        });
    }

    #[test]
    fn a_secret_the_hook_may_not_have_is_refused() {
        local(async {
            let seen = Rc::new(Seen::default());
            let own = secrets(&seen);
            for (secrets, id, reason) in [
                (None, "tok", HookSecretRefusal::Unauthorized),
                (Some(&own), "nope", HookSecretRefusal::Undefined),
                (Some(&own), "remote", HookSecretRefusal::WrongHost),
                (Some(&own), "judge", HookSecretRefusal::Pinned),
            ] {
                let wanted = env(&json!({ "A": { "secret": id } }));
                let refused = resolve_hook_secret_env(&wanted, "h", "d", secrets).await.unwrap_err();
                assert_eq!(refused, unavailable(id, reason));
            }
            assert!(seen.asked.borrow().is_empty() && seen.reads.borrow().is_empty());
        });
    }

    #[test]
    fn reads_nothing_when_the_use_check_refuses() {
        local(async {
            let seen = Rc::new(Seen::default());
            let refusing = HookSecrets {
                authorize: Rc::new(|_| Box::pin(async { Err(OrreryError::plain("not granted")) })),
                ..secrets(&seen)
            };
            let wanted = env(&json!({ "A": { "secret": "tok" } }));
            let refused = resolve_hook_secret_env(&wanted, "h", "d", Some(&refusing)).await;
            assert_eq!(
                refused.unwrap_err(),
                unavailable("tok", HookSecretRefusal::Unauthorized)
            );
            assert!(seen.reads.borrow().is_empty());
        });
    }

    #[test]
    fn a_value_that_cannot_be_read_is_refused_by_the_secrets_name_alone() {
        local(async {
            let failing = HookSecrets {
                read: Some(Rc::new(|_, _, _| {
                    Box::pin(async { Err(OrreryError::plain("ENOENT /etc/x")) })
                })),
                ..secrets(&Rc::new(Seen::default()))
            };
            let wanted = env(&json!({ "A": { "secret": "file" } }));
            let refused = resolve_hook_secret_env(&wanted, "h", "d", Some(&failing))
                .await
                .unwrap_err();
            assert_eq!(refused, unavailable("file", HookSecretRefusal::Missing));
            assert_eq!(refused.to_string(), "secret 'file' is unavailable to the hook: missing");
        });
    }
}
