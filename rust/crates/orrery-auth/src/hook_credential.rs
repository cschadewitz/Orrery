//! Hooks (#1943, experimental flag `hooks`; docs/hooks.md "Which credential a call uses"): the one
//! credential a tool hook's call is made with, and the decision for an `mcp` hook's server.
//! From packages/daemon/src/auth/hook-credential.ts.
//!
//! A trust record names the principal that granted it, never a credential, and that principal may
//! hold several. Each call uses exactly one, chosen afresh, which must:
//!
//! 1. belong to that principal and be in force (`CredentialStore::current_for_principal`: unrevoked,
//!    unexpired, never a device's);
//! 2. hold `hooks.trust` itself, now: only a credential that could trust the hook acts for it. That
//!    grant is only ever held with an unrestricted scope, so no run or workflow is outside it;
//! 3. cover the whole call alone. Grants of two credentials are never added together.
//!
//! The first that does, in the credentials file's order, is used. [`HookServerGrant::still`] holds the
//! call to that very credential, synchronously: another is never swapped in half way.

use std::rc::Rc;

use crate::audit::{AuditEvent, AuditOutcome, AuditSink, AuditTarget, AuditTransport};
use crate::principal::{
    CapabilityUseQuery, Permission, Principal, SecretUseQuery, capability_grant_covers, grant_covers, holds,
};
use crate::secret_use::{clip, engine_record, joined};

/// A principal's current authorities, read at each call.
pub type PrincipalsNow = Rc<dyn Fn(&str) -> Vec<Principal>>;

/// The credentials that may act for a hook `principal_id` trusted, in order (rules 1 and 2).
pub fn hook_credentials(principals: &PrincipalsNow, principal_id: &str) -> Vec<Principal> {
    let mut held = principals(principal_id);
    held.retain(|p| p.id == principal_id && p.device.is_none() && holds(p, Permission::HooksTrust));
    held
}

/// `chosen` as it stands now, or `None` when it may no longer act for a hook.
pub fn hook_credential_now(principals: &PrincipalsNow, chosen: &Principal) -> Option<Principal> {
    let mut held = hook_credentials(principals, &chosen.id).into_iter();
    held.find(|p| p.credential_id == chosen.credential_id)
}

/// A secret that a server's `env` names.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HookServerSecret {
    pub secret: String,
    /// `env` or `file`.
    pub provider: &'static str,
}

/// One `mcp` hook's use of a catalog server on the daemon's own host, as resolved for this call.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HookServerUse {
    pub principal_id: String,
    pub hook_ref: String,
    pub delivery_id: String,
    pub server: String,
    pub host_id: String,
    /// `secret_host_binding` of that host.
    pub host_binding: String,
    /// `mcp_server_definition_digest` of the server as defined now.
    pub definition: String,
    /// Its command meets `TRUSTED_EXECUTABLE_POLICY`; a grant naming the server needs that.
    pub trusted_executable: bool,
    /// Every secret its `env` names.
    pub secrets: Vec<HookServerSecret>,
    /// The run the event belongs to, for the audit line; absent outside a run.
    pub run_id: Option<String>,
}

impl HookServerUse {
    fn server_covered(&self, principal: &Principal) -> bool {
        let server = CapabilityUseQuery::McpServer {
            id: &self.server,
            host_id: &self.host_id,
            host_binding: &self.host_binding,
            definition: &self.definition,
            trusted_executable: self.trusted_executable,
        };
        holds(principal, Permission::CapabilitiesUse)
            && capability_grant_covers(principal.capabilities.as_ref(), server)
    }

    fn secrets_covered(&self, principal: &Principal) -> bool {
        let covered = |use_: &HookServerSecret| {
            let query = SecretUseQuery {
                secret: &use_.secret,
                provider: use_.provider,
                host_id: &self.host_id,
                host_binding: &self.host_binding,
                purpose: None,
                destination: None,
                source_binding: None,
            };
            grant_covers(principal.secrets.as_ref(), query)
        };
        self.secrets.is_empty() || (holds(principal, Permission::SecretsUse) && self.secrets.iter().all(covered))
    }

    fn covered(&self, principal: &Principal) -> bool {
        self.server_covered(principal) && self.secrets_covered(principal)
    }

    /// One audit line, with what it names besides the hook, the delivery and the run; denied with a `reason`.
    fn record(&self, audit: Option<&dyn AuditSink>, event: AuditEvent, named: (&str, String), reason: Option<String>) {
        let Some(audit) = audit else { return };
        let outcome = match reason {
            None => AuditOutcome::Succeeded,
            Some(_) => AuditOutcome::Denied,
        };
        let mut record = engine_record(event, outcome, Some(&self.principal_id));
        record.transport = AuditTransport::Hook;
        let mut target = AuditTarget::from([
            ("hook".to_owned(), clip(&self.hook_ref)),
            ("delivery".to_owned(), clip(&self.delivery_id)),
        ]);
        if let Some(run_id) = &self.run_id {
            target.insert("runId".to_owned(), clip(run_id));
        }
        target.insert(named.0.to_owned(), named.1);
        record.target = Some(target);
        record.code = reason.is_some().then(|| "AUTH_FORBIDDEN".to_owned());
        record.reason = reason;
        audit.record(record);
    }
}

/// The leave for one use, tied to the one credential that covers it.
pub struct HookServerGrant {
    principals: PrincipalsNow,
    chosen: Principal,
    use_: HookServerUse,
}

impl HookServerGrant {
    /// Whether that very credential still covers the use now.
    pub fn still(&self) -> bool {
        hook_credential_now(&self.principals, &self.chosen).is_some_and(|now| self.use_.covered(&now))
    }
}

/// Who decides an `mcp` hook's use of a catalog server.
#[derive(Clone)]
pub struct HookServerUseAuthority {
    pub principals: PrincipalsNow,
    pub audit: Option<Rc<dyn AuditSink>>,
}

impl HookServerUseAuthority {
    /// Decide and audit one use: `capability.use`, and `secret.use` when the server's `env` names
    /// secrets, with the trusting principal as actor and the hook and delivery as target. A line names
    /// the server and the secrets by id, never a value. `None` is a refusal.
    pub fn decide(&self, use_: HookServerUse) -> Option<HookServerGrant> {
        let audit = self.audit.as_deref();
        let server = clip(&use_.server);
        let mut candidates = hook_credentials(&self.principals, &use_.principal_id);
        let Some(chosen) = candidates.iter().position(|p| use_.covered(p)) else {
            let reason = if candidates.is_empty() {
                "no current credential that may trust hooks".to_owned()
            } else if candidates.iter().any(|p| use_.server_covered(p)) {
                "no single credential grants the server and its secrets".to_owned()
            } else {
                format!("mcpServer '{server}' not granted")
            };
            use_.record(audit, AuditEvent::CapabilityUse, ("mcpServers", server), Some(reason));
            return None;
        };
        use_.record(audit, AuditEvent::CapabilityUse, ("mcpServers", server), None);
        if !use_.secrets.is_empty() {
            let secrets = joined(use_.secrets.iter().map(|named| named.secret.as_str()));
            use_.record(audit, AuditEvent::SecretUse, ("secrets", secrets), None);
        }
        Some(HookServerGrant {
            principals: self.principals.clone(),
            chosen: candidates.swap_remove(chosen),
            use_,
        })
    }
}
