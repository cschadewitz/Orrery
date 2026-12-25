//! Generated from packages/core/src/model/plan-events.ts by rust/schema-export. Do not edit.

use indexmap::IndexMap;
use orrery_schema::Schema;
use orrery_schema::types;
use serde::Deserialize;
use serde::Deserializer;
use serde::Serialize;
use serde::Serializer;
use serde::ser::SerializeMap;
use serde_json::Value;

use super::model_plan::{Decision, Dependency, Plan, PlanOrigin, Risk};
use super::model_request::WorkItem;

orrery_schema::string_enum! {
    pub enum PlanEventType {
        PlanCreated = "plan.created",
        PlanUpdated = "plan.updated",
        RequestLinked = "request.linked",
        WorkItemAdded = "work-item.added",
        WorkItemUpdated = "work-item.updated",
        DependencyAdded = "dependency.added",
        DependencyResolved = "dependency.resolved",
        DependencyBound = "dependency.bound",
        RiskRaised = "risk.raised",
        RiskUpdated = "risk.updated",
        SignalsRejected = "signals.rejected",
        DecisionOpened = "decision.opened",
        DecisionUpdated = "decision.updated",
        DecisionResolved = "decision.resolved",
        ScheduleComputed = "schedule.computed",
        DispatchStarted = "dispatch.started",
        DispatchFinished = "dispatch.finished",
        DispatchDeferred = "dispatch.deferred",
    }
}

/// What one kind of [`PlanEvent`] holds.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(untagged)]
pub enum PlanEventPayload {
    PlanCreated(PlanEventPlanCreated),
    PlanUpdated(PlanEventPlanUpdated),
    RequestLinked(PlanEventRequestLinked),
    WorkItemAdded(PlanEventWorkItemAdded),
    WorkItemUpdated(PlanEventWorkItemUpdated),
    DependencyAdded(PlanEventDependencyAdded),
    DependencyResolved(PlanEventDependencyResolved),
    DependencyBound(PlanEventDependencyBound),
    RiskRaised(PlanEventRiskRaised),
    RiskUpdated(PlanEventRiskUpdated),
    SignalsRejected(PlanEventSignalsRejected),
    DecisionOpened(PlanEventDecisionOpened),
    DecisionUpdated(PlanEventDecisionUpdated),
    DecisionResolved(PlanEventDecisionResolved),
    ScheduleComputed(PlanEventScheduleComputed),
    DispatchStarted(PlanEventDispatchStarted),
    DispatchFinished(PlanEventDispatchFinished),
    DispatchDeferred(PlanEventDispatchDeferred),
}

impl PlanEventPayload {
    pub fn event_type(&self) -> PlanEventType {
        match self {
            Self::PlanCreated(_) => PlanEventType::PlanCreated,
            Self::PlanUpdated(_) => PlanEventType::PlanUpdated,
            Self::RequestLinked(_) => PlanEventType::RequestLinked,
            Self::WorkItemAdded(_) => PlanEventType::WorkItemAdded,
            Self::WorkItemUpdated(_) => PlanEventType::WorkItemUpdated,
            Self::DependencyAdded(_) => PlanEventType::DependencyAdded,
            Self::DependencyResolved(_) => PlanEventType::DependencyResolved,
            Self::DependencyBound(_) => PlanEventType::DependencyBound,
            Self::RiskRaised(_) => PlanEventType::RiskRaised,
            Self::RiskUpdated(_) => PlanEventType::RiskUpdated,
            Self::SignalsRejected(_) => PlanEventType::SignalsRejected,
            Self::DecisionOpened(_) => PlanEventType::DecisionOpened,
            Self::DecisionUpdated(_) => PlanEventType::DecisionUpdated,
            Self::DecisionResolved(_) => PlanEventType::DecisionResolved,
            Self::ScheduleComputed(_) => PlanEventType::ScheduleComputed,
            Self::DispatchStarted(_) => PlanEventType::DispatchStarted,
            Self::DispatchFinished(_) => PlanEventType::DispatchFinished,
            Self::DispatchDeferred(_) => PlanEventType::DispatchDeferred,
        }
    }

    /// The payload of an event of this type.
    pub fn read(event_type: PlanEventType, value: Value) -> Result<Self, serde_json::Error> {
        match event_type {
            PlanEventType::PlanCreated => types::read(value).map(Self::PlanCreated),
            PlanEventType::PlanUpdated => types::read(value).map(Self::PlanUpdated),
            PlanEventType::RequestLinked => types::read(value).map(Self::RequestLinked),
            PlanEventType::WorkItemAdded => types::read(value).map(Self::WorkItemAdded),
            PlanEventType::WorkItemUpdated => types::read(value).map(Self::WorkItemUpdated),
            PlanEventType::DependencyAdded => types::read(value).map(Self::DependencyAdded),
            PlanEventType::DependencyResolved => types::read(value).map(Self::DependencyResolved),
            PlanEventType::DependencyBound => types::read(value).map(Self::DependencyBound),
            PlanEventType::RiskRaised => types::read(value).map(Self::RiskRaised),
            PlanEventType::RiskUpdated => types::read(value).map(Self::RiskUpdated),
            PlanEventType::SignalsRejected => types::read(value).map(Self::SignalsRejected),
            PlanEventType::DecisionOpened => types::read(value).map(Self::DecisionOpened),
            PlanEventType::DecisionUpdated => types::read(value).map(Self::DecisionUpdated),
            PlanEventType::DecisionResolved => types::read(value).map(Self::DecisionResolved),
            PlanEventType::ScheduleComputed => types::read(value).map(Self::ScheduleComputed),
            PlanEventType::DispatchStarted => types::read(value).map(Self::DispatchStarted),
            PlanEventType::DispatchFinished => types::read(value).map(Self::DispatchFinished),
            PlanEventType::DispatchDeferred => types::read(value).map(Self::DispatchDeferred),
        }
    }
}

impl From<PlanEventPlanCreated> for PlanEventPayload {
    fn from(value: PlanEventPlanCreated) -> Self {
        Self::PlanCreated(value)
    }
}

impl From<PlanEventPlanUpdated> for PlanEventPayload {
    fn from(value: PlanEventPlanUpdated) -> Self {
        Self::PlanUpdated(value)
    }
}

impl From<PlanEventRequestLinked> for PlanEventPayload {
    fn from(value: PlanEventRequestLinked) -> Self {
        Self::RequestLinked(value)
    }
}

impl From<PlanEventWorkItemAdded> for PlanEventPayload {
    fn from(value: PlanEventWorkItemAdded) -> Self {
        Self::WorkItemAdded(value)
    }
}

impl From<PlanEventWorkItemUpdated> for PlanEventPayload {
    fn from(value: PlanEventWorkItemUpdated) -> Self {
        Self::WorkItemUpdated(value)
    }
}

impl From<PlanEventDependencyAdded> for PlanEventPayload {
    fn from(value: PlanEventDependencyAdded) -> Self {
        Self::DependencyAdded(value)
    }
}

impl From<PlanEventDependencyResolved> for PlanEventPayload {
    fn from(value: PlanEventDependencyResolved) -> Self {
        Self::DependencyResolved(value)
    }
}

impl From<PlanEventDependencyBound> for PlanEventPayload {
    fn from(value: PlanEventDependencyBound) -> Self {
        Self::DependencyBound(value)
    }
}

impl From<PlanEventRiskRaised> for PlanEventPayload {
    fn from(value: PlanEventRiskRaised) -> Self {
        Self::RiskRaised(value)
    }
}

impl From<PlanEventRiskUpdated> for PlanEventPayload {
    fn from(value: PlanEventRiskUpdated) -> Self {
        Self::RiskUpdated(value)
    }
}

impl From<PlanEventSignalsRejected> for PlanEventPayload {
    fn from(value: PlanEventSignalsRejected) -> Self {
        Self::SignalsRejected(value)
    }
}

impl From<PlanEventDecisionOpened> for PlanEventPayload {
    fn from(value: PlanEventDecisionOpened) -> Self {
        Self::DecisionOpened(value)
    }
}

impl From<PlanEventDecisionUpdated> for PlanEventPayload {
    fn from(value: PlanEventDecisionUpdated) -> Self {
        Self::DecisionUpdated(value)
    }
}

impl From<PlanEventDecisionResolved> for PlanEventPayload {
    fn from(value: PlanEventDecisionResolved) -> Self {
        Self::DecisionResolved(value)
    }
}

impl From<PlanEventScheduleComputed> for PlanEventPayload {
    fn from(value: PlanEventScheduleComputed) -> Self {
        Self::ScheduleComputed(value)
    }
}

impl From<PlanEventDispatchStarted> for PlanEventPayload {
    fn from(value: PlanEventDispatchStarted) -> Self {
        Self::DispatchStarted(value)
    }
}

impl From<PlanEventDispatchFinished> for PlanEventPayload {
    fn from(value: PlanEventDispatchFinished) -> Self {
        Self::DispatchFinished(value)
    }
}

impl From<PlanEventDispatchDeferred> for PlanEventPayload {
    fn from(value: PlanEventDispatchDeferred) -> Self {
        Self::DispatchDeferred(value)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct PlanEvent {
    pub id: String,
    /// Per-plan monotonic sequence number, assigned by the journal.
    pub seq: i64,
    pub plan_id: String,
    pub at: String,
    pub origin: PlanOrigin,
    pub payload: PlanEventPayload,
}

impl Serialize for PlanEvent {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("id", &self.id)?;
        map.serialize_entry("seq", &self.seq)?;
        map.serialize_entry("planId", &self.plan_id)?;
        map.serialize_entry("at", &self.at)?;
        map.serialize_entry("type", self.payload.event_type().as_str())?;
        map.serialize_entry("origin", &self.origin)?;
        map.serialize_entry("payload", &self.payload)?;
        map.end()
    }
}

impl<'de> Deserialize<'de> for PlanEvent {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let mut parts = types::Parts::new("PlanEvent", deserializer)?;
        Ok(Self {
            id: parts.required("id")?,
            seq: parts.required("seq")?,
            plan_id: parts.required("planId")?,
            at: parts.required("at")?,
            origin: parts.required("origin")?,
            payload: PlanEventPayload::read(parts.required("type")?, parts.value("payload"))
                .map_err(serde::de::Error::custom)?,
        })
    }
}

impl PlanEvent {
    pub fn event_type(&self) -> PlanEventType {
        self.payload.event_type()
    }
}

/// A [`PlanEvent`] before the store gives it `id`, `seq` and `at`.
#[derive(Clone, Debug, PartialEq)]
pub struct PlanEventInput {
    pub plan_id: String,
    pub origin: PlanOrigin,
    pub payload: PlanEventPayload,
}

impl Serialize for PlanEventInput {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("planId", &self.plan_id)?;
        map.serialize_entry("type", self.payload.event_type().as_str())?;
        map.serialize_entry("origin", &self.origin)?;
        map.serialize_entry("payload", &self.payload)?;
        map.end()
    }
}

impl<'de> Deserialize<'de> for PlanEventInput {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let mut parts = types::Parts::new("PlanEventInput", deserializer)?;
        Ok(Self {
            plan_id: parts.required("planId")?,
            origin: parts.required("origin")?,
            payload: PlanEventPayload::read(parts.required("type")?, parts.value("payload"))
                .map_err(serde::de::Error::custom)?,
        })
    }
}

impl PlanEventInput {
    pub fn event_type(&self) -> PlanEventType {
        self.payload.event_type()
    }
}

impl PlanEventInput {
    pub fn into_event(self, id: impl Into<String>, seq: i64, at: impl Into<String>) -> PlanEvent {
        PlanEvent {
            id: id.into(),
            seq,
            at: at.into(),
            plan_id: self.plan_id,
            origin: self.origin,
            payload: self.payload,
        }
    }
}

impl PlanEventInput {
    pub fn new(
        plan_id: impl Into<String>,
        origin: impl Into<PlanOrigin>,
        payload: impl Into<PlanEventPayload>,
    ) -> Self {
        Self {
            plan_id: plan_id.into(),
            origin: origin.into(),
            payload: payload.into(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PlanEventPlanCreated {
    pub plan: Plan,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanEventPlanUpdated {
    pub changes: IndexMap<String, Value>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanEventRequestLinked {
    pub request_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanEventWorkItemAdded {
    pub work_item: WorkItem,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanEventWorkItemUpdated {
    pub work_item_id: String,
    pub changes: IndexMap<String, Value>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanEventDependencyAdded {
    pub dependency: Dependency,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanEventDependencyResolved {
    pub dependency_id: String,
    pub status: PlanEventDependencyResolvedStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resolution: Option<String>,
}

impl PlanEventDependencyResolved {
    /// The fields without a default. The others have theirs.
    pub fn new(dependency_id: String, status: PlanEventDependencyResolvedStatus) -> Self {
        Self {
            dependency_id,
            status,
            resolution: None,
        }
    }
}

orrery_schema::string_enum! {
    pub enum PlanEventDependencyResolvedStatus {
        Satisfied = "satisfied",
        Failed = "failed",
        Waived = "waived",
        Open = "open",
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanEventDependencyBound {
    pub dependency_id: String,
    pub work_item_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanEventRiskRaised {
    pub risk: Risk,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanEventRiskUpdated {
    pub risk_id: String,
    pub changes: IndexMap<String, Value>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanEventSignalsRejected {
    pub artifact_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub run_id: Option<String>,
    pub issues: Vec<String>,
}

impl PlanEventSignalsRejected {
    /// The fields without a default. The others have theirs.
    pub fn new(artifact_id: String, issues: Vec<String>) -> Self {
        Self {
            artifact_id,
            run_id: None,
            issues,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PlanEventDecisionOpened {
    pub decision: Decision,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanEventDecisionUpdated {
    pub decision_id: String,
    pub changes: IndexMap<String, Value>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanEventDecisionResolved {
    pub decision_id: String,
    pub chosen: String,
    pub decided_by: PlanEventDecisionResolvedDecidedBy,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rationale: Option<String>,
}

impl PlanEventDecisionResolved {
    /// The fields without a default. The others have theirs.
    pub fn new(decision_id: String, chosen: String, decided_by: PlanEventDecisionResolvedDecidedBy) -> Self {
        Self {
            decision_id,
            chosen,
            decided_by,
            rationale: None,
        }
    }
}

orrery_schema::string_enum! {
    pub enum PlanEventDecisionResolvedDecidedBy {
        Matrix = "matrix",
        Agent = "agent",
        Human = "human",
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanEventScheduleComputed {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub run_id: Option<String>,
    pub ready: Vec<String>,
    pub waiting: Vec<String>,
    pub held: Vec<String>,
    pub unschedulable: Vec<String>,
    pub critical_path: Vec<String>,
}

impl PlanEventScheduleComputed {
    /// The fields without a default. The others have theirs.
    pub fn new(
        ready: Vec<String>,
        waiting: Vec<String>,
        held: Vec<String>,
        unschedulable: Vec<String>,
        critical_path: Vec<String>,
    ) -> Self {
        Self {
            run_id: None,
            ready,
            waiting,
            held,
            unschedulable,
            critical_path,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanEventDispatchStarted {
    pub work_item_id: String,
    pub run_id: String,
    pub reasons: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanEventDispatchFinished {
    pub work_item_id: String,
    pub run_id: String,
    pub status: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanEventDispatchDeferred {
    pub work_item_id: String,
    pub reason: String,
}

/// `patch`
pub static PATCH_SCHEMA: Schema = Schema::at(&super::GRAPH, 2036);
/// `PlanEventSchema`
pub static PLAN_EVENT_SCHEMA: Schema = Schema::at(&super::GRAPH, 2091);
orrery_schema::parsed!(PlanEvent, PLAN_EVENT_SCHEMA);
