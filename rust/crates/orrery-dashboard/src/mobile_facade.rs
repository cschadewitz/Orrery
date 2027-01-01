//! The mobile read facade (#472, protocol 2.121; experimental flag `mobile-companion`): the daemon's
//! side of `mobile.session`, `mobile.runs`, `mobile.run`, `mobile.attention` and `mobile.artifact`
//! (orrery-protocol's mobile.rs is the contract a phone reads them through). As of protocol 2.122 it
//! also admits `mobile.watch` (the feed itself is mobile_watch.rs) and `mobile.renew` (the renewal
//! itself is devices_model.rs), and limits how often one enrollment may ask.
//!
//! It is a facade, not a proxy. Nothing here forwards a desktop method to a phone. Each packet is
//! built field by field from a narrow source row, so a field this file does not copy cannot leave,
//! and the finished packet is then validated with the contract's own schema, which drops anything the
//! contract does not name. What a phone is never sent: launch variables, prompts, configuration,
//! agent output, tool arguments, paths, host names, a gate's question, options or answer, work item
//! and request titles, and error text. A run's title is its workflow id; an attention item's summary
//! is one fixed sentence per source.
//!
//! The rules, in the order a call meets them:
//!
//! 1. **Who is asking** is the device the transport verified, re-read now ([`MobileReadAuthority`]):
//!    its credential must be live and still hold `mobile.read`, and its enrollment must be on record,
//!    not revoked, and name that credential. This comes before the parameters are read.
//! 2. **How often it may ask** is a token bucket per enrollment ([`MobileRateLimiter`]): 120 reads a
//!    minute, 20 of them artifact reads, and a few renewals. Past one, the call answers
//!    `MOBILE_RATE_LIMITED` before its parameters are read or anything is looked up.
//! 3. **What it may see** is its credential's `ResourceScope`, by the same root rule every other
//!    check uses (`RunAccess::allows`, to read). A run outside the scope, and an artifact of another
//!    run, answer exactly as one that does not exist.
//! 4. **Authority is rechecked after each await**, the way the configuration methods recheck theirs:
//!    a credential revoked, an enrollment revoked or a scope or policy changed while a read was in
//!    progress refuses the whole reply.
//! 5. **Artifact bodies need a grant.** A media type on the allowlist is a format, not a disclosure
//!    decision. Body text leaves only for an enrollment whose owner set
//!    `artifactBodies: "allowlisted"` with `devices.setPolicy`; every other device gets artifact
//!    metadata (ids, media type, revision) and a body state, never text, and is not offered the
//!    `artifact` capability.
//! 6. **A failure is a fixed code** ([`MobileErrorCode`]), one fixed message and `{ retryable }`.
//!    Whatever went wrong inside is replaced, never forwarded.
//!
//! Where the rows come from is a seam ([`MobileProjectionSource`]), registered per packet kind. Today
//! the operator read model's bounded event projections, the `inputs.list` model and the shared
//! artifact reader stand behind it ([`operator_mobile_source`]); another source of attention items (a
//! coordinator's question, a peer's mention) is one more entry in `attention` with its own `source`
//! name, and no wire change.

#[cfg(test)]
#[path = "mobile_facade_test.rs"]
mod tests;

use std::cell::RefCell;
use std::cmp::Ordering;
use std::collections::HashMap;
use std::rc::Rc;

use async_trait::async_trait;
use futures_util::TryStreamExt as _;
use hmac::{Hmac, KeyInit as _, Mac as _};
use indexmap::IndexMap;
use orrery_auth::artifact_projection::{ArtifactRead, MobileArtifactBody, MobileWithheld, mobile_artifact_body};
use orrery_auth::credentials::CredentialStore;
use orrery_auth::devices::{ArtifactBodies, DeviceMode, DevicePolicyRecord, DeviceRegistry};
use orrery_auth::principal::{DeviceAudience, DeviceBinding, Grant, MobilePermission, RunScope, holds_mobile};
use orrery_auth::resources::RunAccessKind;
use orrery_auth::{Authorizer, Principal, RunListScope};
use orrery_base::{Clock, ErrorCode, Json, JsonObject, LocalBoxFuture, OrreryError, Result, json, system_clock};
use orrery_js::json::{self as js_json, stringify, to_value};
use orrery_js::number::MAX_SAFE_INTEGER;
use orrery_js::{buffer, date, string};
use orrery_protocol::artifacts::is_text_media_type;
use orrery_protocol::mobile::*;
use orrery_protocol::mobile_files::{
    MOBILE_FILE_BODIES_CAPABILITY, MOBILE_FILE_PIECES_PER_MINUTE, MOBILE_FILES_CAPABILITY,
};
use orrery_protocol::{
    ARTIFACT_TEXT_LIMIT_BYTES, ArtifactOmittedReason, ArtifactsGetResult, DisplayStatus, HelloResultIdentity,
    InputKind, InputsListParams, InputsListResult, LiveInputViewState, OpenInputView, OpenInputViewPhoneGate,
    OperatorCollection, OperatorPageParams, OperatorRow, OperatorTarget, PROTOCOL_VERSION, ProtocolFault,
    ProtocolOnlyErrorCode, ProtocolVersion, wire_error,
};
use orrery_reads::operator_read_model::{ArtifactReads, OpenCollection};
use orrery_reads::run_detail::{RunDetailIndex, RunHead, run_detail_index, run_head};
use orrery_reads::{ListScope, ReadModel};
use orrery_schema::Parse;
use orrery_store::EventStore;
use serde::Serialize;
use sha2::{Digest as _, Sha256};
use subtle::ConstantTimeEq as _;

use crate::mobile_files::MobileFileLists;

// ------------------------------------------------------------------ refusals

/// The one error a mobile read answers with for `code`: fixed words and `{ retryable }`.
pub fn mobile_error(code: MobileErrorCode) -> OrreryError {
    let message = code.message();
    let details = || -> JsonObject {
        [("retryable".to_owned(), json!(code.retryable()))]
            .into_iter()
            .collect()
    };
    match code {
        // Exactly what the transport and the guard say, so the three cannot be told apart.
        MobileErrorCode::AuthRequired => ProtocolFault::new(ProtocolOnlyErrorCode::AuthRequired, message).into(),
        MobileErrorCode::AuthInvalid => ProtocolFault::new(ProtocolOnlyErrorCode::AuthInvalid, message).into(),
        MobileErrorCode::AuthForbidden => ProtocolFault::new(ProtocolOnlyErrorCode::AuthForbidden, message).into(),
        MobileErrorCode::ProtocolMessage => ProtocolFault::new(ProtocolOnlyErrorCode::ProtocolMessage, message)
            .with_details(details())
            .into(),
        MobileErrorCode::RunNotFound => OrreryError::new(ErrorCode::RunNotFound, message).with_details(details()),
        MobileErrorCode::ArtifactMissing => {
            OrreryError::new(ErrorCode::ArtifactMissing, message).with_details(details())
        }
        MobileErrorCode::MobileUnavailable => {
            OrreryError::new(ErrorCode::MobileUnavailable, message).with_details(details())
        }
        MobileErrorCode::MobileRateLimited => {
            OrreryError::new(ErrorCode::MobileRateLimited, message).with_details(details())
        }
    }
}

/// Replace whatever was thrown by the fixed error for its code. A code the contract does not list
/// becomes `MOBILE_UNAVAILABLE`, so a store error, a path in a message or an agent's words in an
/// error can never reach a phone through a failure.
pub fn sanitize_mobile_error(error: &OrreryError) -> OrreryError {
    let code = MobileErrorCode::parse(&wire_error(error).code);
    mobile_error(code.unwrap_or(MobileErrorCode::MobileUnavailable))
}

// ------------------------------------------------------------------ how often

/// What an enrollment's calls are counted against.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum MobileBucket {
    Reads,
    Artifacts,
    Pieces,
    Renewals,
    Prepares,
    Commands,
}

impl MobileBucket {
    /// `MOBILE_RATE_LIMITS`: that many calls at once, refilled evenly over a minute.
    pub fn limit(self) -> i64 {
        match self {
            MobileBucket::Reads => MOBILE_READS_PER_MINUTE,
            MobileBucket::Artifacts => MOBILE_ARTIFACT_READS_PER_MINUTE,
            MobileBucket::Pieces => MOBILE_FILE_PIECES_PER_MINUTE,
            MobileBucket::Renewals => MOBILE_RENEWALS_PER_MINUTE,
            MobileBucket::Prepares => MOBILE_COMMAND_PREPARES_PER_MINUTE,
            MobileBucket::Commands => MOBILE_COMMANDS_PER_MINUTE,
        }
    }
}

/// Above this many tracked enrollments, the ones whose buckets have refilled are forgotten.
const RATE_LIMIT_PRUNE_AT: usize = 1024;

/// Token buckets keyed by enrollment, in memory. A restart forgets them, which only ever gives a
/// device a fresh allowance. Keyed by enrollment and not by credential, so renewing a credential does
/// not refill anything, and reached only after the caller is a verified, enrolled device, so the map
/// cannot be grown by anyone who is not one.
pub struct MobileRateLimiter {
    /// Bucket sizes other than [`MobileBucket::limit`], for a test.
    limits: HashMap<MobileBucket, i64>,
    clock: Rc<dyn Clock>,
    held: RefCell<IndexMap<String, HashMap<MobileBucket, Level>>>,
}

#[derive(Clone, Copy, Debug)]
struct Level {
    tokens: f64,
    at: i64,
}

impl MobileRateLimiter {
    pub fn new(limits: HashMap<MobileBucket, i64>, clock: Rc<dyn Clock>) -> Self {
        MobileRateLimiter {
            limits,
            clock,
            held: RefCell::default(),
        }
    }

    /// Spend one token from each of `buckets`, or none of them. False: the call is over a limit.
    pub fn take(&self, enrollment_id: &str, buckets: &[MobileBucket]) -> bool {
        let at = self.clock.now();
        let mut held = self.held.borrow_mut();
        let mut mine = held.get(enrollment_id).cloned().unwrap_or_default();
        let levels: Vec<f64> = buckets.iter().map(|bucket| self.level(&mine, *bucket, at)).collect();
        if levels.iter().any(|tokens| *tokens < 1.0) {
            return false;
        }
        for (bucket, tokens) in buckets.iter().zip(levels) {
            let tokens = tokens - 1.0;
            mine.insert(*bucket, Level { tokens, at });
        }
        if !held.contains_key(enrollment_id) && held.len() >= RATE_LIMIT_PRUNE_AT {
            held.retain(|_, mine| {
                mine.keys()
                    .any(|bucket| self.level(mine, *bucket, at) < self.size(*bucket))
            });
        }
        held.insert(enrollment_id.to_owned(), mine);
        true
    }

    fn size(&self, bucket: MobileBucket) -> f64 {
        self.limits.get(&bucket).copied().unwrap_or(bucket.limit()) as f64
    }

    fn level(&self, mine: &HashMap<MobileBucket, Level>, bucket: MobileBucket, at: i64) -> f64 {
        let size = self.size(bucket);
        let Some(last) = mine.get(&bucket) else { return size };
        // A clock that went back refills nothing; it never takes tokens away either.
        size.min(last.tokens + ((at - last.at).max(0) as f64 * size) / 60_000.0)
    }
}

// ------------------------------------------------------------------ who is asking

/// The device behind a call, as the credential store and the registry have it right now.
#[derive(Clone, Debug, PartialEq)]
pub struct MobileViewer {
    /// The device principal: its human principal's id, and the credential's own resource scope.
    pub principal: Principal,
    pub enrollment_id: String,
    pub policy_revision: String,
    /// The enrollment's artifact body grant (`DevicePolicy.artifactBodies`). Only `Allowlisted`, set
    /// by the owner, lets body text of an allowlisted media type leave for this device. Absent is
    /// `None`: metadata only.
    pub artifact_bodies: Option<ArtifactBodies>,
    pub credential_expires_at: String,
    /// When the registry last recorded this device as seen.
    pub last_seen_at: Option<String>,
    /// The enrollment's policy as the owner set it. Absent: read-only.
    pub policy: Option<DevicePolicyRecord>,
    /// The enrolled confirmation key (protocol 2.124), when the device registered one.
    pub confirm_key: Option<String>,
}

#[async_trait(?Send)]
pub trait MobileReadAuthority {
    /// The caller as it is now. Gives the `AUTH_*` refusal when it may no longer read.
    fn current(&self) -> Result<MobileViewer>;

    /// Record that the device was just seen. Throttled, and never a reason to fail a read.
    async fn seen(&self, _viewer: &MobileViewer) {}
}

pub struct MobileDeviceAuthorityOptions {
    pub credentials: Rc<CredentialStore>,
    pub registry: Rc<DeviceRegistry>,
    pub clock: Rc<dyn Clock>,
    /// The least time between two `last_seen_at` writes for one enrollment. Default one minute.
    pub seen_interval_ms: i64,
}

impl MobileDeviceAuthorityOptions {
    pub fn new(credentials: Rc<CredentialStore>, registry: Rc<DeviceRegistry>) -> Self {
        MobileDeviceAuthorityOptions {
            credentials,
            registry,
            clock: system_clock(),
            seen_interval_ms: MOBILE_SEEN_INTERVAL_MS,
        }
    }
}

/// How often, at most, a read rewrites the registry to move a device's `last_seen_at`.
pub const MOBILE_SEEN_INTERVAL_MS: i64 = 60_000;

/// The authority of device credentials, from the two files that hold it. [`bound`] takes the
/// principal the transport verified for one call and answers who that is each time it is asked,
/// re-reading both files, so every recheck sees a revocation made a moment ago.
///
/// [`bound`]: MobileDeviceAuthority::bound
#[derive(Clone)]
pub struct MobileDeviceAuthority(Rc<DeviceAuthority>);

struct DeviceAuthority {
    options: MobileDeviceAuthorityOptions,
    /// Enrollments with a `last_seen_at` write in flight, and when each was last written here.
    written: RefCell<HashMap<String, i64>>,
}

/// One call's caller, as the transport verified it.
struct BoundDevice {
    authority: Rc<DeviceAuthority>,
    bound: Option<Principal>,
}

pub fn mobile_device_authority(options: MobileDeviceAuthorityOptions) -> MobileDeviceAuthority {
    MobileDeviceAuthority(Rc::new(DeviceAuthority {
        options,
        written: RefCell::default(),
    }))
}

impl MobileDeviceAuthority {
    /// `mobileDeviceAuthority(...).for(bound)`.
    pub fn bound(&self, bound: Option<Principal>) -> Rc<dyn MobileReadAuthority> {
        let authority = self.0.clone();
        Rc::new(BoundDevice { authority, bound })
    }
}

#[async_trait(?Send)]
impl MobileReadAuthority for BoundDevice {
    fn current(&self) -> Result<MobileViewer> {
        self.authority.current(self.bound.as_ref())
    }

    async fn seen(&self, viewer: &MobileViewer) {
        // The write goes on when the read that caused it is dropped.
        let (authority, viewer) = (self.authority.clone(), viewer.clone());
        orrery_base::finish(async move { authority.seen(&viewer).await }).await;
    }
}

impl DeviceAuthority {
    fn current(&self, bound: Option<&Principal>) -> Result<MobileViewer> {
        let refused = |code| Err(mobile_error(code));
        let Some(bound) = bound else {
            return refused(MobileErrorCode::AuthRequired);
        };
        let Some(credential_id) = bound.credential_id.as_ref().filter(|id| !id.is_empty()) else {
            return refused(MobileErrorCode::AuthRequired);
        };
        let Ok(principal) = self.options.credentials.current(credential_id) else {
            return refused(MobileErrorCode::AuthInvalid);
        };
        let Some(DeviceBinding {
            enrollment_id,
            audience: DeviceAudience::Mobile,
        }) = principal.device.clone()
        else {
            return refused(MobileErrorCode::AuthForbidden);
        };
        if principal.id != bound.id
            || bound.device.as_ref().map(|device| &device.enrollment_id) != Some(&enrollment_id)
            || !holds_mobile(&principal, MobilePermission::Read)
        {
            return refused(MobileErrorCode::AuthForbidden);
        }
        let devices = self.options.registry.read()?.devices;
        // The credential is the authority, and the enrollment must agree with it: a credential no
        // enrollment names (or one a revoked or re-keyed enrollment used to name) reads nothing.
        let record = devices.into_iter().find(|device| device.enrollment_id == enrollment_id);
        let Some(record) = record.filter(|record| {
            !revoked(&record.revoked_at) && record.credential_id == *credential_id && record.principal == principal.id
        }) else {
            return refused(MobileErrorCode::AuthForbidden);
        };
        let expires_at = date::parse(principal.expires_at.as_ref().unwrap_or(&record.expires_at));
        let Some(expires_at) = expires_at.filter(|at| *at > self.options.clock.now()) else {
            return refused(MobileErrorCode::AuthInvalid);
        };
        Ok(MobileViewer {
            principal,
            enrollment_id,
            policy_revision: record.policy_revision,
            artifact_bodies: Some(record.policy.artifact_bodies.unwrap_or(ArtifactBodies::None)),
            credential_expires_at: date::to_iso_string(expires_at),
            last_seen_at: record.last_seen_at,
            policy: Some(record.policy),
            confirm_key: record.confirm_key,
        })
    }

    async fn seen(&self, viewer: &MobileViewer) {
        let at = self.options.clock.now();
        let written = self.written.borrow().get(&viewer.enrollment_id).copied();
        let recorded = viewer.last_seen_at.as_deref().and_then(date::parse);
        let last = written.unwrap_or(0).max(recorded.unwrap_or(0));
        if at - last < self.options.seen_interval_ms {
            return;
        }
        self.written.borrow_mut().insert(viewer.enrollment_id.clone(), at);
        // A registry that cannot be written is the owner's to hear about, not the phone's.
        let _ = self
            .options
            .registry
            .transaction(async |draft| {
                let device = draft
                    .devices
                    .iter_mut()
                    .find(|device| device.enrollment_id == viewer.enrollment_id);
                // Only a live enrollment is seen: a write here must never touch a revoked record.
                if let Some(device) = device
                    && !revoked(&device.revoked_at)
                    && Some(&device.credential_id) == viewer.principal.credential_id.as_ref()
                {
                    device.last_seen_at = Some(date::to_iso_string(at));
                }
                Ok(())
            })
            .await;
    }
}

fn revoked(at: &Option<String>) -> bool {
    at.as_ref().is_some_and(|at| !at.is_empty())
}

// ------------------------------------------------------------------ the seam

/// A run as a source lists it. `status` is held to the eight display statuses by the facade.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MobileSourceRun {
    pub run_id: String,
    pub workflow_id: String,
    pub status: String,
    pub created_at: String,
    /// Set on a run another run started: a child's failure is its parent's to report.
    pub parent_run_id: Option<String>,
}

impl MobileSourceRun {
    /// A row of the operator read model's `runs` collection, or `None` for a row that does not name a
    /// run whole. Named fields only: the operator row's request, work item and configuration links stay.
    pub fn of_operator_row(row: &OperatorRow) -> Option<Self> {
        let named = |text: &Option<String>| text.clone().filter(|text| !text.is_empty());
        if row.kind != "run" {
            return None;
        }
        Some(MobileSourceRun {
            run_id: named(&row.run_id)?,
            workflow_id: named(&row.workflow_id)?,
            status: named(&row.status)?,
            created_at: named(&row.at)?,
            parent_run_id: named(&row.parent_run_id),
        })
    }
}

#[async_trait(?Send)]
pub trait MobileRunsProjection {
    /// Every run `principal` may see, or the one named. Order does not matter.
    async fn list(&self, principal: &Principal, run_id: Option<&str>) -> Result<Vec<MobileSourceRun>>;
    /// A run's last event, as its position and time.
    async fn head(&self, run_id: &str) -> Result<Option<RunHead>>;
    /// A run's steps and artifact references, at most `limit` of each.
    async fn detail(&self, run_id: &str, limit: usize) -> Result<Option<RunDetailIndex>>;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SourceLifetime {
    Durable,
    Live,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SourceState {
    Pending,
    Answered,
    Expired,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SourceOwner {
    Available,
    Unavailable,
    Unknown,
}

/// One thing waiting on a person, as a source reports it. The facade writes the summary.
#[derive(Clone, Debug, PartialEq)]
pub struct MobileSourceAttention {
    /// An open name. One the contract does not know is sent as a generic row.
    pub source: String,
    pub run_id: String,
    pub step_run_id: Option<String>,
    pub request_id: Option<String>,
    pub lifetime: SourceLifetime,
    pub state: SourceState,
    pub owner: SourceOwner,
    pub opened_at: String,
    /// What the decision is about. Absent: evidence is `omitted`.
    pub artifact_ids: Option<Vec<String>>,
    /// A gate verified as a phone gate (protocol 2.172). The facade sends it only to a device that
    /// may answer it ([`MobileFacadeOptions::phone_gates`]).
    pub phone_gate: Option<MobilePhoneGate>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct MobileAttention {
    pub items: Vec<MobileSourceAttention>,
    pub waiting: i64,
}

#[async_trait(?Send)]
pub trait MobileAttentionProjection {
    /// What waits on a person within `principal`'s scope, in the order it should be worked through,
    /// and how many of those count toward the daemon's one `waiting` number.
    async fn read(&self, principal: &Principal) -> Result<MobileAttention>;
}

#[async_trait(?Send)]
pub trait MobileArtifactProjection {
    /// The run an artifact belongs to.
    async fn run(&self, artifact_id: &str) -> Result<Option<String>>;
    /// The shared artifact read, protected values already replaced. `None`: no such artifact.
    async fn read(&self, run_id: &str, artifact_id: &str, max_bytes: i64) -> Result<Option<ArtifactsGetResult>>;
}

/// Where the facade's rows come from, per packet kind (seam 1 of the design). A source reports narrow
/// rows; the facade alone decides what of them is sent, to whom, and in which shape.
#[derive(Clone)]
pub struct MobileProjectionSource {
    pub runs: Rc<dyn MobileRunsProjection>,
    /// Every source of attention items, in the order their items are listed.
    pub attention: Vec<Rc<dyn MobileAttentionProjection>>,
    /// Absent: the daemon serves no artifact text, and says so in `session.capabilities`.
    pub artifact: Option<Rc<dyn MobileArtifactProjection>>,
}

/// Whether a principal may read a run: to read, never to act, so a run that borrows its readers is
/// visible, and nothing more.
#[async_trait(?Send)]
pub trait MobileRunAccess {
    async fn allows_run(&self, principal: &Principal, run_id: &str) -> Result<bool>;
}

#[async_trait(?Send)]
impl MobileRunAccess for Authorizer {
    async fn allows_run(&self, principal: &Principal, run_id: &str) -> Result<bool> {
        self.runs.allows(principal, run_id, RunAccessKind::Read).await
    }
}

/// The `inputs.list` model, filtered through `scope` before any run is read. Each listed row is one the
/// device may read. A durable gate's phone-gate marker (#476, 2.172) is read from the definition its run
/// pinned; the facade and the answer handler decide whether this device may use it.
#[async_trait(?Send)]
pub trait MobileInputs {
    async fn inputs(&self, scope: ListScope) -> Result<InputsListResult>;
}

#[async_trait(?Send)]
impl MobileInputs for ReadModel {
    async fn inputs(&self, scope: ListScope) -> Result<InputsListResult> {
        let mut result = self.inputs_list(&InputsListParams::default(), Some(&scope)).await?;
        for input in &mut result.inputs {
            input.phone_gate = self.input_phone_gate(input).await;
        }
        Ok(result)
    }
}

pub struct OperatorMobileSourceOptions {
    pub target: OperatorTarget,
    /// The operator read model's `runs` collection, opened for what a principal may read. It needs the
    /// lease store for a true status: a run whose lease has lapsed is `stale`, whatever its log says.
    pub runs: OpenCollection,
    pub events: Rc<dyn EventStore>,
    pub access: Rc<dyn MobileRunAccess>,
    pub inputs: Rc<dyn MobileInputs>,
    /// The shared artifact reader, which fails with `ARTIFACT_MISSING` for an artifact that does not exist.
    pub artifacts: Option<Rc<dyn ArtifactReads>>,
}

/// The source the daemon registers today: the operator read model's run projection and bounded event
/// folds, the `inputs.list` model for what waits and for the one `waiting` count, failed root runs as
/// `failure` items, and the shared artifact reader.
pub fn operator_mobile_source(options: OperatorMobileSourceOptions) -> MobileProjectionSource {
    let OperatorMobileSourceOptions {
        target,
        runs,
        events,
        access,
        inputs,
        artifacts,
    } = options;
    let runs: Rc<dyn MobileRunsProjection> = Rc::new(OperatorProjection { target, runs, events });
    MobileProjectionSource {
        attention: vec![
            Rc::new(WaitingInputs { access, inputs }),
            Rc::new(FailedRuns(runs.clone())),
        ],
        runs,
        artifact: artifacts.map(|artifacts| Rc::new(SharedArtifacts(artifacts)) as Rc<dyn MobileArtifactProjection>),
    }
}

struct OperatorProjection {
    target: OperatorTarget,
    runs: OpenCollection,
    events: Rc<dyn EventStore>,
}

#[async_trait(?Send)]
impl MobileRunsProjection for OperatorProjection {
    async fn list(&self, principal: &Principal, run_id: Option<&str>) -> Result<Vec<MobileSourceRun>> {
        let params = OperatorPageParams {
            target: self.target.clone(),
            collection: OperatorCollection::Runs,
            run_id: run_id.map(str::to_owned),
            workflow_id: None,
            workflow_version: None,
            step_run_id: None,
            request_id: None,
            status: None,
            plan_id: None,
            item_id: None,
            cursor: None,
            limit: MOBILE_MAX_PAGE_SIZE,
        };
        let snapshot = (self.runs)(params, principal.clone()).await?;
        let runs = snapshot
            .rows
            .try_filter_map(async |row| Ok(MobileSourceRun::of_operator_row(&row)));
        runs.try_collect().await
    }

    async fn head(&self, run_id: &str) -> Result<Option<RunHead>> {
        run_head(&*self.events, run_id).await
    }

    async fn detail(&self, run_id: &str, limit: usize) -> Result<Option<RunDetailIndex>> {
        run_detail_index(&*self.events, run_id, limit).await
    }
}

struct WaitingInputs {
    access: Rc<dyn MobileRunAccess>,
    inputs: Rc<dyn MobileInputs>,
}

/// The runs one device may read, as a list's scope.
struct DeviceListScope {
    access: Rc<dyn MobileRunAccess>,
    principal: Principal,
}

#[async_trait(?Send)]
impl RunListScope for DeviceListScope {
    async fn visible(&self, run_id: &str) -> Result<bool> {
        self.access.allows_run(&self.principal, run_id).await
    }

    async fn artifacts_visible(&self, run_id: &str) -> Result<bool> {
        self.visible(run_id).await
    }

    fn set_applied(&self) {}
}

#[async_trait(?Send)]
impl MobileAttentionProjection for WaitingInputs {
    async fn read(&self, principal: &Principal) -> Result<MobileAttention> {
        let scope = DeviceListScope {
            access: self.access.clone(),
            principal: principal.clone(),
        };
        let result = self.inputs.inputs(Rc::new(scope)).await?;
        Ok(MobileAttention {
            items: result.inputs.into_iter().map(waiting_input).collect(),
            waiting: result.waiting,
        })
    }
}

/// The marker of `inputs.list` in the phone's contract.
pub(crate) fn mobile_phone_gate(marker: OpenInputViewPhoneGate) -> MobilePhoneGate {
    MobilePhoneGate {
        shape: marker.shape,
        workflow_id: marker.workflow_id,
        step_name: marker.step_name,
        continue_option_id: marker.continue_option_id,
        stop_option_id: marker.stop_option_id,
    }
}

fn waiting_input(input: OpenInputView) -> MobileSourceAttention {
    let live = input.live.as_ref().map(|live| live.state);
    // A gate's evidence is what its step had in hand. A live ask's is on the desktop.
    let evident = input.kind == InputKind::Decision && live.is_none();
    MobileSourceAttention {
        // A workflow gate and a permission ask are the two the contract knows. An agent's question is
        // sent under its own name, which a phone shows as "open on desktop".
        source: match input.kind {
            InputKind::Decision => "gate".to_owned(),
            kind => kind.as_str().to_owned(),
        },
        run_id: input.run_id,
        step_run_id: Some(input.step_run_id),
        request_id: Some(input.id),
        lifetime: match live {
            Some(_) => SourceLifetime::Live,
            None => SourceLifetime::Durable,
        },
        state: match live {
            Some(LiveInputViewState::Expired) => SourceState::Expired,
            _ => SourceState::Pending,
        },
        owner: match live {
            None | Some(LiveInputViewState::Pending | LiveInputViewState::Accepting) => SourceOwner::Available,
            Some(LiveInputViewState::Expired | LiveInputViewState::OwnerUnavailable) => SourceOwner::Unavailable,
        },
        opened_at: input.requested_at,
        artifact_ids: evident.then(|| input.artifacts.into_iter().map(|artifact| artifact.id).collect()),
        // Only the verified marker's ids and the step's id: never the question or a label.
        phone_gate: input.phone_gate.filter(|_| evident).map(mobile_phone_gate),
    }
}

struct FailedRuns(Rc<dyn MobileRunsProjection>);

#[async_trait(?Send)]
impl MobileAttentionProjection for FailedRuns {
    async fn read(&self, principal: &Principal) -> Result<MobileAttention> {
        let mut failed = self.0.list(principal, None).await?;
        failed.retain(|run| {
            let root = run.parent_run_id.as_ref().is_none_or(String::is_empty);
            root && run.status == DisplayStatus::Failed.as_str()
        });
        failed.sort_by(newest_first);
        let mut items = Vec::new();
        for run in failed {
            let head = self.0.head(&run.run_id).await?;
            items.push(MobileSourceAttention {
                source: "failure".to_owned(),
                run_id: run.run_id,
                step_run_id: None,
                request_id: None,
                lifetime: SourceLifetime::Durable,
                state: SourceState::Pending,
                owner: SourceOwner::Unknown,
                opened_at: head.map_or(run.created_at, |head| head.updated_at),
                artifact_ids: None,
                phone_gate: None,
            });
        }
        // A failed run is listed, and is not counted: `waiting` is what waits on an answer.
        Ok(MobileAttention { items, waiting: 0 })
    }
}

struct SharedArtifacts(Rc<dyn ArtifactReads>);

#[async_trait(?Send)]
impl MobileArtifactProjection for SharedArtifacts {
    async fn run(&self, artifact_id: &str) -> Result<Option<String>> {
        self.0.run(artifact_id).await
    }

    async fn read(&self, run_id: &str, artifact_id: &str, max_bytes: i64) -> Result<Option<ArtifactsGetResult>> {
        match self.0.get(run_id, artifact_id, max_bytes).await {
            Ok(result) => Ok(Some(result)),
            Err(error) if error.is(ErrorCode::ArtifactMissing) => Ok(None),
            Err(error) => Err(error),
        }
    }
}

// ------------------------------------------------------------------ the facade

orrery_schema::string_enum! {
    /// The capabilities this build knows (`MOBILE_CAPABILITIES`). A session that does not list a
    /// capability gets none of its methods called. `mobile.session` needs none.
    pub enum MobileCapability {
        Runs = "runs",
        Attention = "attention",
        Artifact = "artifact",
        Watch = "watch",
    }
}

impl MobileCapability {
    /// The methods (or, for `watch`, the notification) it enables.
    pub fn methods(self) -> &'static [&'static str] {
        match self {
            MobileCapability::Runs => &[MOBILE_RUNS_METHOD, MOBILE_RUN_METHOD],
            MobileCapability::Attention => &[MOBILE_ATTENTION_METHOD],
            MobileCapability::Artifact => &[MOBILE_ARTIFACT_METHOD],
            MobileCapability::Watch => &[MOBILE_INVALIDATED],
        }
    }
}

/// The device a renewal is for, and its authority as it is when `recheck` is called.
#[derive(Clone)]
pub struct MobileRenewDevice {
    pub credential_id: String,
    pub enrollment_id: String,
    pub recheck: Rc<dyn Fn() -> Result<()>>,
}

/// Credential renewal (`DevicesModel::renew`).
pub type MobileRenew =
    Rc<dyn Fn(MobileRenewParams, MobileRenewDevice) -> LocalBoxFuture<'static, Result<MobileRenewResult>>>;

/// Whether a device may answer a phone gate of a run now ([`MobileFacadeOptions::phone_gates`]).
pub type MobilePhoneGates = Rc<dyn Fn(MobileViewer, String) -> LocalBoxFuture<'static, Result<bool>>>;

pub struct MobileFacadeOptions {
    /// This daemon: the workspace it serves and this boot of it.
    pub identity: HelloResultIdentity,
    pub protocol: ProtocolVersion,
    pub source: MobileProjectionSource,
    /// Whether a principal may read a run: the facade's own check on every row it sends.
    pub access: Rc<dyn MobileRunAccess>,
    pub clock: Rc<dyn Clock>,
    /// One random key per boot. A restart invalidates every cursor, with the `instance_id`.
    pub cursor_key: Vec<u8>,
    /// Bucket sizes other than [`MobileBucket::limit`], for a test.
    pub limits: HashMap<MobileBucket, i64>,
    /// Whether this daemon serves the `mobile.invalidated` feed: it has a socket and an event feed.
    pub watch: bool,
    /// Absent: `mobile.renew` answers `MOBILE_UNAVAILABLE`.
    pub renew: Option<MobileRenew>,
    /// Whether this daemon serves the command methods (protocol 2.124, mobile_commands.rs).
    pub commands: bool,
    /// The files to name in `mobile.run` and `mobile.attention` (protocol 2.198). Absent: none.
    pub files: Option<Rc<dyn MobileFileLists>>,
    /// Whether a device may answer a phone gate of a run now (protocol 2.172): commands served, the
    /// policy `commands`, a confirmation key, the command grant, and the run in the scope it acts in.
    /// Absent: no device is sent a `phone_gate`.
    pub phone_gates: Option<MobilePhoneGates>,
}

impl MobileFacadeOptions {
    /// This build's protocol and a key of its own; no feed, no renewal and no commands.
    pub fn new(identity: HelloResultIdentity, source: MobileProjectionSource, access: Rc<dyn MobileRunAccess>) -> Self {
        MobileFacadeOptions {
            identity,
            protocol: PROTOCOL_VERSION,
            source,
            access,
            clock: system_clock(),
            cursor_key: orrery_sys::crypto::random_bytes::<32>().to_vec(),
            limits: HashMap::new(),
            watch: false,
            renew: None,
            commands: false,
            files: None,
            phone_gates: None,
        }
    }
}

/// Whether the owner granted this enrollment the bodies of allowlisted artifact types.
pub(crate) fn bodies_granted(viewer: &MobileViewer) -> bool {
    viewer.artifact_bodies == Some(ArtifactBodies::Allowlisted)
}

const PACKET_BYTES: usize = MOBILE_PACKET_BYTES as usize;
const MAX_PAGE_SIZE: usize = MOBILE_MAX_PAGE_SIZE as usize;

/// Room left in a packet for the JSON-RPC envelope around it.
const ENVELOPE_BYTES: usize = 1024;

/// The fixed sentence for each source the contract knows. Never text from the run.
fn summary(source: MobileAttentionItemSource) -> &'static str {
    match source {
        MobileAttentionItemSource::Gate => "A decision is waiting. Review it on desktop.",
        MobileAttentionItemSource::Permission => "An agent is asking for permission. Review it on desktop.",
        MobileAttentionItemSource::Failure => "The run failed. Inspect it on desktop.",
    }
}

/// [`MobileAttentionData`] with each item as it was put together: its `files` come last, and the
/// packet's revision is a digest of this text.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct AttentionRows {
    items: Vec<Json>,
    waiting: i64,
    next_cursor: Option<String>,
    truncated: bool,
}

/// An admitted `mobile.watch`: who the feed is for, and what the call answers.
#[derive(Clone, Debug, PartialEq)]
pub struct MobileWatchAdmission {
    pub viewer: MobileViewer,
    pub result: MobileWatchResult,
}

/// One read in progress: who asked, and where to ask whether they still may.
pub(crate) struct Reading<'a> {
    pub(crate) viewer: MobileViewer,
    pub(crate) authority: &'a dyn MobileReadAuthority,
}

impl Reading<'_> {
    /// Refuses the read once the device's authority is not the one it was begun with: asked after
    /// every wait.
    pub(crate) fn check(&self) -> Result<()> {
        let latest = self.authority.current()?;
        let begun = &self.viewer;
        if latest.principal.id != begun.principal.id
            || latest.principal.credential_id != begun.principal.credential_id
            || latest.enrollment_id != begun.enrollment_id
            || latest.policy_revision != begun.policy_revision
            || latest.artifact_bodies != begun.artifact_bodies
            || latest.principal.scope != begun.principal.scope
        {
            return Err(mobile_error(MobileErrorCode::AuthForbidden));
        }
        Ok(())
    }
}

/// A call's parameters: none at all is an empty object, and a refusal says nothing about them.
pub(crate) fn params_of<P: Parse>(raw: &Json) -> Result<P> {
    let parsed = if raw.is_null() {
        P::parse(&json!({}))
    } else {
        P::parse(raw)
    };
    parsed.map_err(|_| mobile_error(MobileErrorCode::ProtocolMessage))
}

pub struct MobileFacade {
    options: MobileFacadeOptions,
    limiter: MobileRateLimiter,
}

impl MobileFacade {
    pub fn new(mut options: MobileFacadeOptions) -> Self {
        let limits = std::mem::take(&mut options.limits);
        MobileFacade {
            limiter: MobileRateLimiter::new(limits, options.clock.clone()),
            options,
        }
    }

    /// What a session may list in `capabilities`: only what this daemon answers for this viewer.
    /// `artifact` (body reads) is listed only for an enrollment the owner granted artifact bodies;
    /// every other device still sees artifact metadata in `mobile.run`.
    pub fn capabilities(&self, viewer: &MobileViewer) -> Vec<MobileCapability> {
        let served = |capability: &MobileCapability| match capability {
            MobileCapability::Runs | MobileCapability::Attention => true,
            MobileCapability::Artifact => self.options.source.artifact.is_some() && bodies_granted(viewer),
            MobileCapability::Watch => self.options.watch,
        };
        MobileCapability::ALL.iter().copied().filter(served).collect()
    }

    pub async fn session(&self, raw: &Json, authority: &dyn MobileReadAuthority) -> Result<Json> {
        let read = async |read: &Reading<'_>, _: MobileSessionParams| self.session_data(&read.viewer);
        self.answer(MobilePacketKind::Session, raw, authority, read).await
    }

    fn session_data(&self, viewer: &MobileViewer) -> Result<MobileSessionData> {
        let scope = &viewer.principal.scope;
        // The contract names one protocol major. A daemon on another does not claim to be on it.
        if self.options.protocol.major != MOBILE_PROTOCOL_MAJOR {
            return Err(mobile_error(MobileErrorCode::MobileUnavailable));
        }
        let mode = viewer
            .policy
            .as_ref()
            .map_or(DeviceMode::ReadOnly, |policy| policy.mode);
        let capabilities = self.capabilities(viewer).into_iter().map(MobileCapability::as_str);
        // Listed only when the owner enabled commands and this daemon serves them.
        let commands = self.options.commands && mode == DeviceMode::Commands;
        let capabilities = capabilities.chain(commands.then_some(MOBILE_COMMANDS_CAPABILITY));
        let files = self.options.files.is_some();
        let capabilities = capabilities
            .chain(files.then_some(MOBILE_FILES_CAPABILITY))
            .chain((files && bodies_granted(viewer)).then_some(MOBILE_FILE_BODIES_CAPABILITY));
        // Its `mode` is the v1 floor, whatever the policy: a schema minor 0 reader stays a correct
        // reader. Its `limits` are the contract's own.
        Ok(MobileSessionData {
            protocol: MobileSessionDataProtocol {
                minor: self.options.protocol.minor,
            },
            policy: Some(MobileSessionDataPolicy {
                mode: match mode {
                    DeviceMode::ReadOnly => "read-only".to_owned(),
                    DeviceMode::Commands => "commands".to_owned(),
                },
            }),
            visibility: MobileSessionDataVisibility {
                runs: match scope.runs {
                    RunScope::All => MobileSessionDataVisibilityRuns::All,
                    RunScope::Owned => MobileSessionDataVisibilityRuns::Owned,
                },
                workflows: match &scope.workflows {
                    Grant::All => MobileSessionDataVisibilityWorkflows::All,
                    Grant::Only(ids) => {
                        MobileSessionDataVisibilityWorkflows::List(ids.iter().take(MAX_PAGE_SIZE).cloned().collect())
                    }
                },
            },
            capabilities: capabilities.map(str::to_owned).collect(),
            credential_expires_at: viewer.credential_expires_at.clone(),
            limits: MobileSessionDataLimits {},
        })
    }

    /// Runs in scope, newest first, without their steps and artifacts (`omitted`).
    pub async fn runs(&self, raw: &Json, authority: &dyn MobileReadAuthority) -> Result<Json> {
        let read = async |read: &Reading<'_>, params: MobileRunsParams| self.runs_data(read, params).await;
        self.answer(MobilePacketKind::Runs, raw, authority, read).await
    }

    async fn runs_data(&self, read: &Reading<'_>, params: MobileRunsParams) -> Result<MobileRunsData> {
        let principal = &read.viewer.principal;
        let source = &self.options.source.runs;
        let binding = self.binding(&read.viewer, "runs", to_value(&params.status));
        let mut after = None;
        if let Some(cursor) = &params.cursor {
            let key = self.decode(cursor, &binding).unwrap_or_default();
            let part = |index: usize| key.get(index).and_then(Json::as_str).map(str::to_owned);
            // A cursor from another boot, device, scope or filter continues nothing.
            let (Some(created_at), Some(run_id)) = (part(0), part(1)) else {
                return Ok(MobileRunsData::new(Vec::new(), false, true));
            };
            after = Some(MobileSourceRun {
                run_id,
                created_at,
                workflow_id: String::new(),
                status: String::new(),
                parent_run_id: None,
            });
        }
        let mut rows = source.list(principal, None).await?;
        read.check()?;
        rows.retain(|row| params.status.is_none_or(|status| row.status == status.as_str()));
        rows.sort_by(newest_first);
        rows.retain(|row| after.as_ref().is_none_or(|after| newest_first(after, row).is_lt()));
        let limit = page_size(params.limit);
        let mut data = MobileRunsData::new(Vec::new(), false, false);
        let mut reached = None;
        for row in &rows {
            if data.items.len() == limit {
                break;
            }
            // The source filtered by scope already. The facade vouches for each row it sends itself.
            let allowed = self.options.access.allows_run(principal, &row.run_id).await?;
            let head = if allowed { source.head(&row.run_id).await? } else { None };
            read.check()?;
            if let Some(item) = head.and_then(|head| run_row(row, &head, None, MAX_PAGE_SIZE)) {
                data.items.push(item);
                if !fits(&data) {
                    data.items.pop();
                    break;
                }
            }
            reached = Some(row);
        }
        if let (Some(reached), Some(last)) = (reached, rows.last())
            && !std::ptr::eq(reached, last)
        {
            data.next_cursor = Some(self.encode(&binding, &json!([reached.created_at, reached.run_id])));
            data.truncated = true;
        }
        Ok(data)
    }

    /// One run with its steps and artifact references. Outside the scope is `RUN_NOT_FOUND`.
    pub async fn one_run(&self, raw: &Json, authority: &dyn MobileReadAuthority) -> Result<Json> {
        let read = async |read: &Reading<'_>, params: MobileRunParams| self.one_run_data(read, &params.run_id).await;
        self.answer(MobilePacketKind::Runs, raw, authority, read).await
    }

    async fn one_run_data(&self, read: &Reading<'_>, run_id: &str) -> Result<MobileRunsData> {
        let principal = &read.viewer.principal;
        let source = &self.options.source.runs;
        let missing = || mobile_error(MobileErrorCode::RunNotFound);
        let visible = async || {
            let allowed = self.options.access.allows_run(principal, run_id).await?;
            read.check()?;
            if allowed { Ok(()) } else { Err(missing()) }
        };
        visible().await?;
        let row = source.list(principal, Some(run_id)).await?.into_iter().next();
        read.check()?;
        let detail = match &row {
            Some(_) => source.detail(run_id, MAX_PAGE_SIZE).await?,
            None => None,
        };
        let files = match &self.options.files {
            Some(files) if detail.is_some() => Some(files.run(run_id, MAX_PAGE_SIZE).await?),
            _ => None,
        };
        // Visibility again, after the reads: ownership may have moved while they ran.
        visible().await?;
        let (Some(row), Some(detail)) = (row.filter(|row| row.run_id == run_id), detail) else {
            return Err(missing());
        };
        let mut keep = MAX_PAGE_SIZE;
        loop {
            let mut item = run_row(&row, &detail.head, Some(&detail), keep).ok_or_else(missing)?;
            item.files = files.as_ref().map(|files| latest_files(files, keep));
            let data = MobileRunsData::new(vec![item], false, false);
            if keep == 0 || fits(&data) {
                return Ok(data);
            }
            keep /= 2;
        }
    }

    /// What waits on a person within the scope, and the daemon's one count of it.
    pub async fn attention(&self, raw: &Json, authority: &dyn MobileReadAuthority) -> Result<Json> {
        let read = async |read: &Reading<'_>, params: MobileAttentionParams| self.attention_data(read, params).await;
        self.answer(MobilePacketKind::Attention, raw, authority, read).await
    }

    async fn attention_data(&self, read: &Reading<'_>, params: MobileAttentionParams) -> Result<AttentionRows> {
        let principal = &read.viewer.principal;
        let binding = self.binding(&read.viewer, "attention", Json::Null);
        let mut next = 0;
        if let Some(cursor) = &params.cursor {
            let key = self.decode(cursor, &binding).and_then(|key| key.as_i64());
            let offset = key.filter(|key| *key <= MAX_SAFE_INTEGER).map(usize::try_from);
            let Some(Ok(offset)) = offset else {
                return Err(mobile_error(MobileErrorCode::ProtocolMessage));
            };
            next = offset;
        }
        let mut rows = Vec::new();
        let mut waiting = 0;
        for projection in &self.options.source.attention {
            let found = projection.read(principal).await?;
            read.check()?;
            rows.extend(found.items);
            waiting += found.waiting;
        }
        let limit = page_size(params.limit);
        let mut data = AttentionRows {
            items: Vec::new(),
            waiting,
            next_cursor: None,
            truncated: false,
        };
        while let Some(row) = rows.get(next)
            && data.items.len() < limit
        {
            let allowed = self.options.access.allows_run(principal, &row.run_id).await?;
            read.check()?;
            let answerable = match &self.options.phone_gates {
                Some(phone_gates) if allowed && row.phone_gate.is_some() => {
                    phone_gates(read.viewer.clone(), row.run_id.clone()).await?
                }
                _ => false,
            };
            read.check()?;
            let found = if allowed { attention_row(row, answerable) } else { None };
            if let Some(found) = found
                && let Some(item) = self.with_files(read, row, &found).await?
            {
                data.items.push(item);
                if !fits(&data) {
                    data.items.pop();
                    break;
                }
            }
            next += 1;
        }
        if next < rows.len() {
            data.next_cursor = Some(self.encode(&binding, &json!(next)));
            data.truncated = true;
        }
        Ok(data)
    }

    /// `found` with the files of `row`, or `None` when the run is out of the scope by now.
    async fn with_files(
        &self,
        read: &Reading<'_>,
        row: &MobileSourceAttention,
        found: &MobileAttentionDataItems,
    ) -> Result<Option<Json>> {
        let files = match &self.options.files {
            Some(files) => files.attention(row).await?,
            None => None,
        };
        // Visibility again, after the names were read: ownership may have moved meanwhile.
        let access = &self.options.access;
        if files.is_some() && !access.allows_run(&read.viewer.principal, &row.run_id).await? {
            return Ok(None);
        }
        read.check()?;
        let mut item = to_value(found);
        if let (Some(files), Some(members)) = (files, item.as_object_mut()) {
            members.insert("files".to_owned(), to_value(&files));
        }
        Ok(Some(item))
    }

    /// One artifact of one run. The artifact must belong to the run named and the run must be in
    /// scope; anything else, an artifact of another run included, is `ARTIFACT_MISSING`. Without the
    /// enrollment's body grant the answer is the artifact's metadata in state `redacted`.
    pub async fn artifact(&self, raw: &Json, authority: &dyn MobileReadAuthority) -> Result<Json> {
        let read = async |read: &Reading<'_>, params: MobileArtifactParams| self.artifact_data(read, params).await;
        self.answer(MobilePacketKind::Artifact, raw, authority, read).await
    }

    async fn artifact_data(&self, read: &Reading<'_>, params: MobileArtifactParams) -> Result<MobileArtifactData> {
        let MobileArtifactParams { run_id, artifact_id } = params;
        let missing = || mobile_error(MobileErrorCode::ArtifactMissing);
        let source = self.options.source.artifact.as_ref().ok_or_else(missing)?;
        let belongs = async || {
            let allowed = self.options.access.allows_run(&read.viewer.principal, &run_id).await?;
            read.check()?;
            if !allowed {
                return Err(missing());
            }
            let owner = source.run(&artifact_id).await?;
            read.check()?;
            if owner.as_ref() == Some(&run_id) {
                Ok(())
            } else {
                Err(missing())
            }
        };
        // Before the body is read, and again after: neither the run nor the link may have moved.
        belongs().await?;
        let result = source.read(&run_id, &artifact_id, ARTIFACT_TEXT_LIMIT_BYTES).await?;
        read.check()?;
        belongs().await?;
        // Only a step's output is served. An artifact no step produced is not on this surface.
        let result = result
            .filter(|result| result.artifact.id == artifact_id)
            .ok_or_else(missing)?;
        let step_run_id = result.artifact.produced_by_step_run_id.clone();
        let step_run_id = step_run_id.filter(|id| !id.is_empty()).ok_or_else(missing)?;
        // The media type says what the bytes are, not whether they may leave. Without the owner's
        // grant for this enrollment no body is sent at all, whatever its type: metadata only.
        let body = if bodies_granted(&read.viewer) {
            body_of(&result)
        } else {
            MobileArtifactBody::Withheld(MobileWithheld::Redacted)
        };
        let view = &result.artifact;
        let revision = artifact_revision(&view.id, view.version, view.content_hash.as_deref());
        let (state, text, truncated) = match body {
            MobileArtifactBody::Available { text, truncated } => {
                (MobileArtifactDataState::Available, Some(text), truncated)
            }
            MobileArtifactBody::Withheld(why) => {
                let state = match why {
                    MobileWithheld::Redacted => MobileArtifactDataState::Redacted,
                    MobileWithheld::Binary => MobileArtifactDataState::Binary,
                    MobileWithheld::TooLarge => MobileArtifactDataState::TooLarge,
                };
                (state, None, false)
            }
        };
        Ok(MobileArtifactData {
            run_id,
            step_run_id,
            artifact_id,
            revision,
            media_type: mobile_media_type(&view.media_type),
            state,
            text,
            truncated,
        })
    }

    /// Admit `mobile.watch`: who is asking, the read allowance, the (empty) parameters. Synchronous on
    /// purpose, so the socket can attach the feed in the same turn and answer only then: a change made
    /// after the answer is always followed by an invalidation. The feed itself, and every check on
    /// what it sends, is mobile_watch.rs.
    pub fn watch(&self, raw: &Json, authority: &Rc<dyn MobileReadAuthority>) -> Result<MobileWatchAdmission> {
        let admitted = || {
            if !self.options.watch {
                return Err(mobile_error(MobileErrorCode::MobileUnavailable));
            }
            let viewer = self.admit_device(&**authority, &[MobileBucket::Reads])?;
            params_of::<MobileWatchParams>(raw)?;
            Ok(viewer)
        };
        let viewer = admitted().map_err(|error| sanitize_mobile_error(&error))?;
        let (seen, by) = (viewer.clone(), authority.clone());
        orrery_base::spawn(async move { by.seen(&seen).await });
        let instance_id = self.options.identity.instance_id.clone();
        Ok(MobileWatchAdmission {
            viewer,
            result: MobileWatchResult { instance_id },
        })
    }

    /// `mobile.renew`: a challenge, or a new credential for the enrolled key's signature over the last
    /// one. The proof is checked and the credential rotated under the registry's lock
    /// (`DevicesModel::renew`); this is the gate in front of it and the fixed errors behind it.
    pub async fn renew(&self, raw: &Json, authority: &Rc<dyn MobileReadAuthority>) -> Result<Json> {
        let renewed = self.renewed(raw, authority).await;
        renewed.map_err(|error| sanitize_mobile_error(&error))
    }

    async fn renewed(&self, raw: &Json, authority: &Rc<dyn MobileReadAuthority>) -> Result<Json> {
        let viewer = self.admit_device(&**authority, &[MobileBucket::Renewals])?;
        let params = params_of::<MobileRenewParams>(raw)?;
        let unavailable = || mobile_error(MobileErrorCode::MobileUnavailable);
        let credential_id = viewer.principal.credential_id.filter(|id| !id.is_empty());
        let (Some(renew), Some(credential_id)) = (&self.options.renew, credential_id) else {
            return Err(unavailable());
        };
        let enrollment_id = viewer.enrollment_id;
        let recheck: Rc<dyn Fn() -> Result<()>> = {
            let (authority, enrollment_id) = (authority.clone(), enrollment_id.clone());
            let credential_id = credential_id.clone();
            Rc::new(move || {
                let latest = authority.current()?;
                if latest.enrollment_id != enrollment_id
                    || latest.principal.credential_id.as_ref() != Some(&credential_id)
                {
                    return Err(mobile_error(MobileErrorCode::AuthForbidden));
                }
                Ok(())
            })
        };
        let device = MobileRenewDevice {
            credential_id,
            enrollment_id,
            recheck,
        };
        let result = renew(params, device).await?;
        MOBILE_RENEW_RESULT_SCHEMA
            .safe_parse(&to_value(&result))
            .map_err(|_| unavailable())
    }

    // ---------------------------------------------------------------- inside

    /// Who is asking, as it is now, and one token from each of `buckets` for that enrollment: the same
    /// gate and the same allowance for the command surface (mobile_commands.rs).
    pub fn admit_device(&self, authority: &dyn MobileReadAuthority, buckets: &[MobileBucket]) -> Result<MobileViewer> {
        let viewer = authority.current()?;
        if !self.limiter.take(&viewer.enrollment_id, buckets) {
            return Err(mobile_error(MobileErrorCode::MobileRateLimited));
        }
        Ok(viewer)
    }

    /// Who an answer is for: what a phone compares with its own enrollment.
    pub(crate) fn context(&self, viewer: &MobileViewer) -> MobileContext {
        MobileContext {
            workspace_id: self.options.identity.workspace_id.clone(),
            instance_id: self.options.identity.instance_id.clone(),
            principal_id: viewer.principal.id.clone(),
            enrollment_id: viewer.enrollment_id.clone(),
            policy_revision: viewer.policy_revision.clone(),
        }
    }

    /// One read, start to finish: who is asking and how often, then the parameters, then the data with
    /// authority rechecked along the way and once more at the end, then the packet, validated by the
    /// contract and measured. Every failure leaves as its fixed error.
    async fn answer<P: Parse, D: Serialize>(
        &self,
        kind: MobilePacketKind,
        raw: &Json,
        authority: &dyn MobileReadAuthority,
        produce: impl AsyncFnOnce(&Reading<'_>, P) -> Result<D>,
    ) -> Result<Json> {
        let answered = self.answered(kind, raw, authority, produce).await;
        answered.map_err(|error| sanitize_mobile_error(&error))
    }

    async fn answered<P: Parse, D: Serialize>(
        &self,
        kind: MobilePacketKind,
        raw: &Json,
        authority: &dyn MobileReadAuthority,
        produce: impl AsyncFnOnce(&Reading<'_>, P) -> Result<D>,
    ) -> Result<Json> {
        let buckets: &[MobileBucket] = match kind {
            MobilePacketKind::Artifact => &[MobileBucket::Reads, MobileBucket::Artifacts],
            _ => &[MobileBucket::Reads],
        };
        let viewer = self.admit_device(authority, buckets)?;
        let params = params_of(raw)?;
        let read = Reading { viewer, authority };
        let data = to_value(&produce(&read, params).await?);
        authority.seen(&read.viewer).await;
        read.check()?;
        let packet = json!({
            "schema": { "major": MOBILE_SCHEMA_MAJOR, "minor": MOBILE_SCHEMA_MINOR },
            "kind": kind,
            "context": to_value(&self.context(&read.viewer)),
            "asOf": self.options.clock.iso_now(),
            "revision": digest(&stringify(&data)),
            "data": data,
        });
        // The contract's own schema is the last word: what it does not name is dropped here, and a
        // packet it would refuse is never sent.
        let sent = parse_mobile_packet(&packet, Some(kind)).ok();
        sent.filter(|sent| stringify(sent).len() <= PACKET_BYTES - ENVELOPE_BYTES)
            .ok_or_else(|| mobile_error(MobileErrorCode::MobileUnavailable))
    }

    // ---------------------------------------------------------------- cursors

    /// What a cursor is good for: this device, as scoped and governed now, and this filter.
    fn binding(&self, viewer: &MobileViewer, collection: &str, filter: Json) -> String {
        self.sign(&stringify(&json!([
            collection,
            viewer.enrollment_id,
            viewer.principal.id,
            to_value(&viewer.principal.scope),
            viewer.policy_revision,
            filter,
        ])))
    }

    fn sign(&self, value: &str) -> String {
        let mac = Hmac::<Sha256>::new_from_slice(&self.options.cursor_key);
        let mut mac = mac.unwrap_or_else(|_| unreachable!("HMAC takes a key of any length"));
        mac.update(value.as_bytes());
        buffer::to_base64url(&mac.finalize().into_bytes())
    }

    fn encode(&self, binding: &str, key: &Json) -> String {
        let body = buffer::to_base64url(stringify(key).as_bytes());
        let signature = self.sign(&format!("{binding}.{body}"));
        format!("{body}.{signature}")
    }

    /// The key a cursor holds, or `None` unless this facade signed it for `binding`.
    fn decode(&self, cursor: &str, binding: &str) -> Option<Json> {
        let (body, signature) = cursor.split_once('.')?;
        if signature.contains('.') {
            return None;
        }
        let expected = self.sign(&format!("{binding}.{body}"));
        if !bool::from(expected.as_bytes().ct_eq(signature.as_bytes())) {
            return None;
        }
        js_json::parse_slice(&buffer::from_base64(body)).ok()
    }
}

/// Whether `data` leaves room for its packet's envelope under the contract's byte cap.
fn fits<T: Serialize>(data: &T) -> bool {
    stringify(data).len() <= PACKET_BYTES - 2 * ENVELOPE_BYTES
}

fn page_size(limit: Option<i64>) -> usize {
    usize::try_from(limit.unwrap_or(MOBILE_PAGE_SIZE)).unwrap_or(0)
}

/// A run row as the contract shapes it, or `None` for a row the contract cannot hold.
fn run_row(row: &MobileSourceRun, head: &RunHead, detail: Option<&RunDetailIndex>, keep: usize) -> Option<MobileRun> {
    let status = DisplayStatus::parse(&row.status)?;
    let updated_at = utc(&head.updated_at)?;
    // A run nothing drives has no step that is running, whatever its log last said.
    let step_status = |step: DisplayStatus| match step {
        DisplayStatus::Running | DisplayStatus::Waiting if status == DisplayStatus::Stale => DisplayStatus::Stale,
        step => step,
    };
    let steps = last(detail.map(|detail| &detail.steps[..]), keep)
        .iter()
        .filter_map(|step| {
            Some(MobileRunSteps {
                step_run_id: step.step_run_id.clone(),
                node_id: step.node_id.clone(),
                status: step_status(step.status),
                updated_at: utc(&step.updated_at)?,
            })
        });
    let artifacts = last(detail.map(|detail| &detail.artifacts[..]), keep).iter();
    let artifacts = artifacts.map(|artifact| MobileRunArtifacts {
        artifact_id: artifact.artifact_id.clone(),
        step_run_id: artifact.step_run_id.clone(),
        media_type: mobile_media_type(&artifact.media_type),
        revision: artifact_revision(
            &artifact.artifact_id,
            artifact.version,
            artifact.content_hash.as_deref(),
        ),
    });
    let completeness = |rows: usize, cut: bool| {
        if cut || rows > keep {
            MobileCompleteness::Truncated
        } else {
            MobileCompleteness::Complete
        }
    };
    let run = MobileRun {
        run_id: row.run_id.clone(),
        workflow_id: row.workflow_id.clone(),
        status,
        // The workflow's id, which the packet carries anyway. A work item's or a request's title is
        // something a person or an agent wrote, and is not sent. The contract's limits count code
        // points.
        title: row.workflow_id.chars().take(MOBILE_SUMMARY_LENGTH as usize).collect(),
        updated_at,
        observed_seq: head.observed_seq,
        steps: steps.collect(),
        artifacts: artifacts.collect(),
        detail_completeness: match detail {
            None => MobileRunDetailCompleteness {
                steps: MobileCompleteness::Omitted,
                artifacts: MobileCompleteness::Omitted,
            },
            Some(detail) => MobileRunDetailCompleteness {
                steps: completeness(detail.steps.len(), detail.steps_truncated),
                artifacts: completeness(detail.artifacts.len(), detail.artifacts_truncated),
            },
        },
        files: None,
    };
    MobileRun::parse(&to_value(&run)).ok()
}

fn attention_row(row: &MobileSourceAttention, phone_gate: bool) -> Option<MobileAttentionDataItems> {
    let opened_at = utc(&row.opened_at)?;
    let lifetime = match row.lifetime {
        SourceLifetime::Durable => AttentionLifetime::Durable,
        SourceLifetime::Live => AttentionLifetime::Live,
    };
    let state = match row.state {
        SourceState::Pending => AttentionState::Pending,
        SourceState::Answered => AttentionState::Answered,
        SourceState::Expired => AttentionState::Expired,
    };
    let Some(source) = MobileAttentionItemSource::parse(&row.source) else {
        // A source the contract does not know: a row that can only say "open on desktop", and whether
        // it still waits. `lifetime` and `state` are common to every source.
        let generic = MobileGenericAttentionItem {
            source: row.source.clone(),
            run_id: row.run_id.clone(),
            lifetime,
            state,
            opened_at,
        };
        let generic = MobileGenericAttentionItem::parse(&to_value(&generic)).ok()?;
        return Some(generic.into());
    };
    let evidence = match &row.artifact_ids {
        None => MobileAttentionItemEvidence {
            completeness: MobileCompleteness::Omitted,
            artifact_ids: Vec::new(),
        },
        Some(ids) => MobileAttentionItemEvidence {
            completeness: if ids.len() > MAX_PAGE_SIZE {
                MobileCompleteness::Truncated
            } else {
                MobileCompleteness::Complete
            },
            artifact_ids: ids.iter().take(MAX_PAGE_SIZE).cloned().collect(),
        },
    };
    // A marker that does not hold to the contract is left off, never the whole row.
    let gate = row
        .phone_gate
        .as_ref()
        .filter(|_| phone_gate && source == MobileAttentionItemSource::Gate && lifetime == AttentionLifetime::Durable);
    let gate = gate.and_then(|gate| MobilePhoneGate::parse(&to_value(gate)).ok());
    let item = MobileAttentionItem {
        source,
        run_id: row.run_id.clone(),
        step_run_id: row.step_run_id.clone(),
        request_id: row.request_id.clone(),
        lifetime,
        state,
        summary: summary(source).to_owned(),
        opened_at,
        owner: match row.owner {
            SourceOwner::Available => MobileAttentionItemOwner::Available,
            SourceOwner::Unavailable => MobileAttentionItemOwner::Unavailable,
            SourceOwner::Unknown => MobileAttentionItemOwner::Unknown,
        },
        evidence,
        phone_gate: gate,
        files: None,
    };
    let item = MobileAttentionItem::parse(&to_value(&item)).ok()?;
    Some(item.into())
}

/// What of an artifact read may leave for a device its owner granted artifact bodies.
fn body_of(result: &ArtifactsGetResult) -> MobileArtifactBody {
    let read = ArtifactRead {
        media_type: &result.artifact.media_type,
        text: result.text.as_deref(),
        redacted: result.redacted.is_some(),
        omitted: result.omitted.as_ref().map(|omitted| match omitted.reason {
            ArtifactOmittedReason::Binary => MobileWithheld::Binary,
            ArtifactOmittedReason::TooLarge => MobileWithheld::TooLarge,
        }),
    };
    mobile_artifact_body(read, MOBILE_TEXT_BYTES as usize, is_text_media_type)
}

// ------------------------------------------------------------------ helpers

/// Newest first; ids break a tie so the order is total and a cursor has one place in it.
fn newest_first(a: &MobileSourceRun, b: &MobileSourceRun) -> Ordering {
    string::compare(&b.created_at, &a.created_at).then_with(|| string::compare(&b.run_id, &a.run_id))
}

/// The last `count` of `rows`.
fn last<T>(rows: Option<&[T]>, count: usize) -> &[T] {
    let rows = rows.unwrap_or_default();
    &rows[rows.len().saturating_sub(count)..]
}

/// The latest `keep` files, and that some are missing when that is so.
fn latest_files(files: &MobileFiles, keep: usize) -> MobileFiles {
    if files.items.len() <= keep {
        return files.clone();
    }
    MobileFiles {
        completeness: MobileCompleteness::Truncated,
        items: last(Some(&files.items), keep).to_vec(),
    }
}

/// A timestamp as the contract wants it: UTC with exactly three fraction digits, or `None` when it is
/// not a time at all.
fn utc(value: &str) -> Option<String> {
    date::parse(value).map(date::to_iso_string)
}

/// A media type the contract can hold. One it cannot is reported as bytes of no known type.
pub(crate) fn mobile_media_type(value: &str) -> String {
    if (1..=255).contains(&string::len(value)) {
        value.to_owned()
    } else {
        "application/octet-stream".to_owned()
    }
}

/// An artifact's opaque content revision: equal while the bytes are the same. A digest of the identity
/// and the content hash, so the hash itself is not on the wire.
fn artifact_revision(artifact_id: &str, version: i64, content_hash: Option<&str>) -> String {
    digest(&stringify(&json!([artifact_id, version, content_hash])))
}

fn digest(text: &str) -> String {
    buffer::to_base64url(&Sha256::digest(text.as_bytes()))
}
