//! Feedback triggers' methods (#1852), and which run a trigger admitted (2.81).

use std::rc::Rc;

use orrery_auth::errors::auth_forbidden;
use orrery_auth::{DaemonAuthOptions, MethodContext, MethodTable, Permission, Principal, holds, principal_of};
use orrery_core::features::feature_enabled;
use orrery_protocol::generated::intake::{INTAKE_GET_PARAMS_SCHEMA, INTAKE_LIST_PARAMS_SCHEMA};
use orrery_protocol::generated::triggers::{
    TRIGGERS_GET_PARAMS_SCHEMA, TRIGGERS_LIST_PARAMS_SCHEMA, TRIGGERS_SET_ENABLED_PARAMS_SCHEMA,
    TRIGGERS_SETTLE_EFFECT_PARAMS_SCHEMA,
};
use orrery_triggers::intake_model::{IntakeModel, IntakeReadSource};
use orrery_triggers::triggers_control::{TriggersControl, TriggersControlSource};
use orrery_triggers::triggers_model::{TriggersModel, TriggersReadSource};

use super::{MethodSources, evals, row};

/// What a daemon's embedder has wired for the feedback triggers.
#[derive(Clone, Default)]
pub struct TriggerSources {
    /// The reads and `triggers.changed` (#1852). Read-only by its type.
    pub reads: Option<Rc<dyn TriggersReadSource>>,
    /// The intake journal's reads (#1852, 2.80), beside `reads`. Read-only by its type.
    pub intake: Option<Rc<dyn IntakeReadSource>>,
    /// `triggers.setEnabled` (#1852, 2.81) and `triggers.settleEffect` (#454, 2.180), answered only beside `control`.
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
        sources.may_manage_triggers = Some(holds_now(auth.clone(), &[Permission::TriggersManage]));
        // Feedback text needs both, asked before anything is read and again just before the text is answered.
        let may_read = holds_now(auth.clone(), &[Permission::TriggersRead, Permission::ArtifactsRead]);
        sources.intake = self
            .intake
            .map(|intake| Rc::new(IntakeModel::new(intake, may_read, None)));
    }
}

/// Whether a caller may do what it asks, on its credential as it stands when this is called.
pub type CallerMay = Rc<dyn Fn(&MethodContext) -> bool>;

fn holds_now(auth: DaemonAuthOptions, permissions: &'static [Permission]) -> CallerMay {
    let all = |principal: &Principal| permissions.iter().all(|permission| holds(principal, *permission));
    Rc::new(move |ctx| {
        let Some(bound) = principal_of(ctx).map(|bound| &bound.principal) else {
            return false;
        };
        let Some(token) = auth.token() else {
            return all(bound);
        };
        let credential = bound.credential_id.as_deref();
        let latest = credential.and_then(|id| token.credentials.current(id).ok());
        latest.is_some_and(|latest| latest.id == bound.id && all(&latest))
    })
}

/// The trigger methods this daemon has a source for, and among them those of evals. A read-only daemon has the
/// reads alone.
pub fn add(table: &mut MethodTable, sources: &MethodSources) {
    if let Some(model) = &sources.triggers {
        let schema = &TRIGGERS_LIST_PARAMS_SCHEMA;
        row!(table, with schema, model, "triggers.list", |triggers, params, _ctx| triggers.list(&params).await);
        let schema = &TRIGGERS_GET_PARAMS_SCHEMA;
        row!(table, with schema, model, "triggers.get", |triggers, params, _ctx| triggers.get(&params).await);
    }
    // Here because `hello` lists the methods in the order of the TypeScript's table.
    if let Some(evals) = &sources.evals {
        evals::add(table, evals);
    }
    if let Some(model) = &sources.triggers_control
        && sources.control.is_some()
    {
        let schema = &TRIGGERS_SET_ENABLED_PARAMS_SCHEMA;
        row!(table, with schema, model, "triggers.setEnabled", |control, params, _ctx| {
            control.set_enabled(&params).await
        });
        if model.can_settle() {
            let schema = &TRIGGERS_SETTLE_EFFECT_PARAMS_SCHEMA;
            let settling = (model.clone(), sources.may_manage_triggers.clone());
            row!(table, with schema, settling, "triggers.settleEffect", |(control, may_manage), params, ctx| {
                let authorize = move || match &may_manage {
                    Some(may_manage) if may_manage(&ctx) => Ok(()),
                    _ => Err(auth_forbidden()),
                };
                control.settle_effect(&params, Rc::new(authorize)).await
            });
        }
    }
    if let Some(model) = &sources.intake {
        let schema = &INTAKE_LIST_PARAMS_SCHEMA;
        row!(table, with schema, model, "intake.list", |intake, params, _ctx| intake.list(&params).await);
        let schema = &INTAKE_GET_PARAMS_SCHEMA;
        row!(table, with schema, model, "intake.get", |intake, params, ctx| intake.get(&params, &ctx).await);
    }
}
