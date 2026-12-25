//! A machine whose readings are the protocol's fixture (`hostResourceFixture()`), as a daemon's host source.

use std::cell::Cell;
use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{AbortSignal, OrreryError, Result};
use orrery_dashboard::operator_host_resources::HostResourceReadSource;
use orrery_js::json::stringify;
use orrery_protocol::HelloResultIdentity;

// The readings orrery-dashboard's own tests read.
#[allow(dead_code, reason = "the tests here need a few of the machines")]
#[path = "../../../orrery-dashboard/src/host_resource_fixtures.rs"]
pub mod host_resource_fixtures;

use host_resource_fixtures::host_resource_fixture;

pub struct HostReadings {
    /// The fixture that is read.
    machine: &'static str,
    instance_id: String,
    failure: Option<String>,
    collected: Cell<i64>,
}

impl HostReadings {
    /// A collector of the daemon that `identity` names.
    pub fn of(identity: &HelloResultIdentity) -> Rc<Self> {
        Self::of_machine("healthy", identity)
    }

    /// The same, of the machine that the fixture `machine` describes.
    pub fn of_machine(machine: &'static str, identity: &HelloResultIdentity) -> Rc<Self> {
        Rc::new(HostReadings {
            machine,
            instance_id: identity.instance_id.clone(),
            failure: None,
            collected: Cell::default(),
        })
    }

    /// A collector that fails with this text, which no caller may be told.
    pub fn failing(message: String) -> Rc<Self> {
        Rc::new(HostReadings {
            machine: "healthy",
            instance_id: String::new(),
            failure: Some(message),
            collected: Cell::default(),
        })
    }

    /// How often the machine was read: the `sequence` of the last snapshot.
    pub fn collected(&self) -> i64 {
        self.collected.get()
    }
}

#[async_trait(?Send)]
impl HostResourceReadSource for HostReadings {
    async fn snapshot(&self, _: &AbortSignal) -> Result<String> {
        if let Some(message) = &self.failure {
            return Err(OrreryError::plain(message.clone()));
        }
        self.collected.set(self.collected.get() + 1);
        let mut snapshot = host_resource_fixture(self.machine);
        snapshot.daemon_instance_id.clone_from(&self.instance_id);
        snapshot.sequence = self.collected.get();
        Ok(stringify(&snapshot))
    }
}
