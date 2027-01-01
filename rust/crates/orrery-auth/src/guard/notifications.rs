//! Which pushed notifications may reach a principal, and what of each.

use std::borrow::Cow;

use orrery_base::{Json, Result};

use super::{Authorizer, reads_mobile};
use crate::artifact_projection::{artifact_event, event_without_artifacts};
use crate::principal::{Permission, Principal, holds, holds_plan, workflow_allowed};
use crate::resources::RunAccessKind;
use orrery_protocol::{
    AGENT_CHANGED, AGENT_UPDATE, CONFIG_CHANGED, COORDINATOR_CHANGED, COORDINATOR_UPDATE, DASHBOARD_SIGNIN_CHANGED,
    EVALS_CHANGED, EVENT_APPENDED, HOOKS_CHANGED, INPUT_ANSWERED, INPUT_INVALIDATED, INPUT_OPENED, MEMORY_CHANGED,
    PEERS_CHANGED, PLAN_CHANGED, RUN_CHANGED, STEP_CHANGED, TRIGGERS_CHANGED, UI_CHANGED, WORKFLOWS_CHANGED,
};

const RUN_NOTIFICATIONS: &[&str] = &[
    RUN_CHANGED,
    STEP_CHANGED,
    AGENT_UPDATE,
    INPUT_OPENED,
    INPUT_ANSWERED,
    INPUT_INVALIDATED,
    EVENT_APPENDED,
    // A scoped invalidation naming a root run (#377): runs.read and that run, like the rest.
    PEERS_CHANGED,
];

/// `String(params[key])`, for a param that names something.
fn named<'a>(params: &'a Json, key: &str) -> &'a str {
    params.get(key).and_then(Json::as_str).unwrap_or("undefined")
}

impl Authorizer {
    /// Whether one pushed notification may reach this principal. Run notifications need
    /// `runs.read` and the run; the store-wide ones each need their own read grant. A method
    /// this gate does not know is withheld - a newer push is not a bypass either.
    pub async fn allows_notification(&self, principal: &Principal, method: &str, params: &Json) -> Result<bool> {
        // A device is sent none of these: its own feed comes with the mobile read facade (#472).
        if principal.device.is_some() {
            return Ok(false);
        }
        if method == EVENT_APPENDED && !holds(principal, Permission::ArtifactsRead) {
            let kind = params
                .get("event")
                .and_then(|event| event.get("type"))
                .and_then(Json::as_str);
            if kind.is_none_or(|kind| kind.is_empty() || artifact_event(kind)) {
                return Ok(false);
            }
        }
        if RUN_NOTIFICATIONS.contains(&method) {
            return Ok(holds(principal, Permission::RunsRead)
                && self
                    .runs
                    .allows(principal, named(params, "runId"), RunAccessKind::Read)
                    .await?);
        }
        Ok(match method {
            AGENT_CHANGED => holds(principal, Permission::AgentsRead),
            CONFIG_CHANGED => holds(principal, Permission::ConfigRead),
            PLAN_CHANGED => {
                holds_plan(principal, Permission::PlanRead)
                    && self.plan_visible(principal, named(params, "planId")).await
            }
            WORKFLOWS_CHANGED => {
                holds(principal, Permission::WorkflowsRead) && workflow_allowed(&principal.scope, named(params, "id"))
            }
            // Names no entry. Which changes reach this subscriber at all is decided before this, by
            // whose entries they touched (`MemoryModel.changesFor`, #1397).
            MEMORY_CHANGED => holds(principal, Permission::MemoryRead),
            // Only ever about the subscriber's own threads: which changes reach it at all is decided
            // before this, by whose thread they touched (`CoordinatorModel.changesFor`, #1880).
            COORDINATOR_CHANGED | COORDINATOR_UPDATE => holds(principal, Permission::CoordinatorUse),
            // Ids only (#1852); every binding in the workspace is visible to a holder of the grant.
            TRIGGERS_CHANGED => holds(principal, Permission::TriggersRead),
            // Names an experiment and nothing in it. Which ones reach this subscriber is decided before
            // this, by what they run and who started them (`EvalsService::changes_for`, #2474).
            EVALS_CHANGED => holds(principal, Permission::RunsRead),
            // Names a view and carries no content. Whose views reach this subscriber is decided
            // before this, by who owns them (`UiViewService.changesFor`, #1967).
            UI_CHANGED => holds(principal, Permission::UiRead),
            // Names no hook: the daemon's hooks may have changed (#1938). Read as `hooks.list` is. And
            // what `dashboard.signin.pending` needs (#2018, 2.106): that frame names no request, but
            // that one exists at all is the read's to tell.
            HOOKS_CHANGED | DASHBOARD_SIGNIN_CHANGED => holds(principal, Permission::ConfigRead),
            _ => false,
        })
    }

    /// Whether a run notification may become a `mobile.invalidated` for this device (#472). The
    /// same per-notification rule as above, for the one audience it refuses outright: the device
    /// must hold `mobile.read`, the notification must be about a run, and that run must be one the
    /// device's own scope reads. Nothing of the notification is sent; the feed derives a collection,
    /// a run id and a position from it (mobile-watch).
    pub async fn allows_mobile_invalidation(&self, principal: &Principal, method: &str, params: &Json) -> Result<bool> {
        if !reads_mobile(principal) || !RUN_NOTIFICATIONS.contains(&method) {
            return Ok(false);
        }
        match params.get("runId").and_then(Json::as_str) {
            Some(run_id) => self.runs.allows(principal, run_id, RunAccessKind::Read).await,
            None => Ok(false),
        }
    }

    /// Authorize and project for this recipient, without changing a shared frame or stored event:
    /// the params to send, or `None` when it may not see this one.
    pub async fn project_notification<'a>(
        &self,
        principal: &Principal,
        method: &str,
        params: &'a Json,
    ) -> Result<Option<Cow<'a, Json>>> {
        if !self.allows_notification(principal, method, params).await? {
            return Ok(None);
        }
        if method != EVENT_APPENDED || holds(principal, Permission::ArtifactsRead) {
            return Ok(Some(Cow::Borrowed(params)));
        }
        let Some(event) = params.get("event") else {
            return Ok(Some(Cow::Borrowed(params)));
        };
        Ok(Some(match event_without_artifacts(event) {
            Cow::Borrowed(_) => Cow::Borrowed(params),
            Cow::Owned(event) => {
                let mut projected = params.clone();
                if let Json::Object(fields) = &mut projected {
                    fields.insert("event".to_owned(), event);
                }
                Cow::Owned(projected)
            }
        }))
    }
}
