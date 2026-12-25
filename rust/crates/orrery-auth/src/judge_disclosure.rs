//! The owner-authoritative source of plain-rule judge disclosure grants (#701). A judge prepared for
//! a run may send that run's action evidence to a hosted judge only under a grant the run's root
//! owner holds now: an entry in the `disclosures` of one of that principal's current credentials,
//! naming exactly the destination, provider version and wire format the judge asks for, on a
//! credential whose workflow scope includes the run's root workflow.
//!
//! - Owner-authoritative: grants are written only when an owner issues a credential (`orrery auth
//!   issue --judge-disclosure`, which derives the entry from the workspace's judge config). Nothing
//!   here can create or widen one, and no preset includes one.
//! - Current: `find`, `current` and `current_now` all read the owner's credentials as they are at
//!   that moment (the store re-reads its file), so revoking or expiring the credential, or
//!   reissuing it without the entry, stops the next send. `current_now` is synchronous, for the
//!   check at the dispatch itself.
//! - Bound: the run's root and its durable owner are resolved when the service is bound, and refused
//!   like a secret use when either fails. Every later answer (`find`, `current`, `current_now`)
//!   checks again, synchronously, that the ownership record still names that owner durably; a lost,
//!   changed or unreadable record answers no grant, just as a revoked credential does. Loopback
//!   compatibility mode keeps no credential records, so it has no grants and a judge there is
//!   always unavailable.
//!
//! A grant reference names the credential and the entry; the revision also covers the credential's
//! expiry. Neither names a value. `find` is audited (`judge.disclosure`); the per-call rechecks
//! are not, as the decision they repeat is already recorded.

use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{AbortSignal, ErrorCode, Json, JsonObject, LocalBoxFuture, OrreryError, Result, json};
use orrery_js::json::stringify;
use orrery_judge::plain_rule_connection::{
    PlainRuleDisclosureGrant, PlainRuleDisclosureQuery, PlainRuleDisclosureService, PlainRuleGrantState,
};
use orrery_sys::crypto::sha256;

use crate::audit::{AuditEvent, AuditOutcome, AuditSink, AuditTarget};
use crate::principal::{
    DisclosureGrantEntry, JUDGE_DISCLOSURE_REQUEST_SCHEMAS, Principal, PrincipalKind, ReviewJudge,
    disclosure_grant_entry, workflow_allowed,
};
use crate::resources::RunRoot;
use crate::secret_use::{RunOwnerAuthority, clip, durable_owner, engine_record};

/// A credential without an expiry: its grant lasts until it is revoked.
pub const NO_EXPIRY: &str = "9999-12-31T23:59:59.999Z";

fn digest(value: &Json) -> String {
    let mut hex = orrery_js::buffer::to_hex(&sha256(stringify(value).as_bytes()));
    hex.truncate(32);
    hex
}

fn grant_ref_of(credential_id: &str, entry: &DisclosureGrantEntry) -> String {
    format!("disclosure:{}", digest(&json!(["ref", credential_id, entry])))
}

fn revision_of(credential_id: &str, entry: &DisclosureGrantEntry, expires_at: &str) -> String {
    format!("r1:{}", digest(&json!(["revision", credential_id, entry, expires_at])))
}

fn refuse() -> OrreryError {
    let mut details = JsonObject::new();
    details.insert("reason".to_owned(), Json::from("unauthorized"));
    OrreryError::new(ErrorCode::ConfigInvalid, "judge disclosure is not granted to this run").with_details(details)
}

fn is_query(query: &PlainRuleDisclosureQuery) -> bool {
    query.purpose == ReviewJudge::TEXT && JUDGE_DISCLOSURE_REQUEST_SCHEMAS.contains(&query.request_schema.as_str())
}

struct Held {
    grant_ref: String,
    revision: String,
    expires_at: String,
    entry: DisclosureGrantEntry,
}

/// Every grant the owner holds now that applies to this run, in a stable order.
fn held(principals: Vec<Principal>, owner: &str, root: &RunRoot) -> Vec<Held> {
    let mut out = Vec::new();
    for principal in principals {
        let Some(credential_id) = principal.credential_id.as_deref().filter(|id| !id.is_empty()) else {
            continue;
        };
        if principal.id != owner
            || principal.kind != PrincipalKind::Credential
            || !workflow_allowed(&principal.scope, &root.workflow_id)
        {
            continue;
        }
        let expires_at = principal.expires_at.as_deref().unwrap_or(NO_EXPIRY);
        for entry in principal.disclosures.into_iter().flatten() {
            out.push(Held {
                grant_ref: grant_ref_of(credential_id, &entry),
                revision: revision_of(credential_id, &entry, expires_at),
                expires_at: expires_at.to_owned(),
                entry,
            });
        }
    }
    // The references are hexadecimal, which every locale puts in this order.
    out.sort_by(|a, b| a.grant_ref.cmp(&b.grant_ref));
    out
}

struct Bound {
    authority: Rc<dyn RunOwnerAuthority>,
    audit: Option<Rc<dyn AuditSink>>,
    run_id: String,
    root: RunRoot,
    owner: String,
}

/// The disclosure service for one run's judge. Fails (refused, like a secret use) when the run's
/// root or its durable owner cannot be established.
pub async fn bind_judge_disclosure(
    authority: Rc<dyn RunOwnerAuthority>,
    audit: Option<Rc<dyn AuditSink>>,
    run_id: &str,
) -> Result<Rc<dyn PlainRuleDisclosureService>> {
    let (root, owner) = durable_owner(&*authority, run_id, refuse).await?;
    if !authority.owner_now(&root.root_run_id, &owner) {
        return Err(refuse());
    }
    Ok(Rc::new(Bound {
        authority,
        audit,
        run_id: run_id.to_owned(),
        root,
        owner,
    }))
}

impl Bound {
    fn owned(&self) -> bool {
        self.authority.owner_now(&self.root.root_run_id, &self.owner)
    }

    /// Ownership first, then the owner's credentials: losing either answers no grant.
    fn now(&self) -> Vec<Held> {
        if !self.owned() {
            return Vec::new();
        }
        held(self.authority.principals(&self.owner), &self.owner, &self.root)
    }

    fn lookup(&self, grant_ref: &str) -> Option<PlainRuleGrantState> {
        let found = self.now().into_iter().find(|held| held.grant_ref == grant_ref)?;
        Some(PlainRuleGrantState {
            revision: found.revision,
            expires_at: found.expires_at,
        })
    }

    fn record(&self, outcome: AuditOutcome, destination: &str, reason: Option<&str>) {
        let Some(audit) = &self.audit else { return };
        let mut record = engine_record(AuditEvent::JudgeDisclosure, outcome, Some(&self.owner));
        record.target = Some(AuditTarget::from([
            ("runId".to_owned(), clip(&self.run_id)),
            ("destination".to_owned(), clip(destination)),
        ]));
        record.code = (outcome == AuditOutcome::Denied).then(|| "CONFIG_INVALID".to_owned());
        record.reason = reason.map(str::to_owned);
        audit.record(record);
    }
}

#[async_trait(?Send)]
impl PlainRuleDisclosureService for Bound {
    async fn find(
        &self,
        query: &PlainRuleDisclosureQuery,
        _signal: &AbortSignal,
    ) -> Result<Option<PlainRuleDisclosureGrant>> {
        if !is_query(query) {
            return Ok(None);
        }
        let names = |held: &Held| {
            let grant = vec![held.entry.clone()];
            let PlainRuleDisclosureQuery {
                purpose,
                destination,
                provider_version,
                request_schema,
            } = query;
            disclosure_grant_entry(Some(&grant), purpose, destination, provider_version, request_schema).is_some()
        };
        let Some(found) = self.now().into_iter().find(names) else {
            let reason = if self.owned() {
                "no current disclosure grant for this destination and provider"
            } else {
                "run ownership is not durable"
            };
            self.record(AuditOutcome::Denied, &query.destination, Some(reason));
            return Ok(None);
        };
        self.record(AuditOutcome::Succeeded, &query.destination, None);
        Ok(Some(PlainRuleDisclosureGrant {
            // The entry names exactly what was asked.
            query: query.clone(),
            grant_ref: found.grant_ref,
            revision: found.revision,
            expires_at: found.expires_at,
        }))
    }

    async fn current(&self, grant_ref: &str, _signal: &AbortSignal) -> Result<Option<PlainRuleGrantState>> {
        Ok(self.lookup(grant_ref))
    }

    fn current_now(&self, grant_ref: &str) -> Result<Option<PlainRuleGrantState>> {
        Ok(self.lookup(grant_ref))
    }
}

/// Binds the disclosure service of a run, by its id.
pub type JudgeDisclosureFor = Rc<dyn Fn(String) -> LocalBoxFuture<'static, Result<Rc<dyn PlainRuleDisclosureService>>>>;

/// The run's root owner's current credentials decide, as for secret use.
pub fn judge_disclosure(authority: Rc<dyn RunOwnerAuthority>, audit: Option<Rc<dyn AuditSink>>) -> JudgeDisclosureFor {
    Rc::new(move |run_id| {
        let (authority, audit) = (authority.clone(), audit.clone());
        Box::pin(async move { bind_judge_disclosure(authority, audit, &run_id).await })
    })
}
