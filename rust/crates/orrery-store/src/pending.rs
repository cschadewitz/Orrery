//! Stand-ins for types that SCHEMA generates into orrery-model and CORE writes in orrery-core.
//! Each goes as soon as the real one lands; the names are the same.

use orrery_base::{Json, OrreryError, Result};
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

impl OrreryEvent {
    /// `OrreryEventSchema.parse(raw)`
    pub fn parse(raw: Json) -> Result<Self> {
        let text = |name: &str| raw.get(name).is_some_and(Json::is_string);
        let seq = raw.get("seq").and_then(Json::as_i64).is_some_and(|seq| seq >= 0);
        if text("id") && seq && text("runId") && text("at") && text("type") && raw.get("payload").is_some() {
            Ok(OrreryEvent(raw))
        } else {
            Err(OrreryError::plain("not an event"))
        }
    }

    /// `{ ...input, id, seq, at }`
    pub fn of(input: OrreryEventInput, id: String, seq: i64, at: String) -> Self {
        let mut raw = input.0;
        if let Json::Object(fields) = &mut raw {
            fields.insert("id".into(), id.into());
            fields.insert("seq".into(), seq.into());
            fields.insert("at".into(), at.into());
        }
        OrreryEvent(raw)
    }

    fn text(&self, name: &str) -> &str {
        self.0.get(name).and_then(Json::as_str).unwrap_or_default()
    }

    pub fn id(&self) -> &str {
        self.text("id")
    }

    pub fn run_id(&self) -> &str {
        self.text("runId")
    }

    pub fn seq(&self) -> i64 {
        self.0.get("seq").and_then(Json::as_i64).unwrap_or(-1)
    }

    /// `event.type`
    pub fn kind(&self) -> &str {
        self.text("type")
    }

    pub fn journal(&self) -> Option<EventJournalCorrelation> {
        self.0.get("journal").cloned().map(EventJournalCorrelation)
    }

    /// `event.type === "agent.update" && event.payload.update.cost`
    pub fn has_update_cost(&self) -> bool {
        self.0.pointer("/payload/update/cost").is_some_and(Json::is_object)
    }
}

impl OrreryEventInput {
    pub fn run_id(&self) -> &str {
        self.0.get("runId").and_then(Json::as_str).unwrap_or_default()
    }

    /// `input.type`
    pub fn kind(&self) -> &str {
        self.0.get("type").and_then(Json::as_str).unwrap_or_default()
    }

    /// `{ ...input, journal }`
    #[must_use]
    pub fn with_journal(mut self, journal: EventJournalCorrelation) -> Self {
        if let Json::Object(fields) = &mut self.0 {
            fields.insert("journal".into(), journal.0);
        }
        self
    }
}

impl EventJournalCorrelation {
    /// `correlation.kind === "continuation"`; the other kind is a revision.
    pub fn is_continuation(&self) -> bool {
        self.0.get("kind").and_then(Json::as_str) == Some("continuation")
    }
}

impl Artifact {
    /// `ArtifactSchema.parse(raw)`
    pub fn parse(raw: Json) -> Result<Self> {
        let text = |name: &str| raw.get(name).is_some_and(Json::is_string);
        if ["id", "kind", "name", "contentHash"].into_iter().all(text) && raw.pointer("/producedBy/runId").is_some() {
            Ok(Artifact(raw))
        } else {
            Err(OrreryError::plain("not an artifact"))
        }
    }

    fn text(&self, name: &str) -> &str {
        self.0.get(name).and_then(Json::as_str).unwrap_or_default()
    }

    pub fn id(&self) -> &str {
        self.text("id")
    }

    pub fn kind(&self) -> &str {
        self.text("kind")
    }

    pub fn name(&self) -> &str {
        self.text("name")
    }

    pub fn content_hash(&self) -> &str {
        self.text("contentHash")
    }

    pub fn version(&self) -> i64 {
        self.0.get("version").and_then(Json::as_i64).unwrap_or_default()
    }

    /// `artifact.producedBy.runId`
    pub fn run_id(&self) -> &str {
        self.0
            .pointer("/producedBy/runId")
            .and_then(Json::as_str)
            .unwrap_or_default()
    }
}
