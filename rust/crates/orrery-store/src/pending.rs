//! Stand-ins for types that SCHEMA generates into orrery-model and CORE writes in orrery-core.
//! Each goes as soon as the real one lands; the names are the same.

use orrery_base::Json;
use serde::{Deserialize, Serialize};

macro_rules! stand_ins {
    ($($name:ident)*) => {
        $(
            #[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
            #[serde(transparent)]
            pub struct $name(pub Json);
        )*
    };
}

macro_rules! documents {
    ($($name:ident)*) => {
        $(
            impl crate::Document for $name {
                fn id(&self) -> &str {
                    self.0.get("id").and_then(Json::as_str).unwrap_or_default()
                }
            }
        )*
    };
}

// orrery-model
stand_ins! {
    Artifact Decision Dependency DiagnosticsRecord EventJournalCorrelation ExecutionInputs ExecutionSensitivity
    Lease MemoryEvent MemoryEventInput OrreryEvent OrreryEventInput PeerEvent PeerEventDraft PeerLimits Plan
    PlanEvent PlanEventInput Request Risk WorkItem WorkItemClaim WorkflowDefinition
}
documents! { Decision Dependency Plan Request Risk WorkItem }

// orrery-core
stand_ins! { MemoryState PeerScopeState }
