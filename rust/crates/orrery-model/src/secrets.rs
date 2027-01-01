//! Secret references (#336): where a value is read, what may refer to it, and redaction of the
//! values Orrery read. The types are generated (`model_secrets`).
//!
//! From packages/core/src/model/secrets.ts.

use std::collections::BTreeSet;

use indexmap::IndexMap;
use orrery_js::{buffer, json, string};
use serde_json::{Map, Value};
use url::Url;

use crate::elicitation::is_reserved;
use crate::{
    Env, EnvValue, HostSpec, SecretDefinition, SecretDefinitionEnvPurpose, SecretRef, SecretSource, SecretSourceEnv,
    SecretSourceFile, SecretsConfig,
};

/// What a pinned secret (one with a `destination`) is for.
pub type SecretPurpose = SecretDefinitionEnvPurpose;

/// What a pinned secret is for (`ReviewJudge` when it names none); `None` for an unpinned one.
pub fn secret_purpose(def: &SecretDefinition) -> Option<SecretPurpose> {
    def.destination()?;
    Some(def.purpose().unwrap_or(SecretPurpose::ReviewJudge))
}

/// A feedback-trigger pin's destination as one canonical identity: an API endpoint URL, `https`
/// (plain `http` only on a loopback host), with no credentials, query or fragment, the host
/// lower-cased, a default port dropped and no trailing slash (`https://api.github.com`,
/// `https://ghe.example/api/v3`). `None` when `value` is not such a URL. The GitHub transport
/// names its endpoint in this same form, so a pin is compared by identity, not by spelling.
pub fn canonical_api_destination(value: &str) -> Option<String> {
    let url = Url::parse(value.trim_end_matches('/')).ok()?;
    let said = |part: Option<&str>| part.is_some_and(|part| !part.is_empty());
    if !url.username().is_empty() || said(url.password()) || said(url.query()) || said(url.fragment()) {
        return None;
    }
    let loopback = matches!(url.host_str(), Some("127.0.0.1" | "localhost" | "[::1]"));
    if url.scheme() != "https" && !(url.scheme() == "http" && loopback) {
        return None;
    }
    if url.path().contains("//") || url.path().split('/').any(|part| matches!(part, "." | "..")) {
        return None;
    }
    let href = url.as_str();
    Some(href.strip_suffix('/').unwrap_or(href).to_owned())
}

/// The source half of a definition, which is all a host needs to read it.
pub fn secret_source(def: &SecretDefinition) -> SecretSource {
    match def {
        SecretDefinition::Env(def) => SecretSource::Env(SecretSourceEnv { name: def.name.clone() }),
        SecretDefinition::File(def) => SecretSource::File(SecretSourceFile { path: def.path.clone() }),
    }
}

/// Which environment and filesystem a host reads from. Every local host is the daemon's own
/// machine, so all local host ids are one realm; each other host is its own. Given no hosts, every
/// host is assumed to share one realm: more sources then count as the same, never fewer.
#[derive(Clone, Copy, Debug)]
pub enum SecretRealm<'a> {
    /// `ONE_REALM`.
    One,
    Hosts(&'a [HostSpec]),
}

impl SecretRealm<'_> {
    /// `hostRealms(hosts)(hostId)`: the daemon's own machine for a local host and for one that is
    /// not configured.
    pub fn of(self, host_id: &str) -> String {
        match self {
            SecretRealm::One => "*".to_owned(),
            SecretRealm::Hosts(hosts) => {
                let named = || hosts.iter().filter(|host| host.id() == host_id);
                if named().any(|host| matches!(host, HostSpec::Local(_))) || named().next().is_none() {
                    "local".to_owned()
                } else {
                    format!("host:{host_id}")
                }
            }
        }
    }
}

/// What identifies where a value is read: the realm, the provider and the variable or path.
/// Compared case-insensitively and with the path's `.`/`..` segments and repeated separators
/// folded, so more definitions count as the same source rather than fewer.
pub fn secret_source_key(def: &SecretDefinition, realm: SecretRealm<'_>) -> String {
    let location = match def {
        SecretDefinition::Env(def) => def.name.clone(),
        SecretDefinition::File(def) => {
            let path = def.path.replace('\\', "/");
            let mut parts: Vec<&str> = Vec::new();
            for (i, part) in path.split('/').enumerate() {
                match part {
                    "" if i > 0 => {}
                    "." => {}
                    ".." => {
                        if parts.len() > 1 {
                            parts.pop();
                        }
                    }
                    part => parts.push(part),
                }
            }
            parts.join("/")
        }
    };
    let key = [realm.of(def.host()), def.provider().to_owned(), location.to_lowercase()];
    json::stringify(&key)
}

/// True when secret `id` is read from the same source, in the same realm, as a secret pinned to
/// a destination (#701) or a purpose other than its own pin, or when it is unpinned and any secret
/// from its source is pinned. A pin then cannot be side-stepped by declaring the same variable twice,
/// under another id or another local host id.
pub fn shares_pinned_source(secrets: Option<&SecretsConfig>, id: &str, realm: SecretRealm<'_>) -> bool {
    let Some((secrets, def)) = secrets.and_then(|secrets| Some((secrets, secrets.get(id)?))) else {
        return false;
    };
    let key = secret_source_key(def, realm);
    secrets.iter().any(|(other, d)| {
        other != id
            && secret_source_key(d, realm) == key
            && (d.destination().is_some() || def.destination().is_some())
            && (d.destination() != def.destination() || secret_purpose(d) != secret_purpose(def))
    })
}

/// The variable names of every pinned secret: withheld from every agent on the daemon's machine.
pub fn pinned_env_names(secrets: Option<&SecretsConfig>) -> Vec<String> {
    secrets
        .into_iter()
        .flat_map(IndexMap::values)
        .filter_map(|def| match def {
            SecretDefinition::Env(env) if env.destination.is_some() => Some(env.name.clone()),
            SecretDefinition::Env(_) | SecretDefinition::File(_) => None,
        })
        .collect()
}

/// Every reference in an env map, with the variable it fills.
pub fn secret_refs(env: &Env) -> impl Iterator<Item = (&str, &SecretRef)> {
    env.iter().filter_map(|(name, value)| match value {
        EnvValue::SecretRef(secret) => Some((name.as_str(), secret)),
        EnvValue::String(_) => None,
    })
}

/// The literal half of an env map.
pub fn literal_env(env: &Env) -> IndexMap<String, String> {
    env.iter()
        .filter_map(|(name, value)| match value {
            EnvValue::String(value) => Some((name.clone(), value.clone())),
            EnvValue::SecretRef(_) => None,
        })
        .collect()
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SecretIssue {
    pub path: String,
    pub message: String,
}

/// What [`validate_secret_references`] reads of an agent.
#[derive(Clone, Copy, Debug)]
pub struct SecretReferencesAgent<'a> {
    pub host_id: &'a str,
    pub env: &'a Env,
    /// Each inline MCP server's environment.
    pub mcp_servers: &'a [&'a Env],
}

/// What [`validate_secret_references`] reads of a config.
#[derive(Clone, Copy, Debug)]
pub struct SecretReferences<'a> {
    pub secrets: Option<&'a SecretsConfig>,
    pub hosts: &'a [HostSpec],
    pub agents: &'a [SecretReferencesAgent<'a>],
    /// The catalog's MCP servers: each one's id and environment.
    pub capability_servers: &'a [(&'a str, &'a Env)],
}

fn bound_elsewhere(secret: &str, host: &str, host_id: &str) -> String {
    format!(
        "secret '{secret}' is bound to host '{host}', but this agent runs on '{host_id}'. A secret is only ever read \
         on its own host"
    )
}

/// Static checks: every reference names a configured secret, every secret is bound to a
/// configured host, and an agent only refers to secrets bound to the host it runs on.
pub fn validate_secret_references(config: &SecretReferences<'_>) -> Vec<SecretIssue> {
    let none = SecretsConfig::default();
    let secrets = config.secrets.unwrap_or(&none);
    let realm = SecretRealm::Hosts(config.hosts);
    let mut issues = Vec::new();
    let mut issue = |path: String, message: String| issues.push(SecretIssue { path, message });
    for (id, def) in secrets {
        if def.destination().is_some() && realm.of(def.host()) != "local" {
            issue(
                format!("secrets.{id}.host"),
                format!(
                    "secret '{id}' is pinned to a destination, so it must be bound to a local host: Orrery's own \
                     connection reads it on the daemon's machine"
                ),
            );
        }
    }
    for (id, def) in secrets {
        if def.purpose().is_some() && def.destination().is_none() {
            issue(
                format!("secrets.{id}.purpose"),
                format!(
                    "secret '{id}' names a purpose but no destination: only a value pinned to a destination has one"
                ),
            );
        }
    }
    for (id, def) in secrets {
        let token = match def.purpose() {
            None | Some(SecretPurpose::ReviewJudge) => continue,
            Some(SecretPurpose::FeedbackSource | SecretPurpose::FeedbackPublisher) => "feedback trigger",
            Some(SecretPurpose::TrackerSource) => "tracker",
        };
        if let Some(destination) = def.destination()
            && canonical_api_destination(destination).as_deref() != Some(destination)
        {
            issue(
                format!("secrets.{id}.destination"),
                format!(
                    "secret '{id}' is a {token} token, so its destination must be an API endpoint written in canonical \
                     form, such as 'https://api.github.com' (https, no trailing slash, query or credentials)"
                ),
            );
        }
    }
    for (id, def) in secrets {
        if def.destination().is_some() && !matches!(def, SecretDefinition::Env(_)) {
            issue(
                format!("secrets.{id}.provider"),
                format!(
                    "secret '{id}' is pinned to a destination, which needs provider 'env': a file path cannot yet be \
                     bound to the file a read opens"
                ),
            );
        }
    }
    for id in secrets.keys() {
        if shares_pinned_source(Some(secrets), id, realm) {
            issue(
                format!("secrets.{id}"),
                format!(
                    "secret '{id}' is read from the same source as a secret pinned to another destination. A pinned \
                     value has one id and one destination"
                ),
            );
        }
    }
    for (id, def) in secrets {
        let host = def.host();
        if !config.hosts.iter().any(|known| known.id() == host) {
            issue(
                format!("secrets.{id}.host"),
                format!("secret '{id}' is bound to host '{host}', which is not configured"),
            );
        }
    }
    let mut check = |env: &Env, path: &str, host_id: Option<&str>| {
        for (name, SecretRef { secret }) in secret_refs(env) {
            let path = format!("{path}.{name}");
            let Some(def) = secrets.get(secret) else {
                // The TypeScript looks the id up in a plain object, so one that every object has, like
                // `constructor`, is found there, bound to no host. For an agent that is another host's
                // secret, and in a catalog server, whose host is not known here, nothing is said. What it
                // accepts is kept, so that both read the same files: a session is refused before any read
                // (`plan_session_secrets`), as it is there.
                if !is_reserved(secret) {
                    issue(path, format!("no secret '{secret}' is defined in secrets"));
                } else if let Some(host_id) = host_id {
                    issue(path, bound_elsewhere(secret, "undefined", host_id));
                }
                continue;
            };
            if let Some(destination) = def.destination() {
                issue(
                    path,
                    format!(
                        "secret '{secret}' is pinned to destination '{destination}', which only Orrery's own \
                         connection to it may use. An agent or MCP server cannot refer to it"
                    ),
                );
            } else if let Some(host_id) = host_id.filter(|host_id| *host_id != def.host()) {
                issue(path, bound_elsewhere(secret, def.host(), host_id));
            }
        }
    };
    for (i, agent) in config.agents.iter().enumerate() {
        check(agent.env, &format!("agents[{i}].env"), Some(agent.host_id));
        for (j, env) in agent.mcp_servers.iter().enumerate() {
            check(env, &format!("agents[{i}].mcpServers[{j}].env"), Some(agent.host_id));
        }
    }
    // A catalog server runs wherever the agent given it runs; the host check happens then.
    for (id, env) in config.capability_servers {
        check(env, &format!("capabilities.mcpServers.{id}.env"), None);
    }
    issues
}

/// A value and the encodings a transport may carry it in: base64 (an SSH host reports what it
/// read that way), unpadded, and base64url. Redacting only the raw value would let an encoded
/// copy through a diagnostic.
fn encoded_forms(value: &str) -> [String; 4] {
    let padded = buffer::to_base64(string::to_utf8(value).as_bytes());
    let bare = padded.trim_end_matches('=').to_owned();
    let url = bare.replace('+', "-").replace('/', "_");
    [value.to_owned(), padded, bare, url]
}

/// Replaces every occurrence of a resolved secret value in strings, object keys included, with
/// `[REDACTED]`. Defense in depth for values Orrery itself read: it does not catch encodings,
/// transformations or fragments of a value.
#[derive(Clone, Default)]
pub struct SecretRedactor {
    /// Longest first.
    needles: Vec<String>,
}

impl SecretRedactor {
    pub fn new<'a>(secrets: impl IntoIterator<Item = &'a String>) -> Self {
        let mut seen = BTreeSet::new();
        let mut needles: Vec<String> = secrets
            .into_iter()
            .filter(|secret| !secret.is_empty())
            .flat_map(|secret| encoded_forms(secret))
            .filter(|form| !form.is_empty() && seen.insert(form.clone()))
            .collect();
        needles.sort_by_key(|needle| std::cmp::Reverse(string::len(needle)));
        SecretRedactor { needles }
    }

    /// There is nothing to redact.
    pub fn is_empty(&self) -> bool {
        self.needles.is_empty()
    }

    pub fn text(&self, text: &str) -> String {
        let mut out = text.to_owned();
        for needle in &self.needles {
            if out.contains(needle.as_str()) {
                out = out.replace(needle.as_str(), "[REDACTED]");
            }
        }
        out
    }

    pub fn value(&self, value: &Value) -> Value {
        match value {
            Value::String(text) => Value::String(self.text(text)),
            Value::Array(items) => Value::Array(items.iter().map(|item| self.value(item)).collect()),
            Value::Object(object) => Value::Object(self.object(object)),
            Value::Null | Value::Bool(_) | Value::Number(_) => value.clone(),
        }
    }

    pub fn object(&self, object: &Map<String, Value>) -> Map<String, Value> {
        object
            .iter()
            .map(|(key, value)| (self.text(key), self.value(value)))
            .collect()
    }
}

/// [`SecretRedactor`] for one value.
pub fn redact_secret_values(value: &Value, secrets: &[String]) -> Value {
    SecretRedactor::new(secrets).value(value)
}

/// [`SecretRedactor`] for one text.
pub fn redact_secret_text(text: &str, secrets: &[String]) -> String {
    SecretRedactor::new(secrets).text(text)
}
