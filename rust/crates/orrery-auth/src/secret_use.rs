//! The server-verified use decision for secret references (#336, part B). The engine asks it
//! at every session open, after the catalog and host checks and before the host reads
//! anything. See docs/secret-use-authority.md.
//!
//! The decision is about the run's *root* and the principal that durably owns it, and it is
//! made from that principal's credentials as they are now: a revoked or expired credential
//! stops the next open. It never says which credentials exist, and it never sees a value.

use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{ErrorCode, Json, JsonObject, LocalBoxFuture, OrreryError, Result};
use orrery_contracts::agents::SecretUse;
use orrery_guards::capability_use::{CapabilityUse, CapabilityUseCheck};
use orrery_hooks::hook_runner::secret_env::{AuthorizeHookSecretUse, HookSecretUse};
use orrery_js::{date, string};

use crate::audit::{AuditActor, AuditEvent, AuditOutcome, AuditRecord, AuditSink, AuditTarget, AuditTransport};
use crate::credentials::CredentialStore;
use crate::ownership::OwnershipStore;
use crate::principal::{
    CapabilityKind, CapabilityUseQuery, Grant, Permission, Principal, PrincipalKind, ReviewJudge, SecretUseQuery,
    capability_grant_covers, grant_covers, grants_every, holds, is_unrestricted, workflow_allowed,
};
use crate::resources::{ResourceResolver, RunAccess, RunAccessKind, RunRoot};

/// Resolves when the run may use every one of the secrets now; fails when not.
pub type SecretUseCheck = Rc<dyn Fn(String, Vec<SecretUse>) -> LocalBoxFuture<'static, Result<()>>>;

/// Whose a run is, and what that principal may do now: what every decision made for a run, and not for
/// a call, is made from. Nothing of it is cached.
#[async_trait(?Send)]
pub trait RunOwnerAuthority {
    /// The run's root run and its workflow, or `None` when its parent chain cannot be read.
    async fn root(&self, run_id: &str) -> Result<Option<RunRoot>>;
    /// The principal recorded as owning a root run (possibly still pending).
    fn owner(&self, root_run_id: &str) -> Result<Option<String>>;
    /// Fails unless `principal_id` is the root's *durable* owner. Pending attribution is not.
    async fn verify_owner(&self, root_run_id: &str, principal_id: &str) -> Result<()>;
    /// That principal's current authorities: unrevoked, unexpired, read now.
    fn principals(&self, principal_id: &str) -> Vec<Principal>;
    /// Synchronously, whether the root's durable ownership record names this principal now.
    fn owner_now(&self, _root_run_id: &str, _principal_id: &str) -> bool {
        false
    }
    /// Whether `principal` may read the root run now (#1890, a principal participant's scope). Without
    /// it no principal participant is authorized.
    async fn reads(&self, _principal: &Principal, _root_run_id: &str) -> Result<bool> {
        Ok(false)
    }
}

/// Token mode: the run's root owner's current credentials decide. A credential counts only while it is
/// unrevoked and unexpired, and the file is read again at every decision.
pub struct CredentialAuthority {
    access: RunAccess,
    credentials: Rc<CredentialStore>,
}

impl CredentialAuthority {
    pub fn new(
        resolver: Rc<dyn ResourceResolver>,
        ownership: OwnershipStore,
        credentials: Rc<CredentialStore>,
    ) -> Rc<Self> {
        Rc::new(CredentialAuthority {
            access: RunAccess::new(resolver, ownership),
            credentials,
        })
    }
}

#[async_trait(?Send)]
impl RunOwnerAuthority for CredentialAuthority {
    async fn root(&self, run_id: &str) -> Result<Option<RunRoot>> {
        Ok(self.access.root(run_id).await)
    }

    fn owner(&self, root_run_id: &str) -> Result<Option<String>> {
        self.access.ownership.owner(root_run_id)
    }

    async fn verify_owner(&self, root_run_id: &str, principal_id: &str) -> Result<()> {
        self.access.ownership.verify(root_run_id, principal_id).await
    }

    fn principals(&self, principal_id: &str) -> Vec<Principal> {
        self.credentials.current_for_principal(principal_id)
    }

    fn owner_now(&self, root_run_id: &str, principal_id: &str) -> bool {
        self.access.ownership.is_durable_owner_now(root_run_id, principal_id)
    }

    async fn reads(&self, principal: &Principal, root_run_id: &str) -> Result<bool> {
        self.access.allows(principal, root_run_id, RunAccessKind::Read).await
    }
}

/// Loopback compatibility mode: every caller is the one local principal, and no ownership is recorded,
/// so there is nothing to verify and every run is that principal's.
pub(crate) struct LoopbackAuthority(pub Principal);

#[async_trait(?Send)]
impl RunOwnerAuthority for LoopbackAuthority {
    async fn root(&self, run_id: &str) -> Result<Option<RunRoot>> {
        Ok(Some(RunRoot {
            root_run_id: run_id.to_owned(),
            workflow_id: "*".to_owned(),
            started_by: None,
            audience_run_id: None,
        }))
    }

    fn owner(&self, _root_run_id: &str) -> Result<Option<String>> {
        Ok(Some(self.0.id.clone()))
    }

    async fn verify_owner(&self, _root_run_id: &str, _principal_id: &str) -> Result<()> {
        Ok(())
    }

    fn principals(&self, _principal_id: &str) -> Vec<Principal> {
        vec![self.0.clone()]
    }

    async fn reads(&self, _principal: &Principal, _root_run_id: &str) -> Result<bool> {
        Ok(true)
    }
}

fn unauthorized(message: String, named: &[(&str, &str)]) -> OrreryError {
    let mut details = JsonObject::new();
    for (name, value) in named {
        details.insert((*name).to_owned(), Json::from(*value));
    }
    details.insert("reason".to_owned(), Json::from("unauthorized"));
    OrreryError::new(ErrorCode::ConfigInvalid, message).with_details(details)
}

fn refuse(use_: Option<&SecretUse>) -> OrreryError {
    let Some(SecretUse { secret, host_id, .. }) = use_ else {
        return unauthorized("use of secret references is not granted to this run".to_owned(), &[]);
    };
    unauthorized(
        format!("use of secret '{secret}' on host '{host_id}' is not granted to this run"),
        &[("secret", secret), ("hostId", host_id)],
    )
}

fn refuse_capability(use_: Option<&CapabilityUse>) -> OrreryError {
    match use_ {
        Some(CapabilityUse::Skill(skill)) => unauthorized(
            format!("skill '{}' is not granted to this run", skill.id),
            &[("kind", "skill"), ("id", &skill.id)],
        ),
        Some(CapabilityUse::McpServer(server)) => {
            let why = if server.trusted_executable {
                ""
            } else {
                ": a grant naming one server covers it only when its command is an absolute, canonical path to an executable that only root or the agent's account can change (see docs/secret-use-authority.md)"
            };
            unauthorized(
                format!(
                    "MCP server '{}' on host '{}' is not granted to this run{why}",
                    server.id, server.host_id
                ),
                &[("kind", "mcpServer"), ("id", &server.id), ("hostId", &server.host_id)],
            )
        }
        None => unauthorized("catalog capabilities are not granted to this run".to_owned(), &[]),
    }
}

/// Whether one authority covers one use: it holds `secrets.use`, its workflow scope includes
/// the run's root workflow, and its grant names the reference with the exact provider and the
/// host it is bound to now.
fn covers(principal: &Principal, root: &RunRoot, use_: &SecretUse) -> bool {
    let query = SecretUseQuery {
        secret: &use_.secret,
        provider: &use_.provider,
        host_id: &use_.host_id,
        host_binding: &use_.host_binding,
        purpose: use_.purpose.map(|_| ReviewJudge::ReviewJudge),
        destination: use_.destination.as_deref(),
        source_binding: use_.source_binding.as_deref(),
    };
    holds(principal, Permission::SecretsUse)
        && workflow_allowed(&principal.scope, &root.workflow_id)
        && grant_covers(principal.secrets.as_ref(), query)
}

/// The same for a catalog capability: `capabilities.use`, the workflow, and a grant naming it
/// (a narrow one only for a server whose command is a trusted executable on that host).
fn covers_capability(principal: &Principal, root: &RunRoot, use_: &CapabilityUse) -> bool {
    let query = match use_ {
        CapabilityUse::McpServer(server) => CapabilityUseQuery::McpServer {
            id: &server.id,
            host_id: &server.host_id,
            host_binding: &server.host_binding,
            definition: &server.definition,
            trusted_executable: server.trusted_executable,
        },
        CapabilityUse::Skill(skill) => CapabilityUseQuery::Skill {
            id: &skill.id,
            digest: &skill.digest,
        },
    };
    holds(principal, Permission::CapabilitiesUse)
        && workflow_allowed(&principal.scope, &root.workflow_id)
        && capability_grant_covers(principal.capabilities.as_ref(), query)
}

/// What a decision about one kind of use is made and told with.
struct Kind<U> {
    event: AuditEvent,
    names: fn(&[U]) -> AuditTarget,
    covers: fn(&Principal, &RunRoot, &U) -> bool,
    refuse: fn(Option<&U>) -> OrreryError,
    missing: fn(&U) -> String,
    /// One credential must cover every use together, not each use on its own. Catalog
    /// servers are a session's selected set, granted as one; secret uses keep their
    /// documented per-use rule.
    together: bool,
}

/// A decision the daemon made for a run and not for a call, as the audit log keeps it.
pub(crate) fn engine_record(event: AuditEvent, outcome: AuditOutcome, principal: Option<&str>) -> AuditRecord {
    let mut record = AuditRecord::new(date::now_iso(), event, AuditTransport::Engine, outcome);
    record.actor = principal.map(|principal| AuditActor {
        principal: principal.to_owned(),
        kind: PrincipalKind::Credential,
        credential: None,
    });
    record
}

/// `value.slice(0, 200)`.
pub(crate) fn clip(value: &str) -> String {
    string::slice(value, 0, Some(200))
}

/// The decision both checks share: the run's root, its durable owner, and that owner's current
/// authorities, one of which must cover every use. Audited once per decision.
async fn decide<U>(
    authority: &dyn RunOwnerAuthority,
    log: Option<&dyn AuditSink>,
    kind: &Kind<U>,
    run_id: &str,
    uses: &[U],
) -> Result<()> {
    let audit = |outcome: AuditOutcome, principal: Option<&str>, reason: Option<String>| {
        let Some(log) = log else { return };
        let mut record = engine_record(kind.event, outcome, principal);
        let mut target = AuditTarget::from([("runId".to_owned(), clip(run_id))]);
        target.extend((kind.names)(uses));
        record.target = Some(target);
        record.code = (outcome == AuditOutcome::Denied).then(|| "CONFIG_INVALID".to_owned());
        record.reason = reason;
        log.record(record);
    };
    let denied = |principal: Option<&str>, reason: String| audit(AuditOutcome::Denied, principal, Some(reason));

    let Some(root) = authority.root(run_id).await? else {
        denied(None, "run root unavailable".to_owned());
        return Err((kind.refuse)(uses.first()));
    };
    let Some(owner) = authority.owner(&root.root_run_id)?.filter(|owner| !owner.is_empty()) else {
        denied(None, "run has no recorded owner".to_owned());
        return Err((kind.refuse)(uses.first()));
    };
    if authority.verify_owner(&root.root_run_id, &owner).await.is_err() {
        denied(Some(&owner), "run ownership is not durable".to_owned());
        return Err((kind.refuse)(uses.first()));
    }
    let principals = owned_by(authority, &owner);
    let covered = |use_: &U| principals.iter().any(|p| (kind.covers)(p, &root, use_));
    if kind.together {
        let whole = |p: &Principal| uses.iter().all(|use_| (kind.covers)(p, &root, use_));
        if !principals.iter().any(whole) {
            // Name the first use no single credential covers alongside the rest, if any.
            let first = uses.iter().find(|use_| !covered(use_)).or(uses.first());
            let reason = match first {
                _ if principals.is_empty() => "no current grant".to_owned(),
                Some(first) if !covered(first) => (kind.missing)(first),
                _ => "no single credential grants the whole set".to_owned(),
            };
            denied(Some(&owner), reason);
            return Err((kind.refuse)(first));
        }
    } else if let Some(use_) = uses.iter().find(|use_| !covered(use_)) {
        let reason = if principals.is_empty() {
            "no current grant".to_owned()
        } else {
            (kind.missing)(use_)
        };
        denied(Some(&owner), reason);
        return Err((kind.refuse)(Some(use_)));
    }
    audit(AuditOutcome::Succeeded, Some(&owner), None);
    Ok(())
}

/// `owner`'s current authorities, and nobody else's.
pub(crate) fn owned_by(authority: &dyn RunOwnerAuthority, owner: &str) -> Vec<Principal> {
    let mut principals = authority.principals(owner);
    principals.retain(|principal| principal.id == owner);
    principals
}

pub(crate) fn joined<'a>(ids: impl Iterator<Item = &'a str>) -> String {
    let mut ids: Vec<&str> = ids.collect();
    ids.sort_by(|a, b| string::compare(a, b));
    ids.dedup();
    clip(&ids.join(","))
}

const SECRETS: Kind<SecretUse> = Kind {
    event: AuditEvent::SecretUse,
    names: |uses| {
        AuditTarget::from([(
            "secrets".to_owned(),
            joined(uses.iter().map(|use_| use_.secret.as_str())),
        )])
    },
    covers,
    refuse,
    missing: |use_| format!("secret '{}' not granted", use_.secret),
    together: false,
};

const CAPABILITIES: Kind<CapabilityUse> = Kind {
    event: AuditEvent::CapabilityUse,
    names: |uses| {
        let servers: Vec<&str> = uses
            .iter()
            .filter_map(|use_| match use_ {
                CapabilityUse::McpServer(server) => Some(server.id.as_str()),
                CapabilityUse::Skill(_) => None,
            })
            .collect();
        let skills: Vec<&str> = uses
            .iter()
            .filter_map(|use_| match use_ {
                CapabilityUse::Skill(skill) => Some(skill.id.as_str()),
                CapabilityUse::McpServer(_) => None,
            })
            .collect();
        let mut names = AuditTarget::new();
        if !servers.is_empty() || skills.is_empty() {
            names.insert("mcpServers".to_owned(), joined(servers.into_iter()));
        }
        if !skills.is_empty() {
            names.insert("skills".to_owned(), joined(skills.into_iter()));
        }
        names
    },
    covers: covers_capability,
    refuse: refuse_capability,
    missing: |use_| match use_ {
        CapabilityUse::Skill(skill) => format!("skill '{}' not granted", skill.id),
        CapabilityUse::McpServer(server) => format!("MCP server '{}' not granted", server.id),
    },
    together: true,
};

pub fn secret_use_authority(authority: Rc<dyn RunOwnerAuthority>, audit: Option<Rc<dyn AuditSink>>) -> SecretUseCheck {
    Rc::new(move |run_id, uses| {
        let (authority, audit) = (authority.clone(), audit.clone());
        Box::pin(async move { decide(&*authority, audit.as_deref(), &SECRETS, &run_id, &uses).await })
    })
}

/// The use decision for catalog MCP servers (#337), asked at every session open that would
/// give an agent one. Same root, owner and current-credential rules as secrets.
pub fn capability_use_authority(
    authority: Rc<dyn RunOwnerAuthority>,
    audit: Option<Rc<dyn AuditSink>>,
) -> CapabilityUseCheck {
    Rc::new(move |run_id, uses| {
        let (authority, audit) = (authority.clone(), audit.clone());
        Box::pin(async move { decide(&*authority, audit.as_deref(), &CAPABILITIES, &run_id, &uses).await })
    })
}

/// A synchronous use decision for one run (#701), for a check that must sit in the same turn as
/// the act it guards (a review judge's dispatch). Binding resolves the run's root and verifies its
/// durable owner, which never change for a run, and refuses like `secret_use_authority` when either
/// fails. The returned check then reads that owner's credentials as they are at each call, so a
/// revoked or expired credential is refused at the next call. It records no audit entry: the
/// awaited `secret_use_authority` decision made before the read records the use.
pub type BoundSecretUseCheck = Rc<dyn Fn(&[SecretUse]) -> bool>;

pub async fn bind_secret_use(authority: Rc<dyn RunOwnerAuthority>, run_id: &str) -> Result<BoundSecretUseCheck> {
    let (root, owner) = durable_owner(&*authority, run_id, || refuse(None)).await?;
    Ok(Rc::new(move |uses| {
        let principals = owned_by(&*authority, &owner);
        uses.iter()
            .all(|use_| principals.iter().any(|p| covers(p, &root, use_)))
    }))
}

/// The run's root and the principal that durably owns it, or the refusal.
pub(crate) async fn durable_owner(
    authority: &dyn RunOwnerAuthority,
    run_id: &str,
    refuse: impl Fn() -> OrreryError,
) -> Result<(RunRoot, String)> {
    let root = authority.root(run_id).await?.ok_or_else(&refuse)?;
    let owner = authority
        .owner(&root.root_run_id)?
        .filter(|owner| !owner.is_empty())
        .ok_or_else(&refuse)?;
    authority
        .verify_owner(&root.root_run_id, &owner)
        .await
        .map_err(|_| refuse())?;
    Ok((root, owner))
}

/// Loopback compatibility mode: every caller is `LOCAL_PRINCIPAL`, which holds every owner
/// permission, so every run may use every reference while the daemon runs in that mode. That
/// mode keeps no ownership records, so there is nothing to verify, and no audit log.
pub fn loopback_secret_use(principal: Principal, audit: Option<Rc<dyn AuditSink>>) -> Result<SecretUseCheck> {
    if !principal.secrets.as_ref().is_some_and(Grant::is_all) || !is_unrestricted(&principal.scope) {
        return Err(OrreryError::plain(
            "loopback secret use needs an unrestricted principal granted every reference",
        ));
    }
    Ok(secret_use_authority(Rc::new(LoopbackAuthority(principal)), audit))
}

/// Loopback compatibility mode for catalog capabilities (#337): every run may be given every one.
pub fn loopback_capability_use(principal: Principal, audit: Option<Rc<dyn AuditSink>>) -> Result<CapabilityUseCheck> {
    let every = |kind| grants_every(principal.capabilities.as_ref(), kind);
    if !every(CapabilityKind::McpServer) || !every(CapabilityKind::Skill) || !is_unrestricted(&principal.scope) {
        return Err(OrreryError::plain(
            "loopback capability use needs an unrestricted principal granted every capability",
        ));
    }
    Ok(capability_use_authority(Rc::new(LoopbackAuthority(principal)), audit))
}

/// Who decides a hook's use of a secret.
pub struct HookSecretUseOptions {
    /// The daemon owner's principal id.
    pub owner: String,
    /// That principal's current authorities, read at each decision.
    pub principals: Rc<dyn Fn(&str) -> Vec<Principal>>,
    /// The host binding of a host id as configured now (`secret_host_binding`).
    pub host_binding: Rc<dyn Fn(&str) -> Option<String>>,
    pub audit: Option<Rc<dyn AuditSink>>,
}

/// Hooks (#1950, experimental flag `hooks`): the `secret.use` decision for a hook's own secret
/// references (a command hook's `env`, an `http` hook's header secrets and signing key), asked by the
/// hook runner once per attempt before any value is read.
///
/// A hook acts for the daemon, not for a run, so the decision is the daemon owner's: a use is allowed
/// only while one of the owner's current authorities (unrevoked, unexpired, read now) holds
/// `secrets.use` and a grant naming exactly that secret, provider and host binding. No other
/// principal's grant counts, however the hook came to be trusted. Every decision is audited as
/// `secret.use` with transport `engine`, the owner as actor and the hook's id, the delivery and the
/// secrets' ids as its target: never a value.
pub fn hook_secret_use_authority(options: HookSecretUseOptions) -> AuthorizeHookSecretUse {
    let options = Rc::new(options);
    Rc::new(move |uses| {
        let options = options.clone();
        Box::pin(async move { options.decide(&uses) })
    })
}

impl HookSecretUseOptions {
    fn decide(&self, uses: &[HookSecretUse]) -> Result<()> {
        let audit = |outcome: AuditOutcome, reason: Option<String>| {
            let Some(log) = &self.audit else { return };
            let mut record = engine_record(AuditEvent::SecretUse, outcome, Some(&self.owner));
            let mut target = AuditTarget::new();
            if let Some(first) = uses.first() {
                target.insert("hook".to_owned(), clip(&first.hook_id));
                target.insert("delivery".to_owned(), clip(&first.delivery_id));
            }
            let secrets = joined(uses.iter().map(|use_| use_.secret.as_str()));
            target.insert("secrets".to_owned(), secrets);
            record.target = Some(target);
            record.code = (outcome == AuditOutcome::Denied).then(|| "CONFIG_INVALID".to_owned());
            record.reason = reason;
            log.record(record);
        };
        let mut principals = (self.principals)(&self.owner);
        principals.retain(|principal| principal.id == self.owner);
        for use_ in uses {
            let covered = (self.host_binding)(&use_.host_id).is_some_and(|host_binding| {
                principals.iter().any(|principal| {
                    let query = SecretUseQuery {
                        secret: &use_.secret,
                        provider: use_.provider,
                        host_id: &use_.host_id,
                        host_binding: &host_binding,
                        purpose: None,
                        destination: None,
                        source_binding: None,
                    };
                    holds(principal, Permission::SecretsUse) && grant_covers(principal.secrets.as_ref(), query)
                })
            });
            if !covered {
                let reason = if principals.is_empty() {
                    "no current grant".to_owned()
                } else {
                    format!("secret '{}' not granted to the owner", use_.secret)
                };
                audit(AuditOutcome::Denied, Some(reason));
                return Err(refuse(None));
            }
        }
        audit(AuditOutcome::Succeeded, None);
        Ok(())
    }
}
