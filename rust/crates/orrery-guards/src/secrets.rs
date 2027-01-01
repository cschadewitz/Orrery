//! Secret references at the execution boundary (#336). A session's references are checked here
//! and then read by the host *as part of starting the agent*, so the read and the delivery are
//! one act on one connection:
//!
//! - A reference bound to another host is refused. There is no fallback to a value found on
//!   this host, in the daemon's environment, or anywhere else.
//! - The host reads each value immediately before the process starts: a local host in the
//!   daemon, an SSH host in the same remote shell that then execs the agent. A missing or
//!   unreadable value refuses the spawn, so the process never starts with a hole where its
//!   credential should be.
//! - Every environment variable a secret on this host is read *from* is removed from what the
//!   agent inherits, so a credential reaches an agent only through a reference to it.
//! - Nothing is cached: every session open reads again, which is how a rotated value is picked
//!   up and a revoked one stops working. The values come back to the session, which redacts
//!   them from its logs and errors and hands them to its caller to redact.
//!
//! From packages/agents/src/secrets.ts. The types a session, a host and a use check share are in
//! `orrery_contracts::agents::secrets`.

use std::rc::Rc;

use indexmap::IndexMap;
use orrery_base::error::JsonObject;
use orrery_base::{ErrorCode, LogLevel, Logger, OrreryError, Result};
use orrery_contracts::agents::host::{AgentHost, SecretDelivery};
use orrery_contracts::agents::secrets::{
    AgentSecretDelivery, AuthorizeSecretUse, McpSecret, SecretSpawnOptions, SecretUse, SessionSecretPlan,
};
use orrery_js::json;
use orrery_model::secrets::{
    SecretRealm, SecretRedactor, literal_env, pinned_env_names, secret_refs, secret_source, shares_pinned_source,
};
use orrery_model::{
    AgentSpec, Env, EnvValue, HostSpec, McpServerConfig, SecretDefinition, SecretSource, SecretsConfig,
};
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};

/// Why a secret could not be read. Never the value, never the provider's own error text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SecretFailure {
    Undefined,
    WrongHost,
    Missing,
    Unsupported,
    Unauthorized,
}

impl SecretFailure {
    pub fn as_str(self) -> &'static str {
        match self {
            SecretFailure::Undefined => "undefined",
            SecretFailure::WrongHost => "wrong-host",
            SecretFailure::Missing => "missing",
            SecretFailure::Unsupported => "unsupported",
            SecretFailure::Unauthorized => "unauthorized",
        }
    }
}

/// The first 32 hex digits of the SHA-256 of `value` as JSON.
fn digest(value: &Value) -> String {
    let mut hex = hex::encode(Sha256::digest(json::stringify(value).as_bytes()));
    hex.truncate(32);
    hex
}

/// A digest of what decides which machine and account a host's agents run on: everything in
/// its spec except tuning (workspace root, timeouts, session ceilings). Two specs with the
/// same id but a different endpoint have different bindings.
pub fn secret_host_binding(spec: &HostSpec) -> String {
    let endpoint = match spec {
        HostSpec::Local(_) => json!({"type": "local"}),
        HostSpec::Ssh(spec) => json!({
            "type": "ssh",
            "host": spec.host,
            "user": spec.user,
            "port": spec.port,
            "identityFile": spec.identity_file,
            "sshArgs": spec.ssh_args,
            "sshBinary": spec.ssh_binary,
            "remoteShell": spec.remote_shell,
        }),
    };
    format!("h1:{}", digest(&endpoint))
}

/// A digest of where a value is read on its host: the provider and the variable or path (#701).
/// A review-judge grant names it, so rotating the value at that source needs no new grant, while
/// pointing the same secret id at another variable or file is not covered.
pub fn secret_source_binding(source: &SecretSource) -> String {
    let location = match source {
        SecretSource::Env(source) => json!(["env", source.name]),
        SecretSource::File(source) => json!(["file", source.path]),
    };
    format!("s1:{}", digest(&location))
}

/// Ask `authorize` about every planned delivery, or refuse them all when there is no check.
pub async fn check_secret_use(
    plan: &SessionSecretPlan,
    host_id: &str,
    host: &HostSpec,
    agent_id: &str,
    authorize: Option<&AuthorizeSecretUse>,
) -> Result<()> {
    let Some(first) = plan.deliveries.first() else {
        return Ok(());
    };
    let Some(authorize) = authorize else {
        return Err(secret_unavailable(
            &first.id,
            SecretFailure::Unauthorized,
            "this caller has no server-verified authority to use secret references, and Orrery does not deliver one \
             without it",
            host_id,
        ));
    };
    let host_binding = secret_host_binding(host);
    let uses = plan
        .deliveries
        .iter()
        .map(|delivery| SecretUse {
            secret: delivery.id.clone(),
            provider: delivery.source.provider().to_owned(),
            host_id: host_id.to_owned(),
            host_binding: host_binding.clone(),
            agent_id: agent_id.to_owned(),
            purpose: None,
            destination: None,
            source_binding: None,
        })
        .collect();
    authorize(uses).await.map_err(|error| {
        if error.is_orrery() {
            error
        } else {
            secret_unavailable(&first.id, SecretFailure::Unauthorized, "the use check failed", host_id)
        }
    })
}

pub fn secret_unavailable(secret: &str, reason: SecretFailure, detail: &str, host_id: &str) -> OrreryError {
    OrreryError::new(
        ErrorCode::ConfigInvalid,
        format!("secret '{secret}' is unavailable: {detail}"),
    )
    .with_details(json!({"secret": secret, "reason": reason.as_str(), "hostId": host_id}))
}

/// The text contract for a secret value: it is UTF-8 text, and redaction works on that text.
/// Returns the text only when `bytes` decode as UTF-8 with no replacement, a byte order mark
/// kept; `None` when the value cannot be represented losslessly, so a host refuses it rather than
/// redacting a different string from the one the agent receives.
pub fn secret_text(bytes: &[u8]) -> Option<&str> {
    std::str::from_utf8(bytes).ok()
}

/// For hosts: a value that is not UTF-8 text, in words that never include it.
pub fn source_not_text(id: &str, source: &SecretSource, host_id: &str) -> OrreryError {
    let read = match source {
        SecretSource::Env(source) => format!("environment variable {}", source.name),
        SecretSource::File(source) => format!("file {}", source.path),
    };
    let detail = format!("{read} on host '{host_id}' is not UTF-8 text");
    secret_unavailable(id, SecretFailure::Unsupported, &detail, host_id)
}

/// For hosts: the error for a source that is not there, in words that never include a value.
pub fn source_missing(id: &str, source: &SecretSource, host_id: &str) -> OrreryError {
    let detail = match source {
        SecretSource::Env(source) => format!("environment variable {} is not set on host '{host_id}'", source.name),
        SecretSource::File(source) => {
            format!(
                "file {} does not exist or cannot be read on host '{host_id}'",
                source.path
            )
        }
    };
    secret_unavailable(id, SecretFailure::Missing, &detail, host_id)
}

/// Check every reference in the agent's own env and its inline MCP servers' env against the
/// catalog and `host`, and say what the host has to read. Reads nothing.
pub fn plan_session_secrets(
    host: &dyn AgentHost,
    agent: &AgentSpec,
    secrets: Option<&SecretsConfig>,
) -> Result<SessionSecretPlan> {
    let mut deliveries: IndexMap<String, SecretDelivery> = IndexMap::new();
    for (name, reference) in secret_refs(&agent.env) {
        let id = &reference.secret;
        planned(&mut deliveries, host, secrets, id)?.env.push(name.to_owned());
    }
    let mut mcp_secrets = Vec::new();
    for (server, config) in agent.mcp_servers.iter().enumerate() {
        for (name, reference) in secret_refs(&config.env) {
            planned(&mut deliveries, host, secrets, &reference.secret)?;
            mcp_secrets.push(McpSecret {
                server,
                name: name.to_owned(),
                secret: reference.secret.clone(),
            });
        }
    }
    let on_this_host = secrets
        .into_iter()
        .flat_map(IndexMap::values)
        .filter_map(|def| match def {
            SecretDefinition::Env(def) if def.host == host.id() => Some(def.name.clone()),
            SecretDefinition::Env(_) | SecretDefinition::File(_) => None,
        });
    // Every local host is the daemon's machine and shares its environment: a variable a
    // pinned secret (#701) is read from is withheld from every agent there, whichever local
    // host id the secret names.
    let pinned = match host.spec() {
        HostSpec::Local(_) => pinned_env_names(secrets),
        HostSpec::Ssh(_) => Vec::new(),
    };
    let mut withheld_env: Vec<String> = Vec::new();
    for name in on_this_host.chain(pinned) {
        if !withheld_env.contains(&name) {
            withheld_env.push(name);
        }
    }
    let mut agent = agent.clone();
    agent.env = only_literals(&agent.env);
    for server in &mut agent.mcp_servers {
        server.env = only_literals(&server.env);
    }
    Ok(SessionSecretPlan {
        agent,
        deliveries: deliveries.into_values().collect(),
        mcp_secrets,
        withheld_env,
    })
}

/// The one delivery of secret `id`, checked and planned the first time it is asked for.
fn planned<'a>(
    deliveries: &'a mut IndexMap<String, SecretDelivery>,
    host: &dyn AgentHost,
    secrets: Option<&SecretsConfig>,
    id: &str,
) -> Result<&'a mut SecretDelivery> {
    if !deliveries.contains_key(id) {
        let refused = |reason, detail: &str| Err(secret_unavailable(id, reason, detail, host.id()));
        let Some(def) = secrets.and_then(|secrets| secrets.get(id)) else {
            return refused(SecretFailure::Undefined, "no such secret is configured");
        };
        if def.host() != host.id() {
            let detail = format!(
                "it is bound to host '{}', and this session runs on '{}'",
                def.host(),
                host.id()
            );
            return refused(SecretFailure::WrongHost, &detail);
        }
        if def.destination().is_some() || shares_pinned_source(secrets, id, SecretRealm::One) {
            return refused(
                SecretFailure::Unsupported,
                "it, or a secret read from the same source, is pinned to a destination that only Orrery's own \
                 connection to it may use",
            );
        }
        if !host.delivers_secrets() {
            let detail = format!("host '{}' cannot read secrets", host.id());
            return refused(SecretFailure::Unsupported, &detail);
        }
        let delivery = SecretDelivery {
            id: id.to_owned(),
            source: secret_source(def),
            env: Vec::new(),
        };
        deliveries.insert(id.to_owned(), delivery);
    }
    Ok(&mut deliveries[id])
}

fn only_literals(env: &Env) -> Env {
    literal_env(env)
        .into_iter()
        .map(|(name, value)| (name, EnvValue::String(value)))
        .collect()
}

/// `ENV_SECRET_DELIVERY`: each secret the agent's env refers to is set in the agent process's
/// environment.
#[derive(Clone, Copy, Debug, Default)]
pub struct EnvSecretDelivery;

impl AgentSecretDelivery for EnvSecretDelivery {
    fn kind(&self) -> &str {
        "env"
    }

    fn spawn_options(&self, plan: &SessionSecretPlan) -> SecretSpawnOptions {
        SecretSpawnOptions {
            secrets: Some(plan.deliveries.clone()).filter(|deliveries| !deliveries.is_empty()),
            withheld_env: Some(plan.withheld_env.clone()).filter(|names| !names.is_empty()),
        }
    }
}

/// The MCP servers with their secret-backed variables filled from what the host read. A host
/// answers with every value the plan names or does not start the agent; a variable it gave no value
/// for is left out.
pub fn fill_mcp_secrets(plan: &SessionSecretPlan, values: &IndexMap<String, String>) -> Vec<McpServerConfig> {
    let mut servers = plan.agent.mcp_servers.clone();
    for secret in &plan.mcp_secrets {
        if let (Some(server), Some(value)) = (servers.get_mut(secret.server), values.get(&secret.secret)) {
            server.env.insert(secret.name.clone(), EnvValue::String(value.clone()));
        }
    }
    servers
}

/// Drop one trailing newline, which an editor or `echo` leaves at the end of a secret file.
pub fn trim_secret(value: &str) -> &str {
    value
        .strip_suffix("\r\n")
        .or_else(|| value.strip_suffix('\n'))
        .unwrap_or(value)
}

/// `env` without the withheld names: what an agent process inherits.
pub fn without_withheld(
    env: impl IntoIterator<Item = (String, String)>,
    withheld: Option<&[String]>,
) -> Vec<(String, String)> {
    // Windows environment names are case-insensitive.
    let same = |a: &str, b: &str| {
        if cfg!(windows) {
            a.to_uppercase() == b.to_uppercase()
        } else {
            a == b
        }
    };
    let withheld = withheld.unwrap_or_default();
    env.into_iter()
        .filter(|(name, _)| !withheld.iter().any(|held| same(held, name)))
        .collect()
}

/// The secret values a session holds now.
pub type SecretValues = Rc<dyn Fn() -> Vec<String>>;

struct RedactingLogger {
    logger: Rc<dyn Logger>,
    values: SecretValues,
}

impl Logger for RedactingLogger {
    fn log(&self, level: LogLevel, message: &str, fields: Value) {
        let redactor = SecretRedactor::new(&(self.values)());
        if redactor.is_empty() {
            self.logger.log(level, message, fields);
        } else {
            self.logger.log(level, &redactor.text(message), redactor.value(&fields));
        }
    }

    fn child(&self, fields: JsonObject) -> Rc<dyn Logger> {
        let fields = SecretRedactor::new(&(self.values)()).object(&fields);
        redacting_logger(self.logger.child(fields), self.values.clone())
    }
}

/// A logger that redacts the values `values()` returns from every message and field.
pub fn redacting_logger(logger: Rc<dyn Logger>, values: SecretValues) -> Rc<dyn Logger> {
    Rc::new(RedactingLogger { logger, values })
}

/// Redact secret values from an error - its message, an `OrreryError`'s details (stderr tails
/// among them) and its cause chain - so it can be returned or written as it is.
pub fn redact_error(error: OrreryError, values: &[String]) -> OrreryError {
    let redactor = SecretRedactor::new(values);
    if redactor.is_empty() {
        return error;
    }
    error.rewritten(&|text| redactor.text(text), &|details| redactor.object(details))
}
