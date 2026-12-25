//! Lifecycle observers and gates that plugins registered. The functions live in the plugin host; the
//! daemon's own registry asks them, with its time limits and its order.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{AbortSignal, Json, Result, json};
use orrery_core::hooks::HookDecisionValue;

use super::client::PluginHost;
use super::registered::RegisteredLifecycle;
use crate::lifecycle::{
    LifecycleObserver, LifecycleRegistry, PluginGate, PluginGateOptions, RawLifecycleEvent, Unregister,
};

/// One registration in the plugin host.
struct Registration {
    host: PluginHost,
    registration: u64,
}

#[async_trait(?Send)]
impl LifecycleObserver for Registration {
    async fn observe(&self, event: RawLifecycleEvent, signal: AbortSignal) -> Result<()> {
        let params = json!({ "registration": self.registration, "event": event.to_json() });
        self.host
            .call("lifecycle.observe", params, Some(&signal))
            .await
            .map(drop)
    }
}

/// A gate of a host that is gone fails like any other call, and a gate that fails counts as closed.
#[async_trait(?Send)]
impl PluginGate for Registration {
    async fn gate(
        &self,
        event: RawLifecycleEvent,
        current: HookDecisionValue,
        signal: AbortSignal,
    ) -> Result<Option<Json>> {
        let params = json!({
            "registration": self.registration, "event": event.to_json(), "current": current.as_str(),
        });
        self.host.call("lifecycle.gate", params, Some(&signal)).await
    }
}

/// Register what the plugins registered, in their order. A plugin that stops one of them later stops it
/// here too. A host with registrations is ended with [`PluginHost::close`]: they keep it.
pub fn register_lifecycle(
    host: &PluginHost,
    registry: &LifecycleRegistry,
    registered: &[RegisteredLifecycle],
) -> Result<()> {
    let of = |registration: u64| {
        Rc::new(Registration {
            host: host.clone(),
            registration,
        })
    };
    let mut stops: HashMap<u64, Unregister> = HashMap::new();
    for entry in registered {
        let (registration, stop) = match entry {
            RegisteredLifecycle::On { registration, event } => (registration, registry.on(event, of(*registration))?),
            RegisteredLifecycle::Gate {
                registration,
                event,
                id,
                retain_reason,
            } => {
                let options = PluginGateOptions {
                    id: id.clone(),
                    retain_reason: *retain_reason,
                };
                (registration, registry.gate(event, of(*registration), options)?)
            }
        };
        stops.insert(*registration, stop);
    }
    let stops = RefCell::new(stops);
    host.on_notify(
        "lifecycle.stop",
        Rc::new(move |params| {
            let registration = params.get("registration").and_then(Json::as_u64);
            let stop = registration.and_then(|registration| stops.borrow_mut().remove(&registration));
            if let Some(stop) = stop {
                stop.stop();
            }
        }),
    );
    Ok(())
}
