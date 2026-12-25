//! Feedback triggers' methods (#1852), and which run a trigger admitted (2.81).

use std::rc::Rc;

use orrery_auth::{DaemonAuthOptions, MethodTable, Permission, Principal, holds, principal_of};
use orrery_core::features::feature_enabled;
use orrery_protocol::generated::intake::{INTAKE_GET_PARAMS_SCHEMA, INTAKE_LIST_PARAMS_SCHEMA};
use orrery_protocol::generated::triggers::{
    TRIGGERS_GET_PARAMS_SCHEMA, TRIGGERS_LIST_PARAMS_SCHEMA, TRIGGERS_SET_ENABLED_PARAMS_SCHEMA,
};
use orrery_reads::read_model::ReadModel;
use orrery_triggers::intake_model::{IntakeModel, IntakeReadSource, MayReadPayload};
use orrery_triggers::triggers_control::{TriggersControl, TriggersControlSource};
use orrery_triggers::triggers_model::{TriggersModel, TriggersReadSource};

use super::{MethodSources, row};
use crate::generated::methods::METHODS;

/// What a daemon's embedder has wired for the feedback triggers.
#[derive(Clone, Default)]
pub struct TriggerSources {
    /// The reads and `triggers.changed` (#1852). Read-only by its type.
    pub reads: Option<Rc<dyn TriggersReadSource>>,
    /// The intake journal's reads (#1852, 2.80), beside `reads`. Read-only by its type.
    pub intake: Option<Rc<dyn IntakeReadSource>>,
    /// `triggers.setEnabled` (#1852, 2.81), answered only beside `control`.
    pub control: Option<TriggersControlSource>,
}

impl TriggerSources {
    /// Gives `sources` the models over these while the `feedback-triggers` flag is on, and nothing
    /// without. `auth` is the policy the daemon starts with: feedback text is shown to a caller by
    /// its credential there.
    pub fn mount(self, auth: &DaemonAuthOptions, sources: &mut MethodSources) {
        if !feature_enabled("feedback-triggers") {
            return;
        }
        sources.triggers = self.reads.map(|reads| Rc::new(TriggersModel::new(reads, None)));
        sources.triggers_control = self.control.map(|control| Rc::new(TriggersControl::new(control)));
        sources.intake = self
            .intake
            .map(|intake| Rc::new(IntakeModel::new(intake, may_read_payload(auth.clone()), None)));
    }
}

/// Feedback text needs `triggers.read` and `artifacts.read`, as the caller's credential stands now:
/// asked before anything is read and again just before the text is answered.
fn may_read_payload(auth: DaemonAuthOptions) -> MayReadPayload {
    let both = |principal: &Principal| {
        holds(principal, Permission::TriggersRead) && holds(principal, Permission::ArtifactsRead)
    };
    Rc::new(move |ctx| {
        let Some(bound) = principal_of(ctx).map(|bound| &bound.principal) else {
            return false;
        };
        let Some(token) = auth.token() else {
            return both(bound);
        };
        let credential = bound.credential_id.as_deref();
        let latest = credential.and_then(|id| token.credentials.current(id).ok());
        latest.is_some_and(|latest| latest.id == bound.id && both(&latest))
    })
}

/// `runs.list` and `runs.get` in place of the reads' own: which runs a feedback trigger admitted
/// (2.81, #1852), with the flag on.
pub fn add_provenance(table: &mut MethodTable, reads: &Rc<ReadModel>, triggers: &Rc<TriggersModel>) {
    let model = (reads.clone(), triggers.clone());
    row!(table, in METHODS, model, "runs.list", |(reads, triggers), params, ctx| {
        let mut page = reads.runs_list(&params, ctx.list_scope.as_ref()).await?;
        triggers.with_triggers(&mut page.runs).await?;
        Ok(page)
    });
    row!(table, in METHODS, model, "runs.get", |(reads, triggers), params, _ctx| {
        let mut result = reads.runs_get(&params).await?;
        triggers.with_triggers(std::slice::from_mut(&mut result.run)).await?;
        Ok(result)
    });
}

/// The trigger methods this daemon has a source for. A read-only daemon has the reads alone.
pub fn add(table: &mut MethodTable, sources: &MethodSources) {
    if let Some(model) = &sources.triggers {
        let schema = &TRIGGERS_LIST_PARAMS_SCHEMA;
        row!(table, with schema, model, "triggers.list", |triggers, params, _ctx| triggers.list(&params).await);
        let schema = &TRIGGERS_GET_PARAMS_SCHEMA;
        row!(table, with schema, model, "triggers.get", |triggers, params, _ctx| triggers.get(&params).await);
    }
    if let Some(model) = &sources.triggers_control
        && sources.control.is_some()
    {
        let schema = &TRIGGERS_SET_ENABLED_PARAMS_SCHEMA;
        row!(table, with schema, model, "triggers.setEnabled", |control, params, _ctx| {
            control.set_enabled(&params).await
        });
    }
    if let Some(model) = &sources.intake {
        let schema = &INTAKE_LIST_PARAMS_SCHEMA;
        row!(table, with schema, model, "intake.list", |intake, params, _ctx| intake.list(&params).await);
        let schema = &INTAKE_GET_PARAMS_SCHEMA;
        row!(table, with schema, model, "intake.get", |intake, params, ctx| intake.get(&params, &ctx).await);
    }
}
