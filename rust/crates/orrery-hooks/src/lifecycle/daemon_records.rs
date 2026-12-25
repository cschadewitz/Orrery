//! The lifecycle bus (#1932, experimental flag `hooks`; docs/hooks.md): the daemon's own lifecycle
//! records, and the event each yields.
//!
//! These happen in the daemon's process rather than in a log: it started, it is stopping, it
//! activated a configuration generation, a remote it delegates to changed state. The daemon hands
//! one to the bus as it happens (`LifecycleBus::publish_daemon`). They are not durable here: the
//! hook journal (#1937) is where they are kept for observe hooks that must survive a restart.
//! Each record yields exactly one event, from the record alone.

use orrery_base::{JsonObject, json};
use orrery_core::hooks::HookEventName;

use super::event::{LifecycleEvent, LifecycleEventIds, lifecycle_event};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DaemonLifecycleRecord {
    DaemonStarted {
        at: String,
    },
    DaemonStopping {
        at: String,
    },
    ConfigApplied {
        at: String,
        generation_id: String,
        revision: String,
    },
    RemoteChanged {
        at: String,
        /// The run and step a refused delegated step belonged to; absent for a remote's own state.
        run_id: Option<String>,
        step_run_id: Option<String>,
        remote_id: String,
        state: String,
        reason_code: Option<String>,
    },
}

/// The one lifecycle event `record` yields.
pub fn map_daemon_record(record: &DaemonLifecycleRecord) -> Vec<LifecycleEvent> {
    let none = LifecycleEventIds::none;
    vec![match record {
        DaemonLifecycleRecord::DaemonStarted { at } => {
            lifecycle_event(HookEventName::DaemonStarted, at, none(), JsonObject::new())
        }
        DaemonLifecycleRecord::DaemonStopping { at } => {
            lifecycle_event(HookEventName::DaemonStopping, at, none(), JsonObject::new())
        }
        DaemonLifecycleRecord::ConfigApplied {
            at,
            generation_id,
            revision,
        } => {
            let mut payload = JsonObject::new();
            payload.insert("generationId".to_owned(), json!(generation_id));
            payload.insert("revision".to_owned(), json!(revision));
            lifecycle_event(HookEventName::ConfigApplied, at, none(), payload)
        }
        DaemonLifecycleRecord::RemoteChanged {
            at,
            run_id,
            step_run_id,
            remote_id,
            state,
            reason_code,
        } => {
            let mut payload = JsonObject::new();
            payload.insert("remoteId".to_owned(), json!(remote_id));
            payload.insert("state".to_owned(), json!(state));
            if let Some(reason_code) = reason_code {
                payload.insert("reasonCode".to_owned(), json!(reason_code));
            }
            let ids = LifecycleEventIds {
                run_id: run_id.clone(),
                step_run_id: step_run_id.clone(),
            };
            lifecycle_event(HookEventName::RemoteChanged, at, ids, payload)
        }
    }]
}
