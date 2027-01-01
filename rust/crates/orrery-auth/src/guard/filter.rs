//! The resource check of one call, and what is taken out of its answer.

use std::collections::HashSet;
use std::rc::Rc;

use indexmap::IndexSet;
use orrery_base::{ErrorCode, Json, JsonObject, OrreryError, json};

use super::{
    Authorizer, Failure, Gate, GuardListScope, Guarded, Original, SCOPED_ATTEMPTS, denied, grants, run_hidden,
    sees_every_run, visibility_moved,
};
use crate::artifact_projection::{
    artifact_event, event_without_artifacts, journal_without_artifacts, run_without_artifacts,
};
use crate::audit::AuditTransport;
use crate::errors::{
    artifact_not_found, auth_forbidden, claim_not_found, input_not_found, media_not_found, plan_not_found,
    run_not_found, workflow_not_found, workspace_file_not_found,
};
use crate::method::{MethodContext, MethodTable};
use crate::operations::{OperationSpec, ResourceKind, capability_permissions, operation};
use crate::principal::{
    Permission, Principal, holds, holds_plan, plan_allowed, plans_restricted, runs_unrestricted, workflow_allowed,
};
use crate::resources::{RunAccessKind, RunFacts};
use orrery_js::json::from_value;
use orrery_protocol::runs::{RunsListPlace, is_after_runs_list_cursor, runs_list_cursor};
use orrery_protocol::{ArtifactFileRef, FileRef, MediaFileRef, WorkspaceFileRef};
use orrery_schema::fields::is_truthy;

/// Pages are read this long when a restricted list has to see everything to filter it.
const PAGE: usize = 500;

/// One guarded call, checked and about to be made.
pub(super) struct Call<'a> {
    pub authorizer: &'a Rc<Authorizer>,
    pub name: &'a str,
    pub spec: &'a OperationSpec,
    pub principal: &'a Principal,
    /// The unguarded table, for `runs.list` behind a store-wide artifact listing.
    pub table: &'a MethodTable,
    pub ctx: &'a MethodContext,
    pub original: Original,
    pub gate: Option<Gate>,
}

fn text<'a>(value: &'a Json, key: &str) -> Option<&'a str> {
    value.get(key).and_then(Json::as_str)
}

/// A param the method's schema requires.
fn required<'a>(params: &'a Json, key: &str) -> &'a str {
    text(params, key).unwrap_or_default()
}

/// Where a row is in `runs.list`'s order.
fn place(row: &Json) -> RunsListPlace<'_> {
    RunsListPlace {
        created_at: required(row, "createdAt"),
        id: required(row, "id"),
    }
}

/// A count param. A page may ask for as many as `Number.MAX_SAFE_INTEGER`.
fn count(params: &Json, key: &str) -> usize {
    let value = params.get(key).and_then(Json::as_i64).unwrap_or_default();
    usize::try_from(value).unwrap_or_default()
}

fn set(value: &mut Json, key: &str, to: impl Into<Json>) {
    if let Json::Object(fields) = value {
        fields.insert(key.to_owned(), to.into());
    }
}

fn with(value: &Json, changes: impl IntoIterator<Item = (&'static str, Json)>) -> Json {
    let mut value = value.clone();
    for (key, to) in changes {
        set(&mut value, key, to);
    }
    value
}

/// Take the list at `key` out of a result, to put back filtered.
fn take_list(result: &mut Json, key: &str) -> Vec<Json> {
    match result.get_mut(key).map(Json::take) {
        Some(Json::Array(items)) => items,
        _ => Vec::new(),
    }
}

fn retain(result: &mut Json, key: &str, keep: impl Fn(&Json) -> bool) {
    if let Some(Json::Array(items)) = result.get_mut(key) {
        items.retain(keep);
    }
}

/// Replace a failure with `code` by the canonical one.
fn rethrow_as(result: Guarded<Json>, code: ErrorCode, canonical: impl FnOnce() -> OrreryError) -> Guarded<Json> {
    match result {
        Err(Failure::Thrown(error)) if error.is(code) => Err(Failure::Thrown(canonical())),
        result => result,
    }
}

/// Whose a file ref (#2534) is.
struct FileOwner {
    run_id: Option<String>,
    /// What a ref of its kind that names nothing answers: a caller who may not see the run gets
    /// exactly that.
    missing: OrreryError,
}

impl Call<'_> {
    fn holds(&self, permission: Permission) -> bool {
        holds(self.principal, permission)
    }

    /// Restricted in its runs: a plan list alone narrows plans, which `plan` below checks.
    fn restricted(&self) -> bool {
        !runs_unrestricted(&self.principal.scope)
    }

    async fn original(&self, params: Json) -> Guarded<Json> {
        (self.original)(params).await
    }

    async fn allows(&self, run_id: &str, access: RunAccessKind) -> Guarded<bool> {
        Ok(self.authorizer.runs.allows(self.principal, run_id, access).await?)
    }

    async fn reads(&self, run_id: &str) -> Guarded<bool> {
        self.allows(run_id, RunAccessKind::Read).await
    }

    /// A restricted list is filtered inside the read model, through `list_scope`, before any
    /// hidden run's log is read (#367). Visibility is judged before the reads that build the
    /// rows, so every run the scope let through is judged again after them, against one read
    /// of ownership: if ownership changed in between (a `forget` correcting a root), the read
    /// is taken again, and after SCOPED_ATTEMPTS the call fails closed with a retryable
    /// RUN_STATE and nothing of what was read. Only a table that never applies the scope - a
    /// test's, or a method no read model answers yet - gets the filter-afterwards path below;
    /// `None` means "use it".
    async fn scoped(&self, params: &Json, scope: Option<&GuardListScope>) -> Guarded<Option<Json>> {
        let Some(scope) = scope else { return Ok(None) };
        for _ in 0..SCOPED_ATTEMPTS {
            scope.reset();
            let result = self.original(params.clone()).await?;
            if !scope.applied.get() {
                return Ok(None);
            }
            if scope.still_allowed().await? {
                return Ok(Some(result));
            }
        }
        denied(visibility_moved(), "list-visibility-changed")
    }

    pub async fn run(self, params: &Json, scope: Option<&GuardListScope>) -> Guarded<Json> {
        let restricted = self.restricted();
        if self.name == "hello" {
            return Ok(self.hello(self.original(params.clone()).await?));
        }
        // The second line behind `agents.list`'s own check (#1237): its pool fields are
        // configuration, so a caller without `config.read` never receives them.
        if self.name == "agents.list" && !self.holds(Permission::ConfigRead) {
            return Ok(without_pool_fields(self.original(params.clone()).await?));
        }

        match self.spec.resource {
            ResourceKind::Nothing | ResourceKind::Subscription => self.original(params.clone()).await,

            ResourceKind::PlanList => {
                let mut result = self.original(params.clone()).await?;
                let scope = &self.principal.scope;
                if plans_restricted(scope) {
                    // The model already skipped hidden plans (`plan_scope`); this is the second line, for a
                    // table that does not apply it.
                    let visible = |plan: &Json| plan_allowed(scope, required(plan, "id"), required(plan, "key"));
                    retain(&mut result, "plans", visible);
                }
                Ok(result)
            }

            ResourceKind::Plan => self.plan(params).await,

            ResourceKind::Search => {
                let named = text(params, "runId");
                if restricted {
                    // A caller limited to some runs searches one named run. Walking the store and asking
                    // run by run would read facts of hidden runs and spend this caller's deadline on
                    // them, so hidden work could change which visible hits are found and whether the
                    // answer says it was cut short. Workspace-wide search for a restricted caller waits
                    // for an authorization-scoped run catalog.
                    let Some(named) = named else {
                        return denied(auth_forbidden(), "search-needs-named-run");
                    };
                    // A run the caller cannot see answers as one with no matches, never as a refusal.
                    if !self.reads(named).await? {
                        return Ok(json!({ "hits": [], "scannedRuns": 0, "asOf": self.authorizer.clock.iso_now() }));
                    }
                }
                let mut result = self.original(params.clone()).await?;
                let artifacts = self.holds(Permission::ArtifactsRead);
                // A second line behind the scan's own scope; it never calls the resolver.
                retain(&mut result, "hits", |hit| {
                    let artifact = text(hit, "kind") == Some("artifact") || artifact_event(required(hit, "type"));
                    (artifacts || !artifact) && (!restricted || text(hit, "runId") == named)
                });
                Ok(result)
            }

            ResourceKind::Run => self.one_run(params).await,

            ResourceKind::RunList => {
                if !restricted {
                    return self.original(params.clone()).await;
                }
                match self.scoped(params, scope).await? {
                    Some(result) => Ok(result),
                    None => self.runs_list(params, &self.original).await,
                }
            }

            ResourceKind::InputList => {
                let from_scope = if restricted {
                    self.scoped(params, scope).await?
                } else {
                    None
                };
                let filter = restricted && from_scope.is_none();
                let mut result = match from_scope {
                    Some(result) => result,
                    None => self.original(params.clone()).await?,
                };
                let mut inputs = take_list(&mut result, "inputs");
                if filter {
                    inputs = self.visible(inputs, |input| text(input, "runId")).await?;
                }
                if !self.holds(Permission::ArtifactsRead) {
                    inputs.iter_mut().for_each(|input| set(input, "artifacts", json!([])));
                }
                let waiting = inputs.len();
                set(&mut result, "inputs", inputs);
                set(&mut result, "waiting", waiting);
                Ok(result)
            }

            ResourceKind::ClaimList => {
                if restricted && let Some(result) = self.scoped(params, scope).await? {
                    return Ok(result);
                }
                let mut result = self.original(params.clone()).await?;
                if restricted {
                    let claims = take_list(&mut result, "claims");
                    let owner = |claim: &Json| claim.get("owner")?.get("runId")?.as_str().map(str::to_owned);
                    let mut visible = Vec::new();
                    for claim in claims {
                        if self.reads(&owner(&claim).unwrap_or_default()).await? {
                            visible.push(claim);
                        }
                    }
                    set(&mut result, "claims", visible);
                }
                Ok(result)
            }

            ResourceKind::ArtifactList => {
                if !restricted {
                    return self.original(params.clone()).await;
                }
                // One named run is authorized whole, as before; the scope filters a store-wide listing.
                if params.get("runId").is_none()
                    && let Some(result) = self.scoped(params, scope).await?
                {
                    return Ok(result);
                }
                self.artifacts_list(params).await
            }

            ResourceKind::Artifact => {
                if !restricted {
                    return self.original(params.clone()).await;
                }
                let run_id = match text(params, "artifactId") {
                    Some(id) => self.authorizer.resolver().artifact_run(id).await?,
                    None => text(params, "runId").map(str::to_owned),
                };
                let visible = match run_id.filter(|run_id| !run_id.is_empty()) {
                    Some(run_id) => self.reads(&run_id).await?,
                    None => false,
                };
                if !visible {
                    return denied(artifact_not_found(params), "artifact-not-visible");
                }
                let result = self.original(params.clone()).await;
                rethrow_as(result, ErrorCode::ArtifactMissing, || artifact_not_found(params))
            }

            ResourceKind::File => {
                // What this kind needs, before anything is looked up (#2539). An unlisted kind is refused.
                let kind = params.get("ref").and_then(|named| text(named, "kind"));
                let needed = self.spec.ref_permissions.iter().find(|(of, _)| Some(*of) == kind);
                let Some((kind, needed)) = needed else {
                    return denied(auth_forbidden(), "file-kind-not-inventoried");
                };
                if let Some(lacking) = needed.iter().find(|p| !grants(self.principal, self.spec, **p)) {
                    return denied(auth_forbidden(), format!("missing-permission:{lacking}"));
                }
                // A workspace is read by a client over its own connection, never for a page, a hook or a
                // coordinator.
                let transport = self.ctx.binding.as_ref().map(|bound| bound.meta.transport);
                if *kind == WorkspaceFileRef::KIND
                    && !matches!(transport, Some(AuditTransport::Http | AuditTransport::Socket))
                {
                    return denied(auth_forbidden(), "workspace-file-transport");
                }
                if !restricted {
                    return self.original(params.clone()).await;
                }
                let FileOwner { run_id, missing } = self.file_owner(params.get("ref")).await?;
                let visible = match run_id.filter(|run_id| !run_id.is_empty()) {
                    Some(run_id) => self.reads(&run_id).await?,
                    None => false,
                };
                if !visible {
                    return denied(missing, "file-not-visible");
                }
                self.original(params.clone()).await
            }

            ResourceKind::Workflow => {
                // Linked documents are workspace resources, not made visible by owning a new run.
                // Work-item execution may settle the plan, so reading it alone is insufficient.
                if matches!(self.name, "runs.start" | "runs.admit") {
                    let reads = self.holds(Permission::PlanRead);
                    if params.get("requestId").is_some() && !reads {
                        return denied(auth_forbidden(), "linked-request-not-permitted");
                    }
                    if params.get("workItemId").is_some() && !(reads && self.holds(Permission::PlanWrite)) {
                        return denied(auth_forbidden(), "linked-work-item-not-permitted");
                    }
                }
                let workflow_id = required(params, self.spec.param.unwrap_or("workflowId"));
                if !workflow_allowed(&self.principal.scope, workflow_id) {
                    return denied(workflow_not_found(workflow_id), "workflow-not-in-scope");
                }
                let result = self.original(params.clone()).await;
                // A restricted principal never sees `known`: the not-found is rebuilt without it.
                if self.principal.scope.workflows.is_all() {
                    return result;
                }
                rethrow_as(result, ErrorCode::WorkflowNotFound, || workflow_not_found(workflow_id))
            }

            ResourceKind::WorkflowList => {
                let mut result = self.original(params.clone()).await?;
                let scope = &self.principal.scope;
                if !scope.workflows.is_all() {
                    retain(&mut result, "workflows", |workflow| {
                        workflow_allowed(scope, required(workflow, "id"))
                    });
                }
                Ok(result)
            }

            ResourceKind::Input => self.answer(params).await,

            ResourceKind::Claim => {
                if restricted {
                    let work_item_id = required(params, "workItemId");
                    let run_id = self.authorizer.resolver().claim_run(work_item_id).await?;
                    let visible = match run_id.filter(|run_id| !run_id.is_empty()) {
                        Some(run_id) => self.allows(&run_id, RunAccessKind::Act).await?,
                        None => false,
                    };
                    if !visible {
                        return denied(claim_not_found(work_item_id), "claim-not-visible");
                    }
                }
                self.original(params.clone()).await
            }
        }
    }

    async fn one_run(&self, params: &Json) -> Guarded<Json> {
        let (name, restricted) = (self.name, self.restricted());
        let run_id = required(params, "runId");
        // Reading a run may go through a borrowed audience; controlling or recovering it may not.
        let reading = matches!(self.spec.permission, Some(Permission::RunsRead | Permission::ArtifactsRead))
            // A principal participant's own inbox (#1890) is a read of the run.
            || matches!(name, "peers.inbox" | "peers.ack");
        let access = if reading {
            RunAccessKind::Read
        } else {
            RunAccessKind::Act
        };
        if restricted && !self.allows(run_id, access).await? {
            return run_hidden(run_id, "run-not-visible");
        }
        // A peer cancel changes the whole tree's mailbox, not the run named (#377 review): it
        // needs control of the root itself, so a grant over one run never reaches its parent's or
        // siblings' messages. Judged at the root today anyway; this keeps it so if grants narrow.
        if restricted
            && matches!(name, "peers.messages.cancel" | "peers.join" | "peers.send")
            && !self.controls_root(run_id).await?
        {
            return run_hidden(run_id, "peer-root-not-controlled");
        }
        let mut result = self.original(params.clone()).await;
        if restricted {
            result = rethrow_as(result, ErrorCode::RunNotFound, || run_not_found(run_id));
        }
        let mut result = result?;
        // A peer message's artifact references (#377): none without `artifacts.read`, and never
        // one naming a run the caller cannot read. The count stays the message's own.
        if name == "peers.messages.get" {
            return self.peer_message_refs(result).await;
        }
        if !self.holds(Permission::ArtifactsRead) {
            if name == "runs.get" {
                return Ok(run_without_artifacts(result));
            }
            if name == "runs.events" {
                // Retain scan cursors: even an entirely hidden page must allow forward/backward progress.
                let events = take_list(&mut result, "events");
                let kept = events
                    .into_iter()
                    .filter(|event| !artifact_event(required(event, "type")));
                let kept: Vec<Json> = kept.map(|event| event_without_artifacts(&event).into_owned()).collect();
                set(&mut result, "events", kept);
            }
        }
        Ok(result)
    }

    /// `hello` tells a principal about the methods and capabilities it may actually use.
    fn hello(&self, result: Json) -> Json {
        let (authorizer, principal) = (self.authorizer, self.principal);
        let Json::Object(mut hello) = result else { return result };
        let everything = Permission::ALL.iter().all(|p| holds(principal, *p));
        // The store's path on disk is the configuration's business, and so is the installation's.
        for key in ["storeDir", "deployment"] {
            if let Some(value) = hello.shift_remove(key)
                && self.holds(Permission::ConfigRead)
            {
                hello.insert(key.to_owned(), value);
            }
        }
        let told = |capability: &str| match capability {
            "inputs.revise" | "inputs.replaceRevision" => {
                self.holds(Permission::InputsAnswer) && self.holds(Permission::RunsControl)
            }
            "operator.artifact" => self.holds(Permission::ArtifactsRead) && self.holds(Permission::RunsRead),
            "inputs.revisionPending" => self.holds(Permission::RunsRead),
            // Operator capabilities name individual methods; every operation grant is required.
            c if c.starts_with("operator.") && operation(c).is_some_and(|spec| spec.permission.is_some()) => {
                authorizer.permitted(principal, c)
            }
            // A plan-scoped principal is told about the plan methods it may call for its plans.
            "plan.read" => holds_plan(principal, Permission::PlanRead),
            "plan.write" => holds_plan(principal, Permission::PlanWrite),
            c => match capability_permissions(c) {
                Some(needs) => needs.iter().any(|p| holds(principal, *p)),
                None => everything,
            },
        };
        let mut keep = |key: &str, keep: &dyn Fn(&str) -> bool| {
            if let Some(Json::Array(names)) = hello.get_mut(key) {
                names.retain(|name| name.as_str().is_some_and(keep));
            }
        };
        keep("capabilities", &told);
        for methods in ["methods", "hostReadingMethods"] {
            keep(methods, &|name| authorizer.permitted(principal, name));
        }
        Json::Object(hello)
    }

    /// `inputs.answer` - a decision, which is the thing this story most has to get right.
    ///
    /// A standing rule (`always`) is its own grant, checked first. Then the gate itself: the
    /// exact pending request, in a run the caller can see, inside the run the caller named if it
    /// named one. A request this check cannot place is the same not-found the control model gives for
    /// an id that names nothing. Stale state - already answered, run no longer waiting, an option
    /// that does not exist - is still the control model's to refuse, and it does, under the lease.
    async fn answer(&self, params: &Json) -> Guarded<Json> {
        let standing = params.get("always").is_some_and(|always| !always.is_null());
        if standing && !self.holds(Permission::PermissionsGrant) {
            return denied(auth_forbidden(), "missing-permission:permissions.grant");
        }
        if !self.restricted() {
            return self.original(params.clone()).await;
        }
        let request_id = required(params, "requestId");
        let named = text(params, "runId");
        let hidden = |reason: &str| denied(input_not_found(request_id, named), reason);
        if let Some(named) = named
            && !self.allows(named, RunAccessKind::Act).await?
        {
            return hidden("input-run-not-visible");
        }
        match (self.authorizer.resolver().input_run(request_id).await?, named) {
            (Some(open), named) => {
                if !self.allows(&open, RunAccessKind::Act).await? {
                    return hidden("input-not-visible");
                }
                if let Some(named) = named
                    && !self.authorizer.runs.within(&open, named).await
                {
                    return hidden("input-run-mismatch");
                }
            }
            // Not open, and no run to scope the search to: the control model would search the whole
            // store and might name a run this caller cannot see. Answered gates in a visible run are
            // still reported precisely when the caller passes that run's id.
            (None, None) => return hidden("input-not-open"),
            (None, Some(_)) => {}
        }
        self.original(params.clone()).await
    }

    /// The plan methods (#366). A plan outside a plan-scoped principal's scope is the not-found a
    /// plan that does not exist gets, by id or by key, before the model reads anything. Inside a
    /// visible plan, a principal is not shown the id of a run it could not read with `runs.read`
    /// (the grant and its run scope, both): an item's `runId` and `claim` are omitted, and the
    /// journal drops those ids from its entries and summaries. `schedule.explain` asks before it
    /// reads an item's run (`plan_run_visible`). Plan structure - items, edges, risks, decisions - is
    /// the plan's, and a principal that may see the plan sees all of it (per-item access is not a goal).
    async fn plan(&self, params: &Json) -> Guarded<Json> {
        let plan_id = required(params, "planId");
        let redact = !sees_every_run(self.principal);
        if !self.authorizer.plan_visible(self.principal, plan_id).await {
            return denied(plan_not_found(plan_id), "plan-not-visible");
        }
        let mut result = self.original(params.clone()).await?;
        if self.name == "journal.list" {
            if !self.holds(Permission::ArtifactsRead) {
                result = journal_without_artifacts(result);
            }
            if redact {
                result = self.journal_without_hidden_runs(result).await?;
            }
        }
        if self.name == "items.list" && redact {
            let mut items = Vec::new();
            for item in take_list(&mut result, "items") {
                items.push(self.item_without_hidden_runs(item).await?);
            }
            set(&mut result, "items", items);
        }
        Ok(result)
    }

    async fn sees_run(&self, run_id: &str) -> Guarded<bool> {
        Ok(self.authorizer.sees_run(self.principal, run_id).await?)
    }

    async fn item_without_hidden_runs(&self, item: Json) -> Guarded<Json> {
        let Json::Object(mut item) = item else { return Ok(item) };
        let run_id = item.shift_remove("runId");
        if let Some(claim) = item.shift_remove("claim")
            && self.sees_run(required(&claim, "runId")).await?
        {
            item.insert("claim".to_owned(), claim);
        }
        if let Some(run_id) = run_id
            && self.sees_run(run_id.as_str().unwrap_or_default()).await?
        {
            item.insert("runId".to_owned(), run_id);
        }
        Ok(Json::Object(item))
    }

    /// Every run id a journal page names, in `runId` fields wherever they sit (origins, entity
    /// origins, dispatch payloads, a work item and its updates) and in the summary a payload's
    /// JSON can carry. A hidden one's field is removed, and its text in a summary is replaced.
    async fn journal_without_hidden_runs(&self, mut page: Json) -> Guarded<Json> {
        let mut named = IndexSet::new();
        for entry in page.get("entries").and_then(Json::as_array).into_iter().flatten() {
            collect_run_ids(entry, &mut named);
        }
        let mut hidden = IndexSet::new();
        for run_id in named {
            if !self.sees_run(&run_id).await? {
                hidden.insert(run_id);
            }
        }
        if hidden.is_empty() {
            return Ok(page);
        }
        let entries = take_list(&mut page, "entries").into_iter().map(|mut entry| {
            remove_run_ids(&mut entry, &hidden);
            if let Some(summary) = text(&entry, "summary") {
                let summary = hidden
                    .iter()
                    .fold(summary.to_owned(), |text, id| text.replace(id, "(hidden run)"));
                set(&mut entry, "summary", summary);
            }
            entry
        });
        let entries: Vec<Json> = entries.collect();
        set(&mut page, "entries", entries);
        Ok(page)
    }

    async fn runs_list(&self, params: &Json, original: &Original) -> Guarded<Json> {
        // Visibility first, on plain rows: the operations facts (the log's tail, the lease) are
        // read only for the rows this principal is then shown, never for a hidden run (#340).
        // The cursor is applied here, after visibility, so it walks the rows this caller sees.
        let mut plain = params.clone();
        if let Json::Object(fields) = &mut plain {
            fields.shift_remove("operations");
            fields.shift_remove("cursor");
        }
        let mut rows = Vec::new();
        let mut seen = HashSet::new();
        let mut offset = 0;
        let mut last = loop {
            let mut page = original(with(&plain, [("limit", PAGE.into()), ("offset", offset.into())])).await?;
            let runs = take_list(&mut page, "runs");
            offset += runs.len();
            let done = runs.is_empty() || offset >= count(&page, "total");
            for row in runs {
                let id = required(&row, "id").to_owned();
                if !seen.insert(id.clone()) {
                    continue;
                }
                // A root nobody started may borrow its readers from another run (#1402), which only its
                // `run.created` says; a row cannot, so such a root is resolved from its log instead.
                let parent_run_id = text(&row, "parentRunId").map(str::to_owned);
                if parent_run_id.is_some() || row.get("startedBy").is_some() {
                    let started_by = row
                        .get("startedBy")
                        .and_then(|by| text(by, "principalId"))
                        .map(str::to_owned);
                    let facts = RunFacts {
                        workflow_id: required(&row, "workflowId").to_owned(),
                        parent_run_id,
                        dry_run: is_truthy(&row, "dryRun"),
                        started_by,
                        audience_run_id: None,
                    };
                    self.authorizer.runs.learn(&id, facts);
                }
                rows.push(row);
            }
            if done {
                break page;
            }
        };
        let visible = self.visible(rows, |row| text(row, "id")).await?;
        let total = visible.len();
        let after: Vec<Json> = match text(params, "cursor") {
            None => visible,
            Some(cursor) => visible
                .into_iter()
                .filter(|row| is_after_runs_list_cursor(place(row), cursor))
                .collect(),
        };
        let start = count(params, "offset");
        let whole = after.len();
        let mut page: Vec<Json> = after.into_iter().skip(start).take(count(params, "limit")).collect();
        let next_cursor = match page.last() {
            Some(row) if start + page.len() < whole => Some(runs_list_cursor(place(row))),
            _ => None,
        };
        if params.get("operations").and_then(Json::as_bool) == Some(true) && !page.is_empty() {
            let ids: Vec<Json> = page.iter().filter_map(|row| row.get("id").cloned()).collect();
            let request = with(
                &plain,
                [
                    ("runIds", ids.into()),
                    ("operations", true.into()),
                    ("offset", 0.into()),
                    ("limit", page.len().into()),
                ],
            );
            let mut detailed = original(request).await?;
            for row in take_list(&mut detailed, "runs") {
                // A row that moved out of the filter between the two reads keeps its plain form.
                if let Some(own) = page.iter_mut().find(|own| own.get("id") == row.get("id")) {
                    *own = row;
                }
            }
        }
        if let Json::Object(fields) = &mut last {
            fields.shift_remove("nextCursor");
        }
        set(&mut last, "runs", page);
        set(&mut last, "total", total);
        if let Some(next_cursor) = next_cursor {
            set(&mut last, "nextCursor", next_cursor);
        }
        Ok(last)
    }

    /// `artifacts.list` for a restricted principal. `ArtifactView` does not carry its run, so a
    /// store-wide listing is rebuilt from the runs the principal can see, one run at a time, in
    /// the read model's own order (name, version, id).
    async fn artifacts_list(&self, params: &Json) -> Guarded<Json> {
        if let Some(run_id) = text(params, "runId") {
            let visible = self.reads(run_id).await?;
            let mut page = self.original(params.clone()).await?;
            if !visible {
                // The same answer a run with no artifacts - or no existence - gets.
                set(&mut page, "artifacts", json!([]));
                set(&mut page, "total", 0);
            }
            return Ok(page);
        }
        let mut as_of: Json = self.authorizer.clock.iso_now().into();
        let Some(runs_list) = self.table.get("runs.list") else {
            return Ok(json!({ "artifacts": [], "total": 0, "asOf": as_of }));
        };
        let (handle, ctx, gate) = (runs_list.handle.clone(), self.ctx.clone(), self.gate.clone());
        let list: Original = Rc::new(move |params| {
            let (handle, ctx, gate) = (handle.clone(), ctx.clone(), gate.clone());
            Box::pin(async move {
                if let Some(gate) = gate {
                    gate()?;
                }
                Ok(handle(params, ctx).await?)
            })
        });
        // `Number.MAX_SAFE_INTEGER`: every run there is.
        let every = json!({ "offset": 0, "limit": 9_007_199_254_740_991_i64 });
        let mut listed = self.runs_list(&every, &list).await?;
        let mut rows = Vec::new();
        for run in take_list(&mut listed, "runs") {
            let run_id = required(&run, "id");
            let mut offset = 0;
            loop {
                let request = with(
                    params,
                    [
                        ("runId", run_id.into()),
                        ("limit", PAGE.into()),
                        ("offset", offset.into()),
                    ],
                );
                let mut page = self.original(request).await?;
                let artifacts = take_list(&mut page, "artifacts");
                offset += artifacts.len();
                let done = artifacts.is_empty() || offset >= count(&page, "total");
                rows.extend(artifacts);
                if done {
                    as_of = page.get("asOf").cloned().unwrap_or(as_of);
                    break;
                }
            }
        }
        let compare =
            |a: &Json, b: &Json, key: &str| orrery_js::string::locale_compare(required(a, key), required(b, key));
        rows.sort_by(|a, b| {
            compare(a, b, "name")
                .then_with(|| count(a, "version").cmp(&count(b, "version")))
                .then_with(|| compare(a, b, "id"))
        });
        let total = rows.len();
        let page: Vec<Json> = rows
            .into_iter()
            .skip(count(params, "offset"))
            .take(count(params, "limit"))
            .collect();
        Ok(json!({ "artifacts": page, "total": total, "asOf": as_of }))
    }

    /// A peer message's artifact references are the sender's claims, not facts: `runId` may be left
    /// out or may name the wrong run. For a restricted caller each one is judged by the run that
    /// really holds the artifact, and by the run it claims when it claims one; an artifact the store
    /// does not place is withheld (#377 review).
    async fn peer_message_refs(&self, mut result: Json) -> Guarded<Json> {
        let Some(message) = result.get_mut("message") else {
            return Ok(result);
        };
        let mut kept = Vec::new();
        for reference in take_list(message, "artifactRefs") {
            if self.holds(Permission::ArtifactsRead)
                && (!self.restricted() || self.peer_ref_visible(&reference).await?)
            {
                kept.push(reference);
            }
        }
        // The count stays the message's own, as `peers.messages.list` shows it to the same caller: a
        // reader learns that references were withheld, never which.
        set(message, "artifactRefs", kept);
        Ok(result)
    }

    async fn controls_root(&self, run_id: &str) -> Guarded<bool> {
        match self.authorizer.runs.root(run_id).await {
            Some(root) => self.allows(&root.root_run_id, RunAccessKind::Act).await,
            None => Ok(false),
        }
    }

    async fn peer_ref_visible(&self, reference: &Json) -> Guarded<bool> {
        let owner = self
            .authorizer
            .resolver()
            .artifact_run(required(reference, "artifactId"))
            .await?;
        let Some(owner) = owner else { return Ok(false) };
        if !self.reads(&owner).await? {
            return Ok(false);
        }
        match text(reference, "runId") {
            Some(claimed) if claimed != owner => self.reads(claimed).await,
            _ => Ok(true),
        }
    }

    /// The run a file ref (#2534) belongs to.
    async fn file_owner(&self, reference: Option<&Json>) -> Guarded<FileOwner> {
        let read = reference.and_then(|reference| from_value::<FileRef>(reference.clone()).ok());
        match read {
            // The method's schema was checked before, so this is a table that has none.
            None => denied(auth_forbidden(), "file-ref-unreadable"),
            Some(FileRef::Artifact(ArtifactFileRef { artifact_id })) => Ok(FileOwner {
                run_id: self.authorizer.resolver().artifact_run(&artifact_id).await?,
                missing: artifact_not_found(&json!({ "artifactId": artifact_id })),
            }),
            // The caller named the run. Whether that run names the media is the resolver's to check.
            Some(FileRef::Media(MediaFileRef { run_id, media_id })) => Ok(FileOwner {
                missing: media_not_found(&run_id, &media_id),
                run_id: Some(run_id),
            }),
            Some(FileRef::Workspace(WorkspaceFileRef { run_id, .. })) => Ok(FileOwner {
                run_id: Some(run_id),
                missing: workspace_file_not_found(),
            }),
        }
    }

    async fn visible(&self, rows: Vec<Json>, run_of: impl Fn(&Json) -> Option<&str>) -> Guarded<Vec<Json>> {
        let mut out = Vec::new();
        for row in rows {
            // Only lists use it, so a read.
            if self.reads(run_of(&row).unwrap_or_default()).await? {
                out.push(row);
            }
        }
        Ok(out)
    }
}

/// Every string under a `runId` key, at any depth.
fn collect_run_ids(value: &Json, into: &mut IndexSet<String>) {
    match value {
        Json::Array(items) => items.iter().for_each(|item| collect_run_ids(item, into)),
        Json::Object(fields) => {
            for (key, value) in fields {
                match value {
                    Json::String(id) if key == "runId" => {
                        into.insert(id.clone());
                    }
                    value => collect_run_ids(value, into),
                }
            }
        }
        _ => {}
    }
}

/// Remove every `runId` field naming a hidden run. Nothing else changes.
fn remove_run_ids(value: &mut Json, hidden: &IndexSet<String>) {
    match value {
        Json::Array(items) => items.iter_mut().for_each(|item| remove_run_ids(item, hidden)),
        Json::Object(fields) => {
            fields.retain(|key, value| !(key == "runId" && value.as_str().is_some_and(|id| hidden.contains(id))));
            fields.values_mut().for_each(|value| remove_run_ids(value, hidden));
        }
        _ => {}
    }
}

/// `agents.list` as a caller without `config.read` sees it: no `pools`, no `inUse.remotes`.
fn without_pool_fields(mut result: Json) -> Json {
    let Json::Object(fields) = &mut result else {
        return result;
    };
    fields.shift_remove("pools");
    let slots: Option<JsonObject> = match fields.shift_remove("sessionSlots") {
        Some(Json::Object(slots)) => Some(slots),
        _ => None,
    };
    if let Some(mut slots) = slots {
        if let Some(Json::Object(in_use)) = slots.get_mut("inUse") {
            in_use.shift_remove("remotes");
        }
        fields.insert("sessionSlots".to_owned(), Json::Object(slots));
    }
    result
}
