//! Generated from packages/core/src/model/usage-ledger.ts by rust/schema-export. Do not edit.

use orrery_schema::Schema;
use orrery_schema::types;
use serde::Deserialize;
use serde::Deserializer;
use serde::Serialize;
use serde::Serializer;
use serde::ser::SerializeMap;
use serde_json::Value;

pub const USAGE_LEDGER_FLAG: &str = "usage-ledger";

orrery_schema::string_enum! {
    /// Why a turn has no figure.
    pub enum UsageUnknownReason {
        NotReported = "not-reported",
        ForkUnsettled = "fork-unsettled",
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Unknown {
    pub reason: UsageUnknownReason,
}

impl Serialize for Unknown {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("state", "unknown")?;
        map.serialize_entry("reason", &self.reason)?;
        map.end()
    }
}

impl Unknown {
    pub const STATE: &'static str = "unknown";
}

/// Unreported when the turn ended, and in the figure of the session's next turn that reported.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Carried {
    pub to: String,
}

impl Serialize for Carried {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("state", "carried")?;
        map.serialize_entry("to", &self.to)?;
        map.end()
    }
}

impl Carried {
    pub const STATE: &'static str = "carried";
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum UsageTokens {
    Reported(UsageTokensReported),
    Carried(Carried),
    Unknown(Unknown),
}

impl<'de> Deserialize<'de> for UsageTokens {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("state").and_then(Value::as_str) {
            Some("reported") => types::read(value).map(Self::Reported),
            Some("carried") => types::read(value).map(Self::Carried),
            Some("unknown") => types::read(value).map(Self::Unknown),
            _ => Err(types::unknown_tag("UsageTokens", "state", &value)),
        }
    }
}

impl UsageTokens {
    pub fn state(&self) -> &'static str {
        match self {
            Self::Reported(_) => "reported",
            Self::Carried(_) => "carried",
            Self::Unknown(_) => "unknown",
        }
    }
}

impl From<UsageTokensReported> for UsageTokens {
    fn from(value: UsageTokensReported) -> Self {
        Self::Reported(value)
    }
}

impl From<Carried> for UsageTokens {
    fn from(value: Carried) -> Self {
        Self::Carried(value)
    }
}

impl From<Unknown> for UsageTokens {
    fn from(value: Unknown) -> Self {
        Self::Unknown(value)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(untagged)]
pub enum UsageCost {
    Actual(UsageCostActual),
    Estimated(UsageCostEstimated),
    Carried(Carried),
    Unknown(Unknown),
}

impl<'de> Deserialize<'de> for UsageCost {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("state").and_then(Value::as_str) {
            Some("actual") => types::read(value).map(Self::Actual),
            Some("estimated") => types::read(value).map(Self::Estimated),
            Some("carried") => types::read(value).map(Self::Carried),
            Some("unknown") => types::read(value).map(Self::Unknown),
            _ => Err(types::unknown_tag("UsageCost", "state", &value)),
        }
    }
}

impl UsageCost {
    pub fn state(&self) -> &'static str {
        match self {
            Self::Actual(_) => "actual",
            Self::Estimated(_) => "estimated",
            Self::Carried(_) => "carried",
            Self::Unknown(_) => "unknown",
        }
    }
}

impl From<UsageCostActual> for UsageCost {
    fn from(value: UsageCostActual) -> Self {
        Self::Actual(value)
    }
}

impl From<UsageCostEstimated> for UsageCost {
    fn from(value: UsageCostEstimated) -> Self {
        Self::Estimated(value)
    }
}

impl From<Carried> for UsageCost {
    fn from(value: Carried) -> Self {
        Self::Carried(value)
    }
}

impl From<Unknown> for UsageCost {
    fn from(value: Unknown) -> Self {
        Self::Unknown(value)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageEntry {
    pub id: String,
    /// When the turn started: the time that decides an entry's window, and never changes.
    pub at: String,
    /// When the figures were last reported; the turn's start when nothing was.
    pub observed_at: String,
    /// The last event these figures account for. An older reading never replaces a newer.
    pub through_seq: i64,
    pub run_id: String,
    /// The operation: the workflow's step.
    pub workflow_id: String,
    pub step_run_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub node_id: Option<String>,
    pub session_id: String,
    pub agent_id: String,
    pub host_id: String,
    /// The model the session opened on. Absent when the agent did not say, or it was switched since.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// The workspace's repository, or its directory when it names none.
    pub project: String,
    /// The provider account, when the agent's route says whose it is. None does yet.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub account: Option<String>,
    pub tokens: UsageTokens,
    pub cost: UsageCost,
}

impl UsageEntry {
    /// The fields without a default. The others have theirs.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        id: String,
        at: String,
        observed_at: String,
        through_seq: i64,
        run_id: String,
        workflow_id: String,
        step_run_id: String,
        session_id: String,
        agent_id: String,
        host_id: String,
        project: String,
        tokens: UsageTokens,
        cost: UsageCost,
    ) -> Self {
        Self {
            id,
            at,
            observed_at,
            through_seq,
            run_id,
            workflow_id,
            step_run_id,
            node_id: None,
            session_id,
            agent_id,
            host_id,
            model: None,
            project,
            account: None,
            tokens,
            cost,
        }
    }
}

/// One line of the ledger's journal.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageRecord {
    pub revision: i64,
    pub recorded_at: String,
    pub entry: UsageEntry,
}

impl Serialize for UsageRecord {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("v", &1)?;
        map.serialize_entry("revision", &self.revision)?;
        map.serialize_entry("recordedAt", &self.recorded_at)?;
        map.serialize_entry("entry", &self.entry)?;
        map.end()
    }
}

impl UsageRecord {
    pub const V: i64 = 1;
}

/// That all a run had used up to an event of its log is in the ledger, written once it is. Without one the
/// entries of a run may be of a part of its log: recorded while it went on, or cut short by a crash.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageReceipt {
    pub run_id: String,
    /// The last event read of those that entries are made from. Its `id` tells this log from one that replaced it.
    pub seq: i64,
    pub event_id: String,
    /// SHA-256 of the lines of the run's records, in the order of the months: with any other lines it does not hold.
    pub digest: String,
    pub recorded_at: String,
}

impl Serialize for UsageReceipt {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("v", &1)?;
        map.serialize_entry("runId", &self.run_id)?;
        map.serialize_entry("seq", &self.seq)?;
        map.serialize_entry("eventId", &self.event_id)?;
        map.serialize_entry("digest", &self.digest)?;
        map.serialize_entry("recordedAt", &self.recorded_at)?;
        map.end()
    }
}

impl UsageReceipt {
    pub const V: i64 = 1;
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CostsItem {
    pub currency: String,
    pub amount: f64,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageTokensReported {
    /// Cached input included.
    pub input: i64,
    pub cached_input: i64,
    pub cache_write: Option<i64>,
    pub output: i64,
    /// The agent did work these leave out: a lower bound.
    #[serde(default)]
    pub partial: bool,
}

impl Serialize for UsageTokensReported {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("state", "reported")?;
        map.serialize_entry("input", &self.input)?;
        map.serialize_entry("cachedInput", &self.cached_input)?;
        if let Some(value) = &self.cache_write {
            map.serialize_entry("cacheWrite", value)?;
        }
        map.serialize_entry("output", &self.output)?;
        if self.partial {
            map.serialize_entry("partial", &true)?;
        }
        map.end()
    }
}

impl UsageTokensReported {
    pub const STATE: &'static str = "reported";
}

impl UsageTokensReported {
    /// The fields without a default. The others have theirs.
    pub fn new(input: i64, cached_input: i64, output: i64) -> Self {
        Self {
            input,
            cached_input,
            cache_write: None,
            output,
            partial: false,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct UsageCostActual {
    pub costs: Vec<CostsItem>,
}

impl Serialize for UsageCostActual {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("state", "actual")?;
        map.serialize_entry("costs", &self.costs)?;
        map.end()
    }
}

impl UsageCostActual {
    pub const STATE: &'static str = "actual";
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct UsageCostEstimated {
    pub costs: Vec<CostsItem>,
    /// Who worked it out: the agent, or Orrery from token counts and a price list.
    pub method: UsageCostEstimatedMethod,
    /// The price list used. Always there for `price-list`; an agent does not name its own.
    pub pricing: Option<String>,
}

impl Serialize for UsageCostEstimated {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("state", "estimated")?;
        map.serialize_entry("costs", &self.costs)?;
        map.serialize_entry("method", &self.method)?;
        if let Some(value) = &self.pricing {
            map.serialize_entry("pricing", value)?;
        }
        map.end()
    }
}

impl UsageCostEstimated {
    pub const STATE: &'static str = "estimated";
}

impl UsageCostEstimated {
    /// The fields without a default. The others have theirs.
    pub fn new(costs: Vec<CostsItem>, method: UsageCostEstimatedMethod) -> Self {
        Self {
            costs,
            method,
            pricing: None,
        }
    }
}

orrery_schema::string_enum! {
    /// Who worked it out: the agent, or Orrery from token counts and a price list.
    pub enum UsageCostEstimatedMethod {
        Agent = "agent",
        PriceList = "price-list",
    }
}

/// `Count`
pub static COUNT_SCHEMA: Schema = Schema::at(&super::GRAPH, 2484);
/// `Id`
pub static ID_SCHEMA: Schema = Schema::at(&super::GRAPH, 2485);
/// `Costs`
pub static COSTS_SCHEMA: Schema = Schema::at(&super::GRAPH, 2487);
/// `UsageUnknownReasonSchema`
pub static USAGE_UNKNOWN_REASON_SCHEMA: Schema = Schema::at(&super::GRAPH, 2488);
/// `Unknown`
pub static UNKNOWN_SCHEMA: Schema = Schema::at(&super::GRAPH, 2490);
/// `Carried`
pub static CARRIED_SCHEMA: Schema = Schema::at(&super::GRAPH, 2492);
/// `UsageTokensSchema`
pub static USAGE_TOKENS_SCHEMA: Schema = Schema::at(&super::GRAPH, 2496);
/// `UsageCostSchema`
pub static USAGE_COST_SCHEMA: Schema = Schema::at(&super::GRAPH, 2502);
/// `UsageEntrySchema`
pub static USAGE_ENTRY_SCHEMA: Schema = Schema::at(&super::GRAPH, 2506);
/// `UsageRecordSchema`
pub static USAGE_RECORD_SCHEMA: Schema = Schema::at(&super::GRAPH, 2507);
/// `UsageReceiptSchema`
pub static USAGE_RECEIPT_SCHEMA: Schema = Schema::at(&super::GRAPH, 2508);
orrery_schema::parsed!(Unknown, UNKNOWN_SCHEMA);
orrery_schema::parsed!(Carried, CARRIED_SCHEMA);
orrery_schema::parsed!(UsageTokens, USAGE_TOKENS_SCHEMA);
orrery_schema::parsed!(UsageCost, USAGE_COST_SCHEMA);
orrery_schema::parsed!(UsageEntry, USAGE_ENTRY_SCHEMA);
orrery_schema::parsed!(UsageRecord, USAGE_RECORD_SCHEMA);
orrery_schema::parsed!(UsageReceipt, USAGE_RECEIPT_SCHEMA);
