//! The disclosure grant a plain-rule judge is prepared under, and whether it still stands (#701).
//!
//! From packages/agents/src/review-judge/plain-rule-grant.ts.

use orrery_base::AbortSignal;
use orrery_js::date;

use crate::plain_rule_connection::{
    PlainRuleConnectionRefusal, PlainRuleDisclosureQuery, PlainRuleDisclosureService, PlainRuleGrantState,
};

fn live(expires_at: &str, now: f64) -> bool {
    date::parse(expires_at).is_some_and(|expires| expires as f64 > now)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ApprovedGrant {
    pub(crate) reference: String,
    pub(crate) revision: String,
}

/// The person's approval for exactly `query`, or why there is none.
pub(crate) async fn approved_grant(
    service: &dyn PlainRuleDisclosureService,
    query: &PlainRuleDisclosureQuery,
    now: &dyn Fn() -> f64,
    signal: &AbortSignal,
) -> Result<ApprovedGrant, PlainRuleConnectionRefusal> {
    let found = service.find(query, signal).await;
    if signal.aborted() {
        return Err(PlainRuleConnectionRefusal::Cancelled);
    }
    let found = found
        .map_err(|_| PlainRuleConnectionRefusal::DisclosureUnavailable)?
        .ok_or(PlainRuleConnectionRefusal::DisclosureGrantMissing)?;
    if found.query != *query || found.grant_ref.is_empty() || found.revision.is_empty() {
        return Err(PlainRuleConnectionRefusal::DisclosureGrantMismatch);
    }
    if !live(&found.expires_at, now()) {
        return Err(PlainRuleConnectionRefusal::DisclosureGrantExpired);
    }
    Ok(ApprovedGrant {
        reference: found.grant_ref,
        revision: found.revision,
    })
}

/// Whether `state`, the grant as it is now, is still the approved and unexpired revision.
pub(crate) fn grant_unchanged(grant: &ApprovedGrant, state: Option<&PlainRuleGrantState>, now: f64) -> bool {
    state.is_some_and(|state| state.revision == grant.revision && live(&state.expires_at, now))
}
