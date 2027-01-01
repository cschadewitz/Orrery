//! What a store-wide subscriber hears beside the runs: the process's, the workspace's and one person's
//! own changes, each from the model that makes them. A frame has no cursor and nothing to replay: the
//! current answer is one read away.

use std::rc::Rc;

use orrery_auth::notifications::plan_change_kinds_for;
use orrery_auth::{ChangeFeed, Principal};
use orrery_base::{Clock, SystemClock, json};
use orrery_config::ConfigModel;
use orrery_control::hooks_model::HooksModel;
use orrery_control::live_input_notifications::LiveInputChangeSource;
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
pub fn change_feeds(sources: &MethodSources, viewer: &Viewer, sign_ins: Option<&ChangeFeed>) -> Vec<ChangeFeed> {
    let feeds = [
        sources.agents.as_ref().map(agents),
        sources.config.as_ref().map(config),
        sources.plan_changes.as_ref().map(plans),
        // Only the changes this caller may see.
        sources.memory.as_ref().map(|memory| memory.changes_for(acting(viewer))),
        sources
            .coordinator
            .as_ref()
            .map(|coordinator| coordinator_threads(coordinator.changes_for(acting(viewer)))),
        // Feedback triggers (#1852).
        sources.triggers.as_ref().map(|triggers| triggers.changes()),
        // Experiments (#2474): only those this caller may see.
        sources
            .evals
            .as_ref()
            .map(|evals| evals.service.changes_for(viewer.clone())),
        // Hooks (#1938).
        sources.hooks.as_ref().map(|hooks| hooks_changed(&hooks.model)),
        // A person's own views (#1967): only changes to views this caller owns.
        sources.ui.as_ref().map(|views| {
            let viewer = viewer.clone();
            views.changes_for(move || Some(viewer()?.id))
        }),
        sign_ins.cloned(),
    ];
    feeds.into_iter().flatten().collect()
}

/// The subscriber as project memory and the coordinator name a person.
fn acting(viewer: &Viewer) -> Rc<dyn Fn() -> Option<MutationActor>> {
    let viewer = viewer.clone();
    Rc::new(move || {
        viewer().map(|principal| MutationActor {
            credential_id: principal.credential_id,
            ..MutationActor::new(principal.id)
        })
    })
}

/// Tells a socket's subscribers when a waiting question lapses.
pub fn lapsed_inputs(source: Rc<dyn LiveInputChangeSource>) -> ChangeFeed {
    Rc::new(move |announce| {
        source.on_invalidated(Box::new(move |target| {
            let params = json!({ "runId": target.run_id, "target": target, "at": SystemClock.iso_now() });
            announce(NotificationMethod::InputInvalidated, params);
        }))
    })
}

/// Names no hook and has nothing to replay: `hooks.list` is the answer.
fn hooks_changed(model: &Rc<HooksModel>) -> ChangeFeed {
    let model = model.clone();
    Rc::new(move |announce| {
        model.on_change(move |change| announce(NotificationMethod::HooksChanged, json!({ "at": change.at })))
    })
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

/// One frame for each entry of the plan journal; `schedule.get` is the answer.
///
/// It hears this process's writes, which is the same boundary the run feed has: a plan a CLI beside the
/// daemon changed lands on the next read, not as a push - a property of an in-memory listener list rather
/// than of the store, which re-reads under a lock (#196).
fn plans(journal: &Rc<dyn PlanJournal>) -> ChangeFeed {
    let journal = journal.clone();
    Rc::new(move |announce| {
        let entry = move |entry: &PlanEvent| {
            announce(
                NotificationMethod::PlanChanged,
                json!({
                    "planId": entry.plan_id,
                    "kinds": to_value(plan_change_kinds_for(entry.event_type().as_str())),
                    "seq": entry.seq,
                    "at": entry.at,
                }),
            );
        };
        journal.subscribe(Rc::new(entry), None)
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
