//! Hooks (#1934, experimental flag `hooks`; docs/hooks.md): who may trust and revoke a hook, and the
//! audit line each act leaves.
//!
//! Trusting or revoking needs `hooks.trust` (owner preset only, and only with the flag on). Each
//! act is audited as an `operation`, a refusal as `authz.denied`; a line names the hook by its
//! reference and the trust by its digests (trust hash, program digest), and holds nothing else:
//! no path, argument, environment value or header from the definition.
//!
//! Trust is granted only by the explicit act (`orrery hooks trust`), and only for exactly what the
//! owner reviewed: the request names the hook's reference, definition digest, program digest and
//! interpreter (`HookTrustRequest::reviewed`, from `HookTrustStore::inspect`), and the store refuses
//! when the bytes it reads differ. Saving or applying a configuration never trusts anything: a
//! hook it adds or changes stays pending, an attention item, until that act. Nothing is trusted
//! because of where it was found or who saved it.
//!
//! An `mcp` hook (#1943) is trusted only by a principal granted its catalog server
//! (`capabilities.use` and a grant naming it), since its calls are made as that principal.

use std::rc::Rc;

use orrery_auth::audit::{AuditEvent, AuditOutcome, AuditRecord, AuditSink, AuditTarget, AuditTransport, actor_of};
use orrery_auth::errors::{AuthFailureCode, auth_forbidden};
use orrery_auth::principal::hook_server_named;
use orrery_auth::{Permission, Principal, holds};
use orrery_base::{Clock, ErrorCode, OrreryError, Result, system_clock};
use orrery_core::features::feature_enabled;
use orrery_core::hooks::{
    DeclaredHook, HOOKS_FLAG, HOOKS_OFF_MESSAGE, HookCommandVariables, HookPathRules, HookRefusedRoot,
    HookRefusedRootsOptions, hook_command_variables, hook_refused_roots,
};
use orrery_model::OrreryConfig;
use orrery_store::{HookTrustInput, HookTrustRecord, HookTrustReview, HookTrustStore, HookTrustSubjectInput};

const TRUST: &str = "hooks.trust";
const REVOKE: &str = "hooks.revoke";

/// Where the acts write: the trust store, and the audit log.
#[derive(Clone)]
pub struct HookTrustActs {
    pub store: Rc<HookTrustStore>,
    pub audit: Rc<dyn AuditSink>,
    pub transport: AuditTransport,
    pub clock: Option<Rc<dyn Clock>>,
}

/// Where the hooks of one configuration may live, and the variables they use.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HookTrustContext {
    pub variables: HookCommandVariables,
    pub roots: Vec<HookRefusedRoot>,
}

impl HookTrustContext {
    /// `hook`, as the trust store looks at it.
    pub fn subject<'a>(&'a self, hook: &'a DeclaredHook) -> HookTrustSubjectInput<'a> {
        HookTrustSubjectInput {
            hook,
            variables: &self.variables,
            roots: &self.roots,
        }
    }
}

/// The hook to trust, with what its configuration says about where it may live, and exactly what
/// the owner reviewed (`HookTrustStore::inspect`): trust is refused unless it still matches.
#[derive(Clone, Copy)]
pub struct HookTrustRequest<'a> {
    pub hook: &'a DeclaredHook,
    pub context: &'a HookTrustContext,
    pub reviewed: &'a HookTrustReview,
}

/// One act on one hook, as its audit lines name it.
struct Act<'a> {
    principal: &'a Principal,
    operation: &'static str,
    reference: &'a str,
    acts: &'a HookTrustActs,
}

impl Act<'_> {
    fn line(&self, event: AuditEvent, outcome: AuditOutcome) -> AuditRecord {
        let at = self.acts.clock.clone().unwrap_or_else(system_clock).iso_now();
        AuditRecord {
            actor: Some(actor_of(self.principal)),
            operation: Some(self.operation.to_owned()),
            target: Some(AuditTarget::from([("ref".to_owned(), self.reference.to_owned())])),
            ..AuditRecord::new(at, event, self.acts.transport, outcome)
        }
    }

    fn record(&self, entry: AuditRecord) {
        self.acts.audit.record(entry);
    }

    fn denied(&self, reason: &str) -> AuditRecord {
        AuditRecord {
            code: Some(AuthFailureCode::Forbidden.as_str().to_owned()),
            reason: Some(reason.to_owned()),
            ..self.line(AuditEvent::AuthzDenied, AuditOutcome::Denied)
        }
    }

    fn failed(&self, error: &OrreryError) {
        self.record(AuditRecord {
            code: Some(error.code().as_str().to_owned()),
            ..self.line(AuditEvent::Operation, AuditOutcome::Failed)
        });
    }

    /// Refuse, and audit the refusal, unless the principal holds `hooks.trust`.
    fn authorize(&self) -> Result<()> {
        if !feature_enabled(HOOKS_FLAG) {
            return Err(OrreryError::new(ErrorCode::NotSupported, HOOKS_OFF_MESSAGE));
        }
        if holds(self.principal, Permission::HooksTrust) {
            return Ok(());
        }
        self.record(self.denied("the principal does not hold hooks.trust"));
        Err(auth_forbidden())
    }
}

/// Trust `request.hook` as `principal`. Audited either way.
pub async fn trust_hook_as(
    principal: &Principal,
    request: HookTrustRequest<'_>,
    acts: &HookTrustActs,
) -> Result<HookTrustRecord> {
    let act = Act {
        principal,
        operation: TRUST,
        reference: &request.hook.r#ref,
        acts,
    };
    act.authorize()?;
    // An mcp hook is called as the principal that trusts it, so that principal must be granted its
    // server now (#1943); the call asks again, in full, every time.
    if let Some(mcp) = &request.hook.definition.mcp
        && !hook_server_named(principal, &mcp.server)
    {
        let mut entry = act.denied("the principal is not granted the hook's MCP server");
        let target = entry.target.get_or_insert_default();
        target.insert("mcpServers".to_owned(), mcp.server.clone());
        act.record(entry);
        return Err(auth_forbidden());
    }
    let input = HookTrustInput {
        subject: request.context.subject(request.hook),
        reviewed: request.reviewed,
        by: &principal.id,
    };
    match acts.store.trust(input).await {
        Ok(trust) => {
            let mut entry = act.line(AuditEvent::Operation, AuditOutcome::Succeeded);
            // The digests are all of the trust that a line may hold.
            let target = entry.target.get_or_insert_default();
            target.insert("trustHash".to_owned(), trust.trust_hash.clone());
            if let Some(digest) = &trust.program_digest {
                target.insert("programDigest".to_owned(), digest.clone());
            }
            act.record(entry);
            Ok(trust)
        }
        Err(error) => {
            act.failed(&error);
            Err(error)
        }
    }
}

/// Revoke trust in `reference` as `principal`. False when it was not trusted. Audited either way.
pub async fn revoke_hook_as(principal: &Principal, reference: &str, acts: &HookTrustActs) -> Result<bool> {
    let act = Act {
        principal,
        operation: REVOKE,
        reference,
        acts,
    };
    act.authorize()?;
    match acts.store.revoke(reference, &principal.id).await {
        Ok(true) => {
            act.record(act.line(AuditEvent::Operation, AuditOutcome::Succeeded));
            Ok(true)
        }
        Ok(false) => {
            act.record(AuditRecord {
                reason: Some("the hook was not trusted".to_owned()),
                ..act.line(AuditEvent::Operation, AuditOutcome::Failed)
            });
            Ok(false)
        }
        Err(error) => {
            act.failed(&error);
            Err(error)
        }
    }
}

/// Where the hooks of the configuration in `config_dir` may live, and the variables they use.
pub fn hook_trust_context(config: &OrreryConfig, config_dir: &str) -> HookTrustContext {
    HookTrustContext {
        variables: hook_command_variables(config_dir, HookPathRules::default().flavour),
        roots: hook_refused_roots(config, &HookRefusedRootsOptions::new(config_dir)),
    }
}
