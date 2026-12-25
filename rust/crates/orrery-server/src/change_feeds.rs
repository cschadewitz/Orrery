//! What a store-wide subscriber hears beside the runs: the process's, the workspace's and one person's
//! own changes, each from the model that makes them. A frame has no cursor and nothing to replay: the
//! current answer is one read away.

use std::rc::Rc;

use orrery_auth::notifications::plan_change_kinds_for;
use orrery_auth::{ChangeFeed, Principal};
use orrery_base::json;
use orrery_config::ConfigModel;
use orrery_coordinator::coordinator_model::{CoordinatorChange, CoordinatorChangeSource};
use orrery_js::json::to_value;
use orrery_model::{MutationActor, PlanEvent};
use orrery_protocol::subscriptions::NotificationMethod;
use orrery_reads::agent_model::AgentModel;
use orrery_store::PlanJournal;

use crate::methods::MethodSources;

/// The subscriber as of now, or `None` once its credential is not good. A feed of one person's changes
/// asks it as each change lands, so a narrowed grant counts and a revoked credential hears nothing.
pub type Viewer = Rc<dyn Fn() -> Option<Principal>>;

/// In the order the TypeScript attaches them.
pub fn change_feeds(sources: &MethodSources, viewer: &Viewer) -> Vec<ChangeFeed> {
    let feeds = [
        sources.agents.as_ref().map(agents),
        sources.config.as_ref().map(config),
        sources.plan_source.as_ref().map(plans),
        // Project memory (#1397): only the changes this caller may see.
        sources.memory.as_ref().map(|memory| {
            let viewer = viewer.clone();
            memory.changes_for(Rc::new(move || viewer().as_ref().map(actor)))
        }),
        sources.coordinator.as_ref().map(|coordinator| {
            let viewer = viewer.clone();
            coordinator_threads(coordinator.changes_for(Rc::new(move || viewer().as_ref().map(actor))))
        }),
        // Feedback triggers (#1852).
        sources.triggers.as_ref().map(|triggers| triggers.changes()),
        // A person's own views (#1967): only changes to views this caller owns.
        sources.ui.as_ref().map(|views| {
            let viewer = viewer.clone();
            views.changes_for(move || Some(viewer()?.id))
        }),
    ];
    feeds.into_iter().flatten().collect()
}

fn actor(principal: &Principal) -> MutationActor {
    MutationActor {
        credential_id: principal.credential_id.clone(),
        ..MutationActor::new(principal.id.clone())
    }
}

/// Agent health is in memory and has no sequence number; `agents.list` is the answer.
fn agents(model: &Rc<AgentModel>) -> ChangeFeed {
    let model = model.clone();
    Rc::new(move |announce| {
        model.on_change(move |change| {
            announce(
                NotificationMethod::AgentChanged,
                json!({ "at": change.at, "agent": to_value(&change.agent) }),
            );
        })
    })
}

/// A client that finds `revision` equal to the one it already holds - its own write, echoed back -
/// re-reads nothing.
fn config(model: &Rc<ConfigModel>) -> ChangeFeed {
    let model = model.clone();
    Rc::new(move |announce| {
        model.on_change(move |change| {
            let mut params = json!({ "document": change.document });
            if let Some(kind) = &change.kind {
                params["kind"] = to_value(kind);
            }
            if let Some(generation) = &change.generation {
                params["generation"] = to_value(generation);
            }
            params["revision"] = json!(change.revision);
            params["path"] = json!(change.path);
            params["at"] = json!(change.at);
            announce(NotificationMethod::ConfigChanged, params);
            for workflow in change.workflows.iter().flatten() {
                let mut params = json!({ "id": workflow.id, "version": workflow.version });
                if let Some(removed) = workflow.removed {
                    params["removed"] = json!(removed);
                }
                params["at"] = json!(change.at);
                announce(NotificationMethod::WorkflowsChanged, params);
            }
        })
    })
}

/// A plan is not a run: `since` is a run's sequence number, and the current answer is one `schedule.get`
/// away.
fn plans(journal: &Rc<dyn PlanJournal>) -> ChangeFeed {
    let journal = journal.clone();
    Rc::new(move |announce| {
        let tell = move |entry: &PlanEvent| {
            announce(
                NotificationMethod::PlanChanged,
                json!({
                    "planId": entry.plan_id,
                    "kinds": plan_change_kinds_for(entry.event_type().as_str()),
                    "seq": entry.seq,
                    "at": entry.at,
                }),
            );
        };
        journal.subscribe(Rc::new(tell), None)
    })
}

/// `coordinator.threads.get` is the answer.
fn coordinator_threads(source: CoordinatorChangeSource) -> ChangeFeed {
    Rc::new(move |announce| {
        source.on_change(move |change| match change {
            CoordinatorChange::Changed {
                thread_id,
                seq,
                status,
                at,
            } => announce(
                NotificationMethod::CoordinatorChanged,
                json!({ "threadId": thread_id, "seq": seq, "status": status, "at": at }),
            ),
            CoordinatorChange::Update {
                thread_id,
                turn_id,
                updates,
                at,
            } => announce(
                NotificationMethod::CoordinatorUpdate,
                json!({ "threadId": thread_id, "turnId": turn_id, "updates": updates, "at": at }),
            ),
        })
    })
}
