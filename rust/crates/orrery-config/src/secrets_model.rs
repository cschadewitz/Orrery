//! `secrets.list` and `secrets.check` (#336, part B2): what a principal may know about the
//! secret references this daemon is configured with, and whether one is present on its own
//! host now. Nothing here reads a value: a local check asks whether a variable is set or a
//! file is readable and non-empty, and an SSH check runs one quiet predicate on that host.
//! Present is not valid or deliverable: the value may still be wrong, not UTF-8 text, or
//! refused by the use decision. There is no fallback to any other host.

use std::cell::Cell;
use std::rc::Rc;

use indexmap::IndexMap;
use orrery_auth::principal::{ReviewJudge, SecretGrant, SecretProvider};
use orrery_auth::{Permission, Principal, holds};
use orrery_base::{ErrorCode, OrreryError, Result, json};
use orrery_contracts::agents::host::AgentHost;
use orrery_contracts::agents::registry::AgentRegistry;
use orrery_guards::secrets::{secret_host_binding, secret_source_binding};
use orrery_model::secrets::{SecretPurpose, secret_purpose, secret_source};
use orrery_model::{HostSpec, SecretDefinition};
use orrery_protocol::{
    SecretReferenceView, SecretReferenceViewProvider, SecretsCheckResult, SecretsCheckResultReason as Reason,
    SecretsListResult,
};
use orrery_sys::fs;

/// The live catalog and its hosts: the current configuration generation's registry.
pub trait SecretsSource {
    fn secrets(&self) -> IndexMap<String, SecretDefinition>;
    fn has_host(&self, id: &str) -> bool;
    fn host(&self, id: &str) -> Result<Rc<dyn AgentHost>>;
}

impl SecretsSource for AgentRegistry {
    fn secrets(&self) -> IndexMap<String, SecretDefinition> {
        AgentRegistry::secrets(self)
            .iter()
            .map(|(id, secret)| (id.clone(), secret.clone()))
            .collect()
    }

    fn has_host(&self, id: &str) -> bool {
        AgentRegistry::has_host(self, id)
    }

    fn host(&self, id: &str) -> Result<Rc<dyn AgentHost>> {
        AgentRegistry::host(self, id)
    }
}

const CHECK_TIMEOUT_MS: i64 = 15_000;
/// Remote checks in flight at once, across every caller. Each is one SSH process; a check
/// past this is answered `busy` without starting one.
pub const MAX_REMOTE_CHECKS: usize = 4;

fn shell_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

pub struct SecretsReadModel {
    source: Box<dyn Fn() -> Rc<dyn SecretsSource>>,
    max_remote_checks: usize,
    remote_checks: Cell<usize>,
}

/// One remote check under way.
struct Running<'a>(&'a Cell<usize>);

impl Drop for Running<'_> {
    fn drop(&mut self) {
        self.0.set(self.0.get() - 1);
    }
}

impl SecretsReadModel {
    pub fn new(source: impl Fn() -> Rc<dyn SecretsSource> + 'static) -> Self {
        Self::with_limit(source, MAX_REMOTE_CHECKS)
    }

    pub fn with_limit(source: impl Fn() -> Rc<dyn SecretsSource> + 'static, max_remote_checks: usize) -> Self {
        Self {
            source: Box::new(source),
            max_remote_checks,
            remote_checks: Cell::new(0),
        }
    }

    /// Whether `principal` may see reference `id` now: `secrets.read`, and a grant naming it as bound now.
    pub fn sees(&self, principal: &Principal, id: &str) -> Result<bool> {
        Ok(holds(principal, Permission::SecretsRead) && self.visible(principal)?.contains_key(id))
    }

    /// The references `principal` may see: all with `*`, else those its grant names as bound now.
    fn visible(&self, principal: &Principal) -> Result<IndexMap<String, SecretDefinition>> {
        let registry = (self.source)();
        let mut seen = IndexMap::new();
        for (id, secret) in registry.secrets() {
            let shown = match &principal.secrets {
                Some(SecretGrant::All) => true,
                Some(SecretGrant::Only(grant)) if registry.has_host(secret.host()) => {
                    let host = registry.host(secret.host())?;
                    let binding = secret_host_binding(host.spec());
                    let provider = match &secret {
                        SecretDefinition::Env(_) => SecretProvider::Env,
                        SecretDefinition::File(_) => SecretProvider::File,
                    };
                    let source = secret
                        .destination()
                        .map(|_| secret_source_binding(&secret_source(&secret)));
                    grant.iter().any(|entry| {
                        entry.secret == id
                            && entry.provider == provider
                            && entry.host == secret.host()
                            && entry.binding == binding
                            // A judge grant (#701) shows its secret only while it is pinned to the granted
                            // destination, for the judge's purpose, and read from the granted source.
                            && entry.destination.as_deref() == secret.destination()
                            && entry.purpose.map(|ReviewJudge::ReviewJudge| SecretPurpose::ReviewJudge)
                                == secret_purpose(&secret)
                            && entry.source == source
                    })
                }
                _ => false,
            };
            if shown {
                seen.insert(id, secret);
            }
        }
        Ok(seen)
    }

    pub fn list(&self, principal: &Principal) -> Result<SecretsListResult> {
        let sources = holds(principal, Permission::ConfigRead);
        let mut secrets: Vec<SecretReferenceView> = self
            .visible(principal)?
            .into_iter()
            .map(|(id, secret)| SecretReferenceView {
                id,
                host: secret.host().to_owned(),
                provider: match &secret {
                    SecretDefinition::Env(_) => SecretReferenceViewProvider::Env,
                    SecretDefinition::File(_) => SecretReferenceViewProvider::File,
                },
                description: secret.description().map(str::to_owned),
                name: match &secret {
                    SecretDefinition::Env(secret) if sources => Some(secret.name.clone()),
                    _ => None,
                },
                path: match &secret {
                    SecretDefinition::File(secret) if sources => Some(secret.path.clone()),
                    _ => None,
                },
            })
            .collect();
        secrets.sort_by(|a, b| orrery_js::string::locale_compare(&a.id, &b.id));
        Ok(SecretsListResult { secrets })
    }

    pub async fn check(&self, principal: &Principal, id: &str) -> Result<SecretsCheckResult> {
        let Some(secret) = self.visible(principal)?.shift_remove(id) else {
            return Err(
                OrreryError::new(ErrorCode::ConfigInvalid, format!("no secret reference '{id}'"))
                    .with_details(json!({ "secret": id, "reason": "not-found" })),
            );
        };
        let registry = (self.source)();
        let unavailable = if registry.has_host(secret.host()) {
            let host = registry.host(secret.host())?;
            match host.spec() {
                HostSpec::Local(_) => missing_here(&secret).await,
                HostSpec::Ssh(_) => self.unavailable_there(&*host, &secret).await,
            }
        } else {
            Some(Reason::UnknownHost)
        };
        Ok(SecretsCheckResult {
            id: id.to_owned(),
            host: secret.host().to_owned(),
            available: unavailable.is_none(),
            reason: unavailable,
        })
    }

    /// One command on the bound host, and metadata only even there: an env check asks a child
    /// shell (which sees exported variables only, as delivery does) whether `${NAME:+x}` is
    /// non-empty, so the value is never expanded, printed or piped anywhere; a file check
    /// only tests it. Tracing and stderr go off first, and if either cannot, the probe stops
    /// with its own status and the reference is reported unavailable.
    async fn unavailable_there(&self, host: &dyn AgentHost, secret: &SecretDefinition) -> Option<Reason> {
        let test = match secret {
            SecretDefinition::Env(secret) => {
                format!("sh -c {}", shell_quote(&format!("[ -n \"${{{}:+x}}\" ]", secret.name)))
            }
            SecretDefinition::File(secret) => {
                let path = shell_quote(&secret.path);
                format!("test -f {path} && test -r {path} && test -s {path}")
            }
        };
        // Only the exit status is wanted, so only a host that can give it alone is asked: its
        // output is never read or buffered. One with no such path is not probed at all.
        let Some(status) = host.exec_status() else {
            return Some(Reason::Unreachable);
        };
        if self.remote_checks.get() >= self.max_remote_checks {
            return Some(Reason::Busy);
        }
        self.remote_checks.set(self.remote_checks.get() + 1);
        let _running = Running(&self.remote_checks);
        let command = format!("{{ set +xv && exec 2>/dev/null; }} || exit 4; if {test}; then exit 0; else exit 3; fi");
        match status.exec_status(&command, CHECK_TIMEOUT_MS).await {
            Ok(Some(0)) => None,
            Ok(Some(3)) => Some(Reason::Missing),
            _ => Some(Reason::Unreachable),
        }
    }
}

async fn missing_here(secret: &SecretDefinition) -> Option<Reason> {
    let present = match secret {
        SecretDefinition::Env(secret) => std::env::var_os(&secret.name).is_some_and(|value| !value.is_empty()),
        SecretDefinition::File(secret) => {
            fs::access(&secret.path, fs::Access::R_OK).await.is_ok()
                && fs::stat(&secret.path)
                    .await
                    .is_ok_and(|info| info.is_file() && info.size > 0)
        }
    };
    (!present).then_some(Reason::Missing)
}
