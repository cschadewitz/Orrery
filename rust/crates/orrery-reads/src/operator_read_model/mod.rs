//! Authorized bounded projections for the operator; never accepts a caller-selected principal or raw
//! config RPC. From packages/daemon/src/operator-read-model.ts.
//!
//! [`OperatorReadModel`] pages, authorizes and bounds. What it pages over are [`OperatorCollections`],
//! which the modules below make of the stores and of the active configuration.
//!
//! Piece: SCHEMA. See rust/PORTING.md.

mod documents;
mod events;
mod generation;
mod preflight;

use std::fmt;
use std::rc::Rc;

use async_trait::async_trait;
use futures_util::TryStreamExt as _;
use futures_util::stream::{self, LocalBoxStream, StreamExt as _};
use hmac::{Hmac, KeyInit as _, Mac as _};
use indexmap::IndexMap;
use orrery_admission::configuration_generation::ConfigurationGenerations;
use orrery_auth::principal::{Permission, Principal, PrincipalKind, holds, holds_plan, workflow_allowed};
use orrery_base::{Clock, ErrorCode, Json, LocalBoxFuture, OrreryError, Result, json, system_clock};
use orrery_js::json::{from_value, parse, stringify, to_value};
use orrery_js::{buffer, string};
use orrery_protocol::generated::artifacts::{ArtifactOmittedReason, ArtifactsGetResult};
use orrery_protocol::generated::config::ConfigGenerationStatus;
use orrery_protocol::generated::legacy_wire::LEGACY_VERSION_FIELD;
use orrery_protocol::generated::operator_boundary_projection::{
    OPERATOR_BOUNDARY_PROJECTION_SCHEMA, OperatorBoundaryPageResult, OperatorBoundaryProjection, OperatorBoundaryRow,
};
use orrery_protocol::host_resources::host_reading_methods_of;
use orrery_protocol::operator_reads::{
    OPERATOR_MAX_RESULT_BYTES, OPERATOR_PAGE_FILTERS_2_84, OPERATOR_QUESTION_IN_APP, OPERATOR_ROW_BYTES,
    OperatorArtifactParams, OperatorArtifactResult, OperatorArtifactResultOmitted, OperatorCollection, OperatorConfig,
    OperatorDiscovery, OperatorDiscoveryProtocol, OperatorPageParams, OperatorRow, OperatorTarget, legacy_operations,
    legacy_permissions,
};
use orrery_protocol::{ProtocolFault, ProtocolOnlyErrorCode};
use orrery_schema::Parse as _;
use orrery_sys::crypto::random_bytes;
use serde::{Deserialize, Serialize};
use sha2::Sha256;

pub use documents::{LinkedDocuments, operator_linked_document_collections};
pub use events::{EventCollections, LiveInputs, event_snapshot, operator_event_collections};
pub(crate) use events::{lease_lapsed, still_going};
pub use generation::{DefinitionFor, operator_generation_collections, operator_pinned_graph, workflow_rows};

/// Rows as they are read, so that a page costs what it shows.
pub type OperatorRows = LocalBoxStream<'static, Result<OperatorRow>>;

/// What a page is read from.
pub struct OperatorSnapshot {
    /// An opaque revision, covering inserts, removals, sensitivity overlays and backup rewind.
    pub revision: String,
    pub rows: OperatorRows,
    /// `currentRevision()`
    pub current: Rc<dyn Fn() -> LocalBoxFuture<'static, Result<String>>>,
}

impl OperatorSnapshot {
    pub fn new<F>(revision: impl Into<String>, rows: OperatorRows, current: impl Fn() -> F + 'static) -> Self
    where
        F: Future<Output = Result<String>> + 'static,
    {
        OperatorSnapshot {
            revision: revision.into(),
            rows,
            current: Rc::new(move || Box::pin(current())),
        }
    }

    pub async fn current_revision(&self) -> Result<String> {
        (self.current)().await
    }
}

/// Rows that are there already.
pub fn listed_rows(rows: impl IntoIterator<Item = OperatorRow, IntoIter: 'static>) -> OperatorRows {
    stream::iter(rows.into_iter().map(Ok)).boxed_local()
}

/// Rows read some at a time: `more` gives the next ones and what to read after them, or `None` at the end.
pub fn read_rows<S: 'static, F>(start: S, more: impl FnMut(S) -> F + 'static) -> OperatorRows
where
    F: Future<Output = Result<Option<(Vec<OperatorRow>, S)>>> + 'static,
{
    let parts = stream::try_unfold(start, more);
    parts
        .map_ok(|rows| stream::iter(rows.into_iter().map(Ok)))
        .try_flatten()
        .boxed_local()
}

/// Opens one collection. Implementations stream bounded store pages, never call `runs.get` or `inputs.list` and
/// cut the answer.
pub type OpenCollection =
    Rc<dyn Fn(OperatorPageParams, Principal) -> LocalBoxFuture<'static, Result<OperatorSnapshot>>>;

pub type OperatorCollections = IndexMap<OperatorCollection, OpenCollection>;

pub fn open_collection<F>(open: impl Fn(OperatorPageParams, Principal) -> F + 'static) -> OpenCollection
where
    F: Future<Output = Result<OperatorSnapshot>> + 'static,
{
    Rc::new(move |params, principal| Box::pin(open(params, principal)))
}

/// Whether a principal may read a run.
pub type AllowsRun = Rc<dyn Fn(&Principal, &str) -> LocalBoxFuture<'static, Result<bool>>>;

/// The methods a principal may call.
pub type Operations = Rc<dyn Fn(&Principal) -> Vec<String>>;

/// The trusted projection of a run's open boundaries, asked only after the exact run was authorized.
#[async_trait(?Send)]
pub trait BoundaryReads {
    /// The row with what the boundary adds to it. The model checks all of it.
    async fn row(&self, params: &OperatorPageParams, row: OperatorRow) -> Result<Json>;
    /// Read independently from the authoritative pinned declaration, never from what `row` gave. `None` means
    /// confirmed absent. Unverifiable evidence must fail, not invent an action.
    async fn declared_revision_action_id(
        &self,
        params: &OperatorPageParams,
        row: OperatorRow,
    ) -> Result<Option<String>>;
    /// Covers boundary publication, identity and state and pinned declaration changes, including uncertainty.
    /// Must be stable across per-call model instances and change on every relevant publication.
    async fn revision(&self, params: &OperatorPageParams) -> Result<String>;
}

/// The daemon's one read of an artifact.
#[async_trait(?Send)]
pub trait ArtifactReads {
    /// The run that recorded it.
    async fn run(&self, artifact_id: &str) -> Result<Option<String>>;
    /// Must check exact artifact and run before reading content, and apply the existing protected-artifact
    /// sensitivity policy. Never `ArtifactStore::content`.
    async fn get(&self, run_id: &str, artifact_id: &str, max_bytes: i64) -> Result<ArtifactsGetResult>;
}

#[derive(Clone)]
pub struct OperatorReadOptions {
    pub target: OperatorTarget,
    pub orrery_version: String,
    pub protocol: OperatorDiscoveryProtocol,
    /// Must authenticate or check the original credential again on every invocation.
    pub current: Rc<dyn Fn() -> LocalBoxFuture<'static, Result<Principal>>>,
    pub allows_run: AllowsRun,
    pub collections: OperatorCollections,
    /// Exact methods actually wired, intersected with current grants by the integrator.
    pub operations: Operations,
    pub generations: Option<Rc<ConfigurationGenerations>>,
    pub config_status: Option<Rc<dyn Fn() -> LocalBoxFuture<'static, Result<ConfigGenerationStatus>>>>,
    pub artifacts: Option<Rc<dyn ArtifactReads>>,
    pub boundary: Option<Rc<dyn BoundaryReads>>,
    pub clock: Rc<dyn Clock>,
    /// One random boot key, shared by per-call model instances; never serialized.
    pub cursor_key: Option<Vec<u8>>,
    /// The 2.84 reads (#1882), on with the incubating `coordinator` flag: the `agents`, `plans`,
    /// `planItems` and `schedule` collections, the runs `status` filter and inputs across runs.
    /// Off, they are refused as a 2.83 daemon refuses them, and discovery lists none of them.
    pub coordinator_reads: bool,
}

impl OperatorReadOptions {
    pub fn new(
        target: OperatorTarget,
        orrery_version: impl Into<String>,
        protocol: OperatorDiscoveryProtocol,
        current: Rc<dyn Fn() -> LocalBoxFuture<'static, Result<Principal>>>,
        allows_run: AllowsRun,
        operations: Operations,
    ) -> Self {
        OperatorReadOptions {
            target,
            orrery_version: orrery_version.into(),
            protocol,
            current,
            allows_run,
            collections: OperatorCollections::new(),
            operations,
            generations: None,
            config_status: None,
            artifacts: None,
            boundary: None,
            clock: system_clock(),
            cursor_key: None,
            coordinator_reads: false,
        }
    }
}

/// The permission each operator collection needs (the coordinator's gateway reads it too, #1881).
/// `OPERATOR_COLLECTION_PERMISSIONS`.
pub fn operator_collection_permission(collection: OperatorCollection) -> Permission {
    use OperatorCollection as C;
    match collection {
        C::Runs | C::Steps | C::Children | C::Events | C::Inputs | C::Provenance => Permission::RunsRead,
        C::Artifacts => Permission::ArtifactsRead,
        C::Workflows | C::Graph => Permission::WorkflowsRead,
        C::Requests | C::Items | C::Plans | C::PlanItems | C::Schedule => Permission::PlanRead,
        C::Choices => Permission::ConfigRead,
        C::Agents => Permission::AgentsRead,
    }
}

/// The collections that are one run's.
fn is_scoped(collection: OperatorCollection) -> bool {
    use OperatorCollection as C;
    matches!(
        collection,
        C::Steps | C::Children | C::Events | C::Inputs | C::Artifacts | C::Provenance
    )
}

/// The 2.84 plan collections, which a scope that names its plans (#366) also reads, for its own
/// plans: each checks the plan scope itself, as the plan methods do.
fn is_plan_collection(collection: OperatorCollection) -> bool {
    use OperatorCollection as C;
    matches!(collection, C::Plans | C::PlanItems | C::Schedule)
}

/// The 2.84 collections (#1882), paged only with `coordinator_reads`.
fn is_coordinator_collection(collection: OperatorCollection) -> bool {
    collection == OperatorCollection::Agents || is_plan_collection(collection)
}

/// Whether the principal holds what a collection needs (`holds_plan` for the plan collections).
fn may_read(principal: &Principal, collection: OperatorCollection) -> bool {
    let holds_it = if is_plan_collection(collection) {
        holds_plan
    } else {
        holds
    };
    holds_it(principal, operator_collection_permission(collection))
        && (collection != OperatorCollection::Artifacts || holds(principal, Permission::RunsRead))
}

fn forbidden() -> OrreryError {
    ProtocolFault::new(ProtocolOnlyErrorCode::AuthForbidden, "Operation is not authorized").into()
}

fn unsupported() -> OrreryError {
    OrreryError::new(ErrorCode::NotSupported, "Operator projection is not available")
}

fn refused(message: impl Into<String>) -> OrreryError {
    ProtocolFault::new(ProtocolOnlyErrorCode::ProtocolMessage, message).into()
}

fn no_run() -> OrreryError {
    OrreryError::new(ErrorCode::RunNotFound, "Run is unavailable")
}

fn no_workflow() -> OrreryError {
    OrreryError::new(ErrorCode::WorkflowNotFound, "Workflow is unavailable")
}

fn no_artifact() -> OrreryError {
    OrreryError::new(ErrorCode::ArtifactMissing, "Artifact is unavailable")
}

/// `Buffer.byteLength(JSON.stringify(value))`
fn json_bytes<T: Serialize>(value: &T) -> usize {
    string::byte_len(&stringify(value))
}

/// The HMAC-SHA256 of a text. A key can have any length.
fn hmac(key: &[u8], text: &str) -> Vec<u8> {
    let mut mac = match Hmac::<Sha256>::new_from_slice(key) {
        Ok(mac) => mac,
        Err(error) => unreachable!("HMAC takes a key of any length: {error}"),
    };
    mac.update(string::to_utf8(text).as_bytes());
    mac.finalize().into_bytes().to_vec()
}

/// `createHmac("sha256", key).update(text).digest("base64url")`: what only a holder of the key can make.
pub fn keyed_digest(key: &[u8], text: &str) -> String {
    buffer::to_base64url(&hmac(key, text))
}

/// What a revision is of. The digest takes its label, such as `operator-run-revision`, so that the revisions of
/// different collections stay apart. The label is public: a revision is no signature.
#[derive(Clone, Copy)]
pub enum RevisionOf {
    Document,
    Input,
    Run,
    Workspace,
}

impl fmt::Display for RevisionOf {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Document => "operator-document-revision",
            Self::Input => "operator-input-revision",
            Self::Run => "operator-run-revision",
            Self::Workspace => "operator-workspace-revision",
        })
    }
}

/// A digest of what a revision covers.
pub fn revision_digest<T: Serialize + ?Sized>(of: RevisionOf, value: &T) -> String {
    hex::encode(hmac(of.to_string().as_bytes(), &stringify(value)))
}

#[derive(Serialize, Deserialize)]
struct Cursor {
    binding: String,
    revision: String,
    offset: i64,
}

/// A row that a page holds, to check again before the page goes out.
struct Projected {
    before: OperatorRow,
    /// The signature of the row with its boundary, where the page has those.
    after: Option<String>,
}

pub struct OperatorReadModel {
    options: OperatorReadOptions,
    /// A restart deliberately invalidates cursors. This key is not an admission ledger.
    cursor_key: Vec<u8>,
}

impl OperatorReadModel {
    pub fn new(options: OperatorReadOptions) -> Result<Self> {
        let cursor_key = options
            .cursor_key
            .clone()
            .unwrap_or_else(|| random_bytes::<32>().to_vec());
        if cursor_key.len() < 32 {
            return Err(OrreryError::new(
                ErrorCode::ConfigInvalid,
                "Operator cursor key is too short",
            ));
        }
        Ok(OperatorReadModel { options, cursor_key })
    }

    fn stamp(&self) -> String {
        self.options.clock.iso_now()
    }

    async fn principal(&self, allowed: impl Fn(&Principal) -> bool) -> Result<Principal> {
        let principal = (self.options.current)().await?;
        let verified = principal.credential_id.as_ref().is_some_and(|id| !id.is_empty());
        if principal.kind != PrincipalKind::Credential || !verified {
            let message = "A verified credential is required";
            return Err(ProtocolFault::new(ProtocolOnlyErrorCode::AuthRequired, message).into());
        }
        if !allowed(&principal) {
            return Err(forbidden());
        }
        Ok(principal)
    }

    async fn unchanged(&self, principal: &Principal, allowed: impl Fn(&Principal) -> bool) -> Result<()> {
        let latest = self.principal(allowed).await?;
        let same = latest.id == principal.id
            && stringify(&latest.scope) == stringify(&principal.scope)
            && sorted_permissions(&latest) == sorted_permissions(principal);
        if same { Ok(()) } else { Err(forbidden()) }
    }

    fn target(&self, target: &OperatorTarget) -> Result<()> {
        if *target == self.options.target {
            return Ok(());
        }
        Err(OrreryError::new(
            ErrorCode::RunState,
            "Target changed; discover the deployment again",
        ))
    }

    async fn allows_run(&self, principal: &Principal, run_id: &str) -> Result<bool> {
        (self.options.allows_run)(principal, run_id).await
    }

    pub async fn discover(&self) -> Result<OperatorDiscovery> {
        let options = &self.options;
        let principal = self.principal(|_| true).await?;
        let all = (options.operations)(&principal);
        let all: Vec<&str> = all.iter().map(String::as_str).collect();
        let mut scope = to_value(&principal.scope);
        let held = principal.permissions.iter().filter(|held| holds(&principal, **held));
        let held: Vec<&str> = held.map(|held| held.as_str()).collect();
        // As the operations below: what an earlier client has room for, and the full set beside it (#2539).
        scope["permissions"] = json!(legacy_permissions(&held));
        scope["allPermissions"] = json!(held);
        let shown = options.collections.keys().filter(|collection| {
            may_read(&principal, **collection)
                && (options.coordinator_reads || !is_coordinator_collection(**collection))
        });
        let mut discovery = json!({
            "target": options.target,
            "protocol": options.protocol,
            LEGACY_VERSION_FIELD: options.orrery_version,
            "orreryVersion": options.orrery_version,
            "principalId": principal.id,
            "authentication": "credential",
            "scope": scope,
            // A complete legacy set for clients before 2.37, and the full set beside it (#1378).
            "operations": legacy_operations(&all),
            "allOperations": all,
            "asOf": self.stamp(),
            "collections": shown.collect::<Vec<_>>(),
        });
        let host_readings = host_reading_methods_of(&all);
        if !host_readings.is_empty() {
            discovery["hostReadingMethods"] = json!(host_readings);
        }
        Ok(OperatorDiscovery::parse(&discovery)?)
    }

    /// `raw` is what the caller sent.
    pub async fn page(&self, raw: &Json) -> Result<OperatorBoundaryPageResult> {
        let options = &self.options;
        // Operation authorization precedes schema diagnostics; collection is a closed routing discriminant.
        let principal = self.principal(|_| true).await?;
        let collection = raw.get("collection").and_then(Json::as_str);
        let collection = collection.and_then(OperatorCollection::parse).ok_or_else(forbidden)?;
        let allowed = |latest: &Principal| may_read(latest, collection);
        if !allowed(&principal) {
            return Err(forbidden());
        }
        // A plan collection's rows are its plan's, which the principal may read (`may_read` above).
        let sees_plan = is_plan_collection(collection) || holds(&principal, Permission::PlanRead);
        let params = OperatorPageParams::parse(raw)?;
        self.target(&params.target)?;
        self.filters(&params)?;
        // Inputs across every run the caller can see are a 2.84 read (#1882).
        let across_runs = collection == OperatorCollection::Inputs && options.coordinator_reads;
        if is_scoped(collection) && params.run_id.is_none() && !across_runs {
            return Err(refused("This collection requires runId"));
        }
        if let Some(run_id) = &params.run_id
            && !self.allows_run(&principal, run_id).await?
        {
            return Err(no_run());
        }
        if let Some(workflow_id) = &params.workflow_id
            && !workflow_allowed(&principal.scope, workflow_id)
        {
            return Err(no_workflow());
        }
        if matches!(collection, OperatorCollection::Graph | OperatorCollection::Workflows)
            && params.workflow_id.is_none()
            && params.run_id.is_none()
            && !principal.scope.workflows.is_all()
        {
            return Err(refused("A scoped workflow read requires workflowId"));
        }
        let open = options.collections.get(&collection).ok_or_else(unsupported)?;
        let filter = OperatorPageParams {
            cursor: None,
            limit: 0,
            ..params.clone()
        };
        let binding = self.sign(&stringify(&json!([
            principal.id,
            principal.scope,
            sorted_permissions(&principal),
            filter,
        ])));
        let runs_or_inputs = matches!(collection, OperatorCollection::Runs | OperatorCollection::Inputs);
        let boundary = options.boundary.as_deref();
        let boundary = boundary.filter(|_| params.run_id.is_some() && runs_or_inputs);
        let boundary_revision = match boundary {
            Some(boundary) => Some(boundary.revision(&params).await?),
            None => None,
        };
        let mut snapshot = open(params.clone(), principal.clone()).await?;
        let revision = match &boundary_revision {
            Some(boundary) => self.sign(&stringify(&json!([snapshot.revision, boundary]))),
            None => snapshot.revision.clone(),
        };
        let empty = OperatorBoundaryPageResult {
            target: options.target.clone(),
            items: Vec::new(),
            as_of: self.stamp(),
            revision: revision.clone(),
            next_cursor: None,
            truncated: false,
            restart_required: false,
        };
        let restart = || OperatorBoundaryPageResult {
            restart_required: true,
            ..empty.clone()
        };
        let mut after = -1;
        if let Some(cursor) = &params.cursor {
            match self.decode(cursor) {
                Some(cursor) if cursor.binding == binding && cursor.revision == revision => after = cursor.offset,
                _ => {
                    self.unchanged(&principal, allowed).await?;
                    return Ok(restart());
                }
            }
        }
        // Budget includes JSON escaping and worst-case MCP text/structured duplication.
        let budget = (OPERATOR_MAX_RESULT_BYTES as usize - 4096) / 3;
        let mut size = json_bytes(&empty);
        let mut result = empty.clone();
        let mut projected = Vec::new();
        let mut visible = -1;
        while let Some(original) = snapshot.rows.try_next().await? {
            let Some(before) = self.project(&principal, &original, sees_plan).await? else {
                continue;
            };
            let after_row = match boundary {
                Some(boundary) => self.boundary(boundary, &params, &before, &principal).await?,
                None => OperatorBoundaryRow::parse(&to_value(&before))?,
            };
            let signature = boundary.map(|_| self.sign(&stringify(&after_row)));
            let row = bound_row(after_row);
            visible += 1;
            if visible <= after {
                continue;
            }
            size += json_bytes(&row) + usize::from(!result.items.is_empty());
            if result.items.len() as i64 == params.limit || size > budget {
                result.next_cursor = Some(self.encode(&Cursor {
                    binding,
                    revision,
                    offset: visible - 1,
                }));
                result.truncated = true;
                break;
            }
            result.items.push(row);
            projected.push(Projected {
                before,
                after: signature,
            });
        }
        // Recheck original public rows and the independently pinned projection after awaited work.
        let mut changed = false;
        for Projected { before, after } in &projected {
            if self.project(&principal, before, sees_plan).await?.as_ref() != Some(before) {
                return Err(forbidden());
            }
            if let Some(boundary) = boundary {
                let row = self.boundary(boundary, &params, before, &principal).await?;
                changed |= Some(self.sign(&stringify(&row))) != *after;
            }
        }
        if let Some(boundary) = boundary {
            changed |= Some(boundary.revision(&params).await?) != boundary_revision;
        }
        changed |= snapshot.current_revision().await? != snapshot.revision;
        // This also covers revocation during the final awaited checks.
        self.unchanged(&principal, allowed).await?;
        Ok(if changed { restart() } else { result })
    }

    /// The 2.84 collections and filters: each only where it applies, and none with the flag off.
    fn filters(&self, params: &OperatorPageParams) -> Result<()> {
        let coordinator = self.options.coordinator_reads;
        let collection = params.collection;
        let given = to_value(params);
        if is_coordinator_collection(collection) {
            if !coordinator {
                return Err(unsupported());
            }
            // Run and workflow filters, which the workspace collections of 2.84 do not take.
            for key in ["runId", "workflowId", "workflowVersion", "stepRunId", "requestId"] {
                if given.get(key).is_some() {
                    return Err(refused(format!("This collection does not take {key}")));
                }
            }
            let of_a_plan = matches!(collection, OperatorCollection::PlanItems | OperatorCollection::Schedule);
            if of_a_plan && params.plan_id.is_none() {
                return Err(refused("This collection requires planId"));
            }
        }
        for (key, collections) in OPERATOR_PAGE_FILTERS_2_84 {
            if given.get(*key).is_some() && (!coordinator || !collections.contains(&collection)) {
                return Err(refused(format!("This collection does not take {key}")));
            }
        }
        Ok(())
    }

    async fn boundary(
        &self,
        reads: &dyn BoundaryReads,
        params: &OperatorPageParams,
        before: &OperatorRow,
        principal: &Principal,
    ) -> Result<OperatorBoundaryRow> {
        let declaration = reads.declared_revision_action_id(params, before.clone()).await?;
        let after = reads.row(params, before.clone()).await?;
        let mut projection = json!({ "params": params, "before": before, "after": after });
        if let Some(declaration) = declaration {
            projection["declaredRevisionActionId"] = declaration.into();
        }
        let invalid = || refused("Invalid operator boundary projection");
        let parsed = OPERATOR_BOUNDARY_PROJECTION_SCHEMA.safe_parse(&projection);
        let parsed: OperatorBoundaryProjection = from_value(parsed.map_err(|_| invalid())?).map_err(|_| invalid())?;
        // Strong views are never released to an input-only viewer, even if a provider misbehaves.
        let strong = holds(principal, Permission::InputsAnswer) && holds(principal, Permission::RunsControl);
        if parsed.after.revision_state.is_some() && !strong {
            return Err(forbidden());
        }
        Ok(parsed.after)
    }

    /// The row as this principal may see it. `None` for a row it may not see at all.
    async fn project(
        &self,
        principal: &Principal,
        input: &OperatorRow,
        sees_plan: bool,
    ) -> Result<Option<OperatorRow>> {
        // Strip future/raw fields first. This is an allowlist, never ad-hoc config redaction.
        let mut row = OperatorRow::parse(&to_value(input))?;
        row.expected_boundary = None;
        if let Some(live) = &row.live
            && (Some(&live.target.run_id) != row.run_id.as_ref()
                || Some(&live.target.step_run_id) != row.step_run_id.as_ref()
                || live.target.request_id != row.id)
        {
            return Err(OrreryError::new(
                ErrorCode::RunState,
                "Input projection has inconsistent identity",
            ));
        }
        if let Some(run_id) = &row.run_id
            && !self.allows_run(principal, run_id).await?
        {
            return Ok(None);
        }
        if let Some(workflow_id) = &row.workflow_id
            && (row.run_id.is_none() || row.kind == "item-workflow-default")
            && !workflow_allowed(&principal.scope, workflow_id)
        {
            return Ok(None);
        }
        for related in [&mut row.parent_run_id, &mut row.child_run_id] {
            if let Some(run_id) = related
                && !self.allows_run(principal, run_id).await?
            {
                *related = None;
            }
        }
        if !sees_plan {
            let asked = [
                "decision",
                "permission",
                "question",
                "human.requested",
                "human.answered",
            ];
            if !asked.contains(&row.kind.as_str()) {
                row.request_id = None;
            }
            row.work_item_id = None;
        }
        if !holds(principal, Permission::ArtifactsRead)
            && (row.kind == "artifact.recorded" || row.artifact_id.is_some())
        {
            return Ok(None);
        }
        if json_bytes(&row) > OPERATOR_ROW_BYTES as usize {
            let mut omitted = vec!["oversized-item".to_owned()];
            // An agent question loses its form and live target here, so it is answered in the app,
            // and says so, rather than reading as a question the operator could answer (#1133).
            omitted.extend(row.form.is_some().then(|| OPERATOR_QUESTION_IN_APP.to_owned()));
            let mut short = OperatorRow::new(row.id, row.kind);
            short.run_id = row.run_id;
            short.omitted = Some(omitted);
            return Ok(Some(short));
        }
        Ok(Some(row))
    }

    pub async fn config(&self, target: &OperatorTarget) -> Result<OperatorConfig> {
        let allowed = |principal: &Principal| holds(principal, Permission::ConfigRead);
        let principal = self.principal(allowed).await?;
        self.target(target)?;
        let status = self.options.config_status.as_ref().ok_or_else(unsupported)?;
        let mut config = to_value(&status().await?);
        self.unchanged(&principal, allowed).await?;
        config["target"] = to_value(&self.options.target);
        config["asOf"] = self.stamp().into();
        Ok(OperatorConfig::parse(&config)?)
    }

    /// `raw` is what the caller sent.
    pub async fn artifact(&self, raw: &Json) -> Result<OperatorArtifactResult> {
        let allowed = |principal: &Principal| holds(principal, Permission::ArtifactsRead);
        let principal = self.principal(allowed).await?;
        let params = OperatorArtifactParams::parse(raw)?;
        self.target(&params.target)?;
        if !holds(&principal, Permission::RunsRead) || !self.allows_run(&principal, &params.run_id).await? {
            return Err(no_artifact());
        }
        let artifacts = self.options.artifacts.as_deref().ok_or_else(unsupported)?;
        let is_the_runs =
            async || Ok::<_, OrreryError>(artifacts.run(&params.artifact_id).await?.as_ref() == Some(&params.run_id));
        if !is_the_runs().await? {
            return Err(no_artifact());
        }
        let read = artifacts
            .get(&params.run_id, &params.artifact_id, params.max_bytes)
            .await?;
        let mut row = OperatorRow::new(read.artifact.id.clone(), "artifact".to_owned());
        row.run_id = Some(params.run_id.clone());
        row.version = Some(read.artifact.version);
        row.size = Some(read.artifact.size);
        row.media_type = Some(read.artifact.media_type.clone());
        self.unchanged(&principal, allowed).await?;
        if !self.allows_run(&principal, &params.run_id).await? || !is_the_runs().await? {
            return Err(no_artifact());
        }
        let mut result = OperatorArtifactResult::new(self.options.target.clone(), row, self.stamp());
        match read.text {
            Some(text) if string::byte_len(&text) as i64 <= params.max_bytes => result.text = Some(text),
            _ => {
                result.omitted = Some(match read.omitted.map(|omitted| omitted.reason) {
                    Some(ArtifactOmittedReason::Binary) => OperatorArtifactResultOmitted::Binary,
                    Some(ArtifactOmittedReason::TooLarge) | None => OperatorArtifactResultOmitted::TooLarge,
                });
            }
        }
        Ok(result)
    }

    fn sign(&self, text: &str) -> String {
        keyed_digest(&self.cursor_key, text)
    }

    fn encode(&self, cursor: &Cursor) -> String {
        let body = buffer::to_base64url(string::to_utf8(&stringify(cursor)).as_bytes());
        format!("{body}.{}", self.sign(&body))
    }

    fn decode(&self, text: &str) -> Option<Cursor> {
        let (body, signature) = text.split_once('.').filter(|(_, rest)| !rest.contains('.'))?;
        let mut mac = Hmac::<Sha256>::new_from_slice(&self.cursor_key).ok()?;
        mac.update(string::to_utf8(body).as_bytes());
        let given = buffer::from_base64(signature);
        // More than one text decodes to the same bytes, and only the one that was given out is a cursor.
        if mac.verify_slice(&given).is_err() || buffer::to_base64url(&given) != signature {
            return None;
        }
        let text = String::from_utf8_lossy(&buffer::from_base64(body)).into_owned();
        let cursor: Cursor = from_value(parse(&text).ok()?).ok()?;
        (cursor.offset >= -1).then_some(cursor)
    }
}

fn sorted_permissions(principal: &Principal) -> Vec<&'static str> {
    let mut held: Vec<_> = principal.permissions.iter().map(|held| held.as_str()).collect();
    held.sort_unstable();
    held
}

fn bound_row(row: OperatorBoundaryRow) -> OperatorBoundaryRow {
    if json_bytes(&row) <= OPERATOR_ROW_BYTES as usize {
        return row;
    }
    let mut short = OperatorBoundaryRow::new(row.id, row.kind);
    short.run_id = row.run_id;
    short.omitted = Some(vec!["oversized-item".to_owned()]);
    short
}
