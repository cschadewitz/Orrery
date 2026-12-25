//! Generated from packages/protocol/src/coordinator-relay.ts by rust/schema-export. Do not edit.

use orrery_js::regexp::RegExp;
use orrery_schema::Schema;
use orrery_schema::types;
use serde::Deserialize;
use serde::Deserializer;
use serde::Serialize;
use serde::Serializer;
use serde::ser::SerializeMap;
use serde_json::Value;
use std::sync::LazyLock;

use super::admission_retry::RunsAdmitResult;
use super::errors::ProtocolError;
use super::operator_mutations::OperatorDirectCommand;
use super::operator_reads::OperatorTarget;

pub const COORDINATOR_RELAY_OFFER_METHOD: &str = "coordinator.relay.offer";

pub const COORDINATOR_RELAY_RESULT_METHOD: &str = "coordinator.relay.result";

/// The notification that carries one call down the offering connection.
pub const COORDINATOR_RELAY_CALL: &str = "coordinator.relay.call";

/// The only methods a relay ever carries: the handshake (`hello`, `operator.discover`) and the read
/// methods behind the coordinator's read tools. Both ends hold this list: the coordinator's daemon never
/// sends another, and the app refuses another whatever it is sent. No method that changes anything is
/// here; the relay's credential is read-only on the bundled daemon too.
pub const COORDINATOR_RELAY_METHODS: &[&str] = &[
    "hello",
    "operator.discover",
    "operator.page",
    "operator.artifact",
    "operator.liveSession",
    "operator.continuation",
    "runs.dryRunReport",
];

/// The most relays one principal may have offered at once on a daemon.
pub const COORDINATOR_RELAYS_PER_PRINCIPAL: i64 = 4;

/// The most calls one relay has waiting for a result at once.
pub const COORDINATOR_RELAY_PENDING_MAX: i64 = 16;

/// A relay's id: `app-` and the first twelve hex digits of the bundled daemon's workspace id.
pub static COORDINATOR_RELAY_ID: LazyLock<&RegExp> = LazyLock::new(|| orrery_js::regexp!(r"^app-[0-9a-f]{12}$", ""));

/// The request kind that asks the person, in the app, to start a workflow on this computer. Not a
/// daemon method and not in `COORDINATOR_RELAY_METHODS`: the app never forwards it with the relay's
/// credential, it asks the person and, only if they approve, admits the run with its own.
pub const COORDINATOR_RELAY_START: &str = "coordinator.relay.start";

/// How long the coordinator's daemon waits for a start request's answer: the person decides in that time.
pub const COORDINATOR_RELAY_START_WAIT_MS: i64 = 120_000;

/// How long before the daemon stops waiting a start request expires in the app: what is left is for
/// the admission and its answer, so an approval made in time is never answered after the wait ended.
pub const COORDINATOR_RELAY_START_MARGIN_MS: i64 = 15_000;

/// A coordinator action's id, as the daemon mints it (`act_` and a ULID).
pub static COORDINATOR_ACTION_ID: LazyLock<&RegExp> =
    LazyLock::new(|| orrery_js::regexp!(r"^act_[0-9A-HJKMNP-TV-Z]{26}$", ""));

/// `coordinator.relay.credential` (#1903, on the bundled daemon; a request from the app with its own
/// credential): `{ coordinator }` issues a fresh `coordinator` preset credential for the principal
/// `coordinator-\<coordinator>` (the coordinator daemon's workspace id), labelled as the relay's and
/// ending within `COORDINATOR_RELAY_CREDENTIAL_TTL_MS` (never after the issuer's own); its token is
/// answered once. `{ revoke }` revokes one this method issued, and nothing else. Only an issuer that
/// may grant (`permissions.grant`, `config.write`, `coordinator.use`), with an unrestricted scope,
/// holding every permission the preset grants; never on a `--read-only` daemon.
pub const COORDINATOR_RELAY_CREDENTIAL_METHOD: &str = "coordinator.relay.credential";

/// The longest a relay's credential lives; the app issues a new one before it ends.
pub const COORDINATOR_RELAY_CREDENTIAL_TTL_MS: i64 = 43_200_000;

/// The label a relay's credential carries, and the only kind `{ revoke }` revokes.
pub const COORDINATOR_RELAY_CREDENTIAL_LABEL: &str = "coordinator app relay (#1903)";

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum CoordinatorRelayOfferParams {
    Target(CoordinatorRelayOfferParamsTarget),
    Withdraw(CoordinatorRelayOfferParamsWithdraw),
}

impl<'de> Deserialize<'de> for CoordinatorRelayOfferParams {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        if types::only(&value, &["target", "name"])
            && let Ok(inner) = types::attempt(&value)
        {
            return Ok(Self::Target(inner));
        }
        if types::only(&value, &["withdraw"])
            && let Ok(inner) = types::attempt(&value)
        {
            return Ok(Self::Withdraw(inner));
        }
        Err(types::no_variant("CoordinatorRelayOfferParams"))
    }
}

impl From<CoordinatorRelayOfferParamsTarget> for CoordinatorRelayOfferParams {
    fn from(value: CoordinatorRelayOfferParamsTarget) -> Self {
        Self::Target(value)
    }
}

impl From<CoordinatorRelayOfferParamsWithdraw> for CoordinatorRelayOfferParams {
    fn from(value: CoordinatorRelayOfferParamsWithdraw) -> Self {
        Self::Withdraw(value)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CoordinatorRelayOfferResult {
    /// The relay now offered on this connection, or null after a withdrawal.
    pub relay: Option<CoordinatorRelayOfferResultRelay>,
}

/// A start request: who asks, for which store, and exactly what to start.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CoordinatorRelayStartRequest {
    /// The coordinator workspace, thread and action that ask, recorded on the run (`caller-reported`).
    /// The workspace is the coordinator's daemon's own, which the app checks against the identity it
    /// verified on its connection to that daemon.
    pub coordinator: CoordinatorRelayStartRequestCoordinator,
    /// The store the bundled daemon serves, from its `hello` identity on the app's own connection.
    pub target: OperatorTarget,
    /// The approved call's command, as `start_workflow` took it.
    pub command: OperatorDirectCommand,
    /// After this the app neither asks nor starts: it answers `expired`.
    pub expires_at: String,
}

/// The app's answer to a start request (as the `ok` result of `coordinator.relay.result`). `started`
/// carries the bundled daemon's admission receipt, and `replayed` when the action's key already had
/// one (nothing was asked or started again); `denied` and `expired` started nothing; `refused` started
/// nothing, for the app's reason (`code`, never prose); `unknown` was approved and sent, and its answer
/// lost. An error result is the bundled daemon's refusal of the admission itself.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum CoordinatorRelayStartAnswer {
    Started(CoordinatorRelayStartAnswerStarted),
    Denied(CoordinatorRelayStartAnswerDenied),
    Expired(CoordinatorRelayStartAnswerExpired),
    Refused(CoordinatorRelayStartAnswerRefused),
    Unknown(CoordinatorRelayStartAnswerUnknown),
}

impl<'de> Deserialize<'de> for CoordinatorRelayStartAnswer {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("decision").and_then(Value::as_str) {
            Some("started") => types::read(value).map(Self::Started),
            Some("denied") => types::read(value).map(Self::Denied),
            Some("expired") => types::read(value).map(Self::Expired),
            Some("refused") => types::read(value).map(Self::Refused),
            Some("unknown") => types::read(value).map(Self::Unknown),
            _ => Err(types::unknown_tag("CoordinatorRelayStartAnswer", "decision", &value)),
        }
    }
}

impl CoordinatorRelayStartAnswer {
    pub fn decision(&self) -> &'static str {
        match self {
            Self::Started(_) => "started",
            Self::Denied(_) => "denied",
            Self::Expired(_) => "expired",
            Self::Refused(_) => "refused",
            Self::Unknown(_) => "unknown",
        }
    }
}

impl From<CoordinatorRelayStartAnswerStarted> for CoordinatorRelayStartAnswer {
    fn from(value: CoordinatorRelayStartAnswerStarted) -> Self {
        Self::Started(value)
    }
}

impl From<CoordinatorRelayStartAnswerDenied> for CoordinatorRelayStartAnswer {
    fn from(value: CoordinatorRelayStartAnswerDenied) -> Self {
        Self::Denied(value)
    }
}

impl From<CoordinatorRelayStartAnswerExpired> for CoordinatorRelayStartAnswer {
    fn from(value: CoordinatorRelayStartAnswerExpired) -> Self {
        Self::Expired(value)
    }
}

impl From<CoordinatorRelayStartAnswerRefused> for CoordinatorRelayStartAnswer {
    fn from(value: CoordinatorRelayStartAnswerRefused) -> Self {
        Self::Refused(value)
    }
}

impl From<CoordinatorRelayStartAnswerUnknown> for CoordinatorRelayStartAnswer {
    fn from(value: CoordinatorRelayStartAnswerUnknown) -> Self {
        Self::Unknown(value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum CoordinatorRelayCallParams {
    Other(CoordinatorRelayCallParamsOther),
    CoordinatorRelayStart(CoordinatorRelayCallParamsCoordinatorRelayStart),
}

impl<'de> Deserialize<'de> for CoordinatorRelayCallParams {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("method").and_then(Value::as_str) {
            Some("hello")
            | Some("operator.discover")
            | Some("operator.page")
            | Some("operator.artifact")
            | Some("operator.liveSession")
            | Some("operator.continuation")
            | Some("runs.dryRunReport") => types::read(value).map(Self::Other),
            Some("coordinator.relay.start") => types::read(value).map(Self::CoordinatorRelayStart),
            _ => Err(types::unknown_tag("CoordinatorRelayCallParams", "method", &value)),
        }
    }
}

impl CoordinatorRelayCallParams {
    pub fn method(&self) -> &'static str {
        match self {
            Self::Other(inner) => inner.method.as_str(),
            Self::CoordinatorRelayStart(_) => "coordinator.relay.start",
        }
    }

    pub fn relay(&self) -> &str {
        match self {
            Self::Other(inner) => &inner.relay,
            Self::CoordinatorRelayStart(inner) => &inner.relay,
        }
    }

    pub fn call(&self) -> &str {
        match self {
            Self::Other(inner) => &inner.call,
            Self::CoordinatorRelayStart(inner) => &inner.call,
        }
    }
}

impl From<CoordinatorRelayCallParamsOther> for CoordinatorRelayCallParams {
    fn from(value: CoordinatorRelayCallParamsOther) -> Self {
        Self::Other(value)
    }
}

impl From<CoordinatorRelayCallParamsCoordinatorRelayStart> for CoordinatorRelayCallParams {
    fn from(value: CoordinatorRelayCallParamsCoordinatorRelayStart) -> Self {
        Self::CoordinatorRelayStart(value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum CoordinatorRelayResultParams {
    Ok(CoordinatorRelayResultParamsOk),
    Error(CoordinatorRelayResultParamsError),
}

impl<'de> Deserialize<'de> for CoordinatorRelayResultParams {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("outcome").and_then(Value::as_str) {
            Some("ok") => types::read(value).map(Self::Ok),
            Some("error") => types::read(value).map(Self::Error),
            _ => Err(types::unknown_tag("CoordinatorRelayResultParams", "outcome", &value)),
        }
    }
}

impl CoordinatorRelayResultParams {
    pub fn outcome(&self) -> &'static str {
        match self {
            Self::Ok(_) => "ok",
            Self::Error(_) => "error",
        }
    }

    pub fn relay(&self) -> &str {
        match self {
            Self::Ok(inner) => &inner.relay,
            Self::Error(inner) => &inner.relay,
        }
    }

    pub fn call(&self) -> &str {
        match self {
            Self::Ok(inner) => &inner.call,
            Self::Error(inner) => &inner.call,
        }
    }
}

impl From<CoordinatorRelayResultParamsOk> for CoordinatorRelayResultParams {
    fn from(value: CoordinatorRelayResultParamsOk) -> Self {
        Self::Ok(value)
    }
}

impl From<CoordinatorRelayResultParamsError> for CoordinatorRelayResultParams {
    fn from(value: CoordinatorRelayResultParamsError) -> Self {
        Self::Error(value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CoordinatorRelayResultResult {
    pub accepted: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum CoordinatorRelayCredentialParams {
    Coordinator(CoordinatorRelayCredentialParamsCoordinator),
    Revoke(CoordinatorRelayCredentialParamsRevoke),
}

impl<'de> Deserialize<'de> for CoordinatorRelayCredentialParams {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        if types::only(&value, &["coordinator"])
            && let Ok(inner) = types::attempt(&value)
        {
            return Ok(Self::Coordinator(inner));
        }
        if types::only(&value, &["revoke"])
            && let Ok(inner) = types::attempt(&value)
        {
            return Ok(Self::Revoke(inner));
        }
        Err(types::no_variant("CoordinatorRelayCredentialParams"))
    }
}

impl From<CoordinatorRelayCredentialParamsCoordinator> for CoordinatorRelayCredentialParams {
    fn from(value: CoordinatorRelayCredentialParamsCoordinator) -> Self {
        Self::Coordinator(value)
    }
}

impl From<CoordinatorRelayCredentialParamsRevoke> for CoordinatorRelayCredentialParams {
    fn from(value: CoordinatorRelayCredentialParamsRevoke) -> Self {
        Self::Revoke(value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum CoordinatorRelayCredentialResult {
    Issued(CoordinatorRelayCredentialResultIssued),
    Revoked(CoordinatorRelayCredentialResultRevoked),
}

impl<'de> Deserialize<'de> for CoordinatorRelayCredentialResult {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        if types::only(&value, &["issued"])
            && let Ok(inner) = types::attempt(&value)
        {
            return Ok(Self::Issued(inner));
        }
        if types::only(&value, &["revoked"])
            && let Ok(inner) = types::attempt(&value)
        {
            return Ok(Self::Revoked(inner));
        }
        Err(types::no_variant("CoordinatorRelayCredentialResult"))
    }
}

impl From<CoordinatorRelayCredentialResultIssued> for CoordinatorRelayCredentialResult {
    fn from(value: CoordinatorRelayCredentialResultIssued) -> Self {
        Self::Issued(value)
    }
}

impl From<CoordinatorRelayCredentialResultRevoked> for CoordinatorRelayCredentialResult {
    fn from(value: CoordinatorRelayCredentialResultRevoked) -> Self {
        Self::Revoked(value)
    }
}

/// What the app calls its computer, as the coordinator shows it beside the relay. Plain words only:
/// it reaches the model as a label, so nothing that could read as markup or an instruction's syntax.
pub type CoordinatorRelayName = String;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CoordinatorRelayOfferParamsTarget {
    /// The store the bundled daemon serves, from its `hello` identity on the app's own connection.
    pub target: OperatorTarget,
    /// This computer's name, as the app shows it.
    pub name: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct CoordinatorRelayOfferParamsWithdraw {}

impl Serialize for CoordinatorRelayOfferParamsWithdraw {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("withdraw", &true)?;
        map.end()
    }
}

impl CoordinatorRelayOfferParamsWithdraw {
    pub const WITHDRAW: bool = true;
}

/// The relay now offered on this connection, or null after a withdrawal.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CoordinatorRelayOfferResultRelay {
    /// Its linked-daemon id, as the coordinator's tools name it.
    pub daemon: String,
    /// The principal the relay's credential on the bundled daemon must be issued to.
    pub principal_id: String,
}

/// The coordinator workspace, thread and action that ask, recorded on the run (`caller-reported`).
/// The workspace is the coordinator's daemon's own, which the app checks against the identity it
/// verified on its connection to that daemon.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CoordinatorRelayStartRequestCoordinator {
    pub workspace_id: String,
    pub thread_id: String,
    pub action_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct CoordinatorRelayStartAnswerStarted {
    pub replayed: bool,
    pub admission: RunsAdmitResult,
}

impl Serialize for CoordinatorRelayStartAnswerStarted {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("decision", "started")?;
        map.serialize_entry("replayed", &self.replayed)?;
        map.serialize_entry("admission", &self.admission)?;
        map.end()
    }
}

impl CoordinatorRelayStartAnswerStarted {
    pub const DECISION: &'static str = "started";
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct CoordinatorRelayStartAnswerDenied {}

impl Serialize for CoordinatorRelayStartAnswerDenied {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("decision", "denied")?;
        map.end()
    }
}

impl CoordinatorRelayStartAnswerDenied {
    pub const DECISION: &'static str = "denied";
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct CoordinatorRelayStartAnswerExpired {}

impl Serialize for CoordinatorRelayStartAnswerExpired {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("decision", "expired")?;
        map.end()
    }
}

impl CoordinatorRelayStartAnswerExpired {
    pub const DECISION: &'static str = "expired";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct CoordinatorRelayStartAnswerRefused {
    pub code: String,
}

impl Serialize for CoordinatorRelayStartAnswerRefused {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("decision", "refused")?;
        map.serialize_entry("code", &self.code)?;
        map.end()
    }
}

impl CoordinatorRelayStartAnswerRefused {
    pub const DECISION: &'static str = "refused";
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct CoordinatorRelayStartAnswerUnknown {}

impl Serialize for CoordinatorRelayStartAnswerUnknown {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("decision", "unknown")?;
        map.end()
    }
}

impl CoordinatorRelayStartAnswerUnknown {
    pub const DECISION: &'static str = "unknown";
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CoordinatorRelayCallParamsOther {
    pub relay: String,
    pub call: String,
    pub method: CoordinatorRelayCallParamsOtherMethod,
    pub params: Value,
}

orrery_schema::string_enum! {
    pub enum CoordinatorRelayCallParamsOtherMethod {
        Hello = "hello",
        OperatorDiscover = "operator.discover",
        OperatorPage = "operator.page",
        OperatorArtifact = "operator.artifact",
        OperatorLiveSession = "operator.liveSession",
        OperatorContinuation = "operator.continuation",
        RunsDryRunReport = "runs.dryRunReport",
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct CoordinatorRelayCallParamsCoordinatorRelayStart {
    pub relay: String,
    pub call: String,
    pub params: CoordinatorRelayStartRequest,
}

impl Serialize for CoordinatorRelayCallParamsCoordinatorRelayStart {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("relay", &self.relay)?;
        map.serialize_entry("call", &self.call)?;
        map.serialize_entry("method", "coordinator.relay.start")?;
        map.serialize_entry("params", &self.params)?;
        map.end()
    }
}

impl CoordinatorRelayCallParamsCoordinatorRelayStart {
    pub const METHOD: &'static str = "coordinator.relay.start";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct CoordinatorRelayResultParamsOk {
    pub relay: String,
    pub call: String,
    pub result: Value,
}

impl Serialize for CoordinatorRelayResultParamsOk {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("relay", &self.relay)?;
        map.serialize_entry("call", &self.call)?;
        map.serialize_entry("outcome", "ok")?;
        map.serialize_entry("result", &self.result)?;
        map.end()
    }
}

impl CoordinatorRelayResultParamsOk {
    pub const OUTCOME: &'static str = "ok";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct CoordinatorRelayResultParamsError {
    pub relay: String,
    pub call: String,
    pub error: ProtocolError,
}

impl Serialize for CoordinatorRelayResultParamsError {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("relay", &self.relay)?;
        map.serialize_entry("call", &self.call)?;
        map.serialize_entry("outcome", "error")?;
        map.serialize_entry("error", &self.error)?;
        map.end()
    }
}

impl CoordinatorRelayResultParamsError {
    pub const OUTCOME: &'static str = "error";
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CoordinatorRelayCredentialParamsCoordinator {
    pub coordinator: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CoordinatorRelayCredentialParamsRevoke {
    pub revoke: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CoordinatorRelayCredentialResultIssued {
    pub issued: CoordinatorRelayCredentialResultIssuedIssued,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CoordinatorRelayCredentialResultIssuedIssued {
    pub token: String,
    pub credential_id: String,
    pub principal_id: String,
    pub expires_at: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CoordinatorRelayCredentialResultRevoked {
    pub revoked: bool,
}

/// `CoordinatorRelayNameSchema`
pub static COORDINATOR_RELAY_NAME_SCHEMA: Schema = Schema::at(&super::GRAPH, 772);
/// `CoordinatorRelayOfferParamsSchema`
pub static COORDINATOR_RELAY_OFFER_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 775);
/// `CoordinatorRelayOfferResultSchema`
pub static COORDINATOR_RELAY_OFFER_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 779);
/// `CoordinatorRelayStartRequestSchema`
pub static COORDINATOR_RELAY_START_REQUEST_SCHEMA: Schema = Schema::at(&super::GRAPH, 782);
/// `CoordinatorRelayStartAnswerSchema`
pub static COORDINATOR_RELAY_START_ANSWER_SCHEMA: Schema = Schema::at(&super::GRAPH, 794);
/// `CoordinatorRelayCallParamsSchema`
pub static COORDINATOR_RELAY_CALL_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 799);
/// `CoordinatorRelayResultParamsSchema`
pub static COORDINATOR_RELAY_RESULT_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 804);
/// `CoordinatorRelayResultResultSchema`
pub static COORDINATOR_RELAY_RESULT_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 805);
/// `CoordinatorRelayCredentialParamsSchema`
pub static COORDINATOR_RELAY_CREDENTIAL_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 808);
/// `CoordinatorRelayCredentialResultSchema`
pub static COORDINATOR_RELAY_CREDENTIAL_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 812);
orrery_schema::parsed!(CoordinatorRelayOfferParams, COORDINATOR_RELAY_OFFER_PARAMS_SCHEMA);
orrery_schema::parsed!(CoordinatorRelayOfferResult, COORDINATOR_RELAY_OFFER_RESULT_SCHEMA);
orrery_schema::parsed!(CoordinatorRelayStartRequest, COORDINATOR_RELAY_START_REQUEST_SCHEMA);
orrery_schema::parsed!(CoordinatorRelayStartAnswer, COORDINATOR_RELAY_START_ANSWER_SCHEMA);
orrery_schema::parsed!(CoordinatorRelayCallParams, COORDINATOR_RELAY_CALL_PARAMS_SCHEMA);
orrery_schema::parsed!(CoordinatorRelayResultParams, COORDINATOR_RELAY_RESULT_PARAMS_SCHEMA);
orrery_schema::parsed!(CoordinatorRelayResultResult, COORDINATOR_RELAY_RESULT_RESULT_SCHEMA);
orrery_schema::parsed!(
    CoordinatorRelayCredentialParams,
    COORDINATOR_RELAY_CREDENTIAL_PARAMS_SCHEMA
);
orrery_schema::parsed!(
    CoordinatorRelayCredentialResult,
    COORDINATOR_RELAY_CREDENTIAL_RESULT_SCHEMA
);
