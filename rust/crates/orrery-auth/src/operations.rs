//! The operation inventory: every method the daemon can answer, the permission it needs, the
//! resource it touches and whether a call is audited. This table *is* the permission matrix in
//! `docs/daemon-security.md`, and this crate's `operations` test holds the two to each other and to
//! every method the protocol package declares.
//!
//! Deny by default. A method that is not in this table is refused with `AUTH_FORBIDDEN` even
//! when a method table answers it, so a method added to the method table without a line here
//! cannot be reached by anyone until somebody decides who may call it. Reads are not exempt
//! and neither is anything that "only" reports a capability.

use std::collections::HashMap;
use std::sync::LazyLock;

use crate::principal::{MobilePermission, Permission};

/// Everything a `FileRef` of each kind needs, by the kind's name on the wire.
pub type RefPermissions = &'static [(&'static str, &'static [Permission])];

/// What a call is aimed at, which decides how the guard checks it (guard.rs).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResourceKind {
    /// `none`: nothing but the operation grant - a process-level or workspace-level method.
    Nothing,
    /// `params.runId` names a run the caller must be able to see.
    Run,
    /// A list over runs, filtered to what the caller can see, with counts recomputed.
    RunList,
    /// `params[param]` names a workflow the caller's scope must include.
    Workflow,
    WorkflowList,
    Artifact,
    ArtifactList,
    /// `params.ref` (a `FileRef`, #2534) names a record of a run the caller must be able to see;
    /// what the ref's kind says decides which run that is.
    File,
    /// A gate decision - the exact pending request and the run it belongs to.
    Input,
    InputList,
    /// The run holding a claim on `params.workItemId`.
    Claim,
    ClaimList,
    /// The socket's own subscribe/unsubscribe; notifications are gated one by one.
    Subscription,
    /// A scan across runs (#255). The guard hands the method the caller's read scope,
    /// so hidden runs are never opened and artifacts are read only with `artifacts.read`; it
    /// also filters the hits afterwards, and a named run the caller cannot see answers empty.
    Search,
    /// `params.planId` (an id or a key) names a plan the caller's plan scope must include
    /// (#366); run ids in the answer are withheld unless the caller can see the run.
    Plan,
    /// `plans.list`, filtered to the plans in the caller's plan scope.
    PlanList,
}

impl ResourceKind {
    pub fn as_str(self) -> &'static str {
        match self {
            ResourceKind::Nothing => "none",
            ResourceKind::Run => "run",
            ResourceKind::RunList => "run-list",
            ResourceKind::Workflow => "workflow",
            ResourceKind::WorkflowList => "workflow-list",
            ResourceKind::Artifact => "artifact",
            ResourceKind::ArtifactList => "artifact-list",
            ResourceKind::File => "file",
            ResourceKind::Input => "input",
            ResourceKind::InputList => "input-list",
            ResourceKind::Claim => "claim",
            ResourceKind::ClaimList => "claim-list",
            ResourceKind::Subscription => "subscription",
            ResourceKind::Search => "search",
            ResourceKind::Plan => "plan",
            ResourceKind::PlanList => "plan-list",
        }
    }
}

/// `mutation` and `decision` calls are written to the audit log with their outcome whether
/// they succeed or fail; every denial is written regardless of this.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AuditKind {
    Mutation,
    Decision,
}

#[derive(Clone, Copy, Debug)]
pub struct OperationSpec {
    /// The grant the call needs. `None`: any authenticated principal (hello, unsubscribe).
    pub permission: Option<Permission>,
    /// Additional operation grants, all required before parameter diagnostics and discovery.
    pub additional_permissions: &'static [Permission],
    /// For `File` (#2539): everything a ref of each kind needs, in place of `permission`, which names
    /// the grant of the kinds every release knows. Before the params are read the caller must hold all
    /// a kind needs, for at least one kind; then all of the kind it named. Every kind is listed, and
    /// one that is not listed is refused.
    pub ref_permissions: RefPermissions,
    pub resource: ResourceKind,
    /// For `Workflow`: which param names the workflow.
    pub param: Option<&'static str>,
    pub audit: Option<AuditKind>,
    /// A read of a run that is written to the audit log once it was answered, at most once a minute (#2544).
    pub audit_listing: bool,
    /// The method is reserved for a story that has not shipped; nothing registers it yet.
    pub reserved: bool,
    /// A device-audience operation (#472): only a device principal holding this mobile grant may
    /// call it, and `permission` is `None`. It is `mobile_operation(method)`, repeated here so the
    /// one inventory says who may call every method.
    pub mobile: Option<MobilePermission>,
}

impl OperationSpec {
    const fn and(mut self, more: &'static [Permission]) -> Self {
        self.additional_permissions = more;
        self
    }
    const fn by_ref(mut self, needed: RefPermissions) -> Self {
        self.ref_permissions = needed;
        self
    }
    const fn param(mut self, name: &'static str) -> Self {
        self.param = Some(name);
        self
    }
    const fn mutation(mut self) -> Self {
        self.audit = Some(AuditKind::Mutation);
        self
    }
    const fn audit_listing(mut self) -> Self {
        self.audit_listing = true;
        self
    }
    const fn decision(mut self) -> Self {
        self.audit = Some(AuditKind::Decision);
        self
    }
    const fn mobile(mut self, grant: MobilePermission) -> Self {
        self.mobile = Some(grant);
        self
    }
    const fn reserved(mut self) -> Self {
        self.reserved = true;
        self
    }
}

const fn anyone(resource: ResourceKind) -> OperationSpec {
    OperationSpec {
        permission: None,
        additional_permissions: &[],
        ref_permissions: &[],
        resource,
        param: None,
        audit: None,
        audit_listing: false,
        reserved: false,
        mobile: None,
    }
}

const fn needs(permission: Permission, resource: ResourceKind) -> OperationSpec {
    let mut spec = anyone(resource);
    spec.permission = Some(permission);
    spec
}

/// The audience fence's table (#472): every method a device credential may call, and the mobile
/// grant each needs. A device principal is refused every method that is not here, before its
/// params are read, whatever its record says; a principal that is not a device is refused every
/// method that is. It holds the pairing side, the read facade's five `mobile.*` reads, the feed
/// and renewal methods that came with protocol 2.122, the two push address methods (2.123), the
/// four command methods (2.124) and the two file methods (2.198).
pub const MOBILE_OPERATIONS: &[(&str, MobilePermission)] = &[
    ("devices.pairClaim", MobilePermission::Pair),
    ("devices.pairStatus", MobilePermission::Pair),
    ("mobile.session", MobilePermission::Read),
    ("mobile.runs", MobilePermission::Read),
    ("mobile.run", MobilePermission::Read),
    ("mobile.attention", MobilePermission::Read),
    ("mobile.artifact", MobilePermission::Read),
    ("mobile.watch", MobilePermission::Read),
    ("mobile.renew", MobilePermission::Read),
    // A push address (#475): besides `mobile.renew`, the only writes a read-only device holds, and
    // they write nothing but that device's own entry in the push address file.
    ("mobile.pushRegister", MobilePermission::Read),
    ("mobile.pushUnregister", MobilePermission::Read),
    // The command surface (#476, protocol 2.124). The fence admits a reading device; the facade
    // then requires the enrollment's `commands` policy, which only the owner sets, and each submit
    // a signature by the enrolled confirmation key. `mobile.command` stays unissued: the policy in
    // the registry is the one switch, so a credential copied before it changed gains nothing.
    ("mobile.catalog", MobilePermission::Read),
    ("mobile.commandPrepare", MobilePermission::Read),
    ("mobile.commandSubmit", MobilePermission::Read),
    ("mobile.commandGet", MobilePermission::Read),
    // A run's files (#2548, protocol 2.198). The facade decides about each file and each piece.
    ("mobile.fileStat", MobilePermission::Read),
    ("mobile.filePiece", MobilePermission::Read),
];

/// `MOBILE_OPERATIONS[method]`.
pub fn mobile_operation(method: &str) -> Option<MobilePermission> {
    MOBILE_OPERATIONS
        .iter()
        .find(|(name, _)| *name == method)
        .map(|(_, grant)| *grant)
}

/// `OPERATIONS[method]`.
pub fn operation(method: &str) -> Option<&'static OperationSpec> {
    static BY_NAME: LazyLock<HashMap<&'static str, &'static OperationSpec>> =
        LazyLock::new(|| OPERATIONS.iter().map(|(name, spec)| (*name, spec)).collect());
    BY_NAME.get(method).copied()
}

/// The method string reserved by #330 for preflight validation of launch inputs.
pub const WORKFLOWS_VALIDATE_INPUTS_OPERATION: &str = "workflows.validateInputs";

use Permission as P;
use ResourceKind as R;

/// What a file in a run's workspace needs.
pub const WORKSPACE_FILE_PERMISSIONS: &[P] = &[P::RunsRead, P::FilesRead];

/// What reading each kind of file needs. What a run recorded is the artifact grant's; a file in its
/// workspace, which nobody chose to record, needs a grant of its own beside seeing the run (#2539).
const FILE_REF_PERMISSIONS: RefPermissions = &[
    ("artifact", &[P::ArtifactsRead]),
    ("media", &[P::ArtifactsRead]),
    ("workspace", WORKSPACE_FILE_PERMISSIONS),
];

/// Every operation, in the order the TypeScript lists them. Look one up with [`operation`].
#[rustfmt::skip]
pub const OPERATIONS: &[(&str, OperationSpec)] = &[
    ("scopedPermissions.review", needs(P::PermissionsGrant, R::Nothing).and(&[P::InputsAnswer])),
    ("scopedPermissions.choose", needs(P::InputsAnswer, R::Nothing).decision()),
    ("scopedPermissions.inspect", needs(P::PermissionsGrant, R::Nothing)),
    ("scopedPermissions.cancel", needs(P::InputsAnswer, R::Nothing)),
    ("hello", anyone(R::Nothing)),
    ("operator.discover", anyone(R::Nothing)),
    // The closed collection discriminant selects a grant; OperatorReadModel checks it before diagnostics.
    ("operator.page", anyone(R::Nothing)),
    ("operator.hostResources", needs(P::HostTelemetryRead, R::Nothing)),
    ("operator.config", needs(P::ConfigRead, R::Nothing)),
    ("operator.preflight", needs(P::RunsStart, R::Nothing)),
    ("operator.artifact", needs(P::ArtifactsRead, R::Run)),
    // The daemon dashboard's reads (#2004, experimental flag `daemon-dashboard`): answered only with
    // the flag on. Like `operator.page`, any authenticated principal may call them and each part of
    // the answer checks its own grant in the facade (`runs.read`, `agents.read`,
    // `host.telemetry.read`): a part the caller lacks answers `forbidden`, never the call. Every
    // part is the caller's own guarded read, so its scope filter and recount are the guard's.
    ("dashboard.session", anyone(R::Nothing)),
    ("dashboard.overview", anyone(R::Nothing)),
    // Its rows (#2005), on the same terms: a part without its grant answers `forbidden`, and every
    // row comes from the caller's own guarded `runs.list`, `runs.get`, `inputs.list` or
    // `agents.list`. `dashboard.run` names a run, and its resource is `none` on purpose: the facade
    // reads the run through the caller's `runs.get`, so the run check, its audit record and its
    // not-found are that method's, and a second check here could only disagree with it.
    ("dashboard.runs", anyone(R::Nothing)),
    ("dashboard.run", anyone(R::Nothing)),
    ("dashboard.attention", anyone(R::Nothing)),
    ("dashboard.agents", anyone(R::Nothing)),
    // Its invalidations (#2007): the socket's own, like `subscribe`. Any authenticated principal
    // may watch; each invalidation is derived from a notification that passed `allowsNotification`
    // for that principal, so it names only what the caller's own reads would show changed.
    ("dashboard.watch", anyone(R::Subscription)),
    // A hub's members (#2012): any authenticated principal may ask; the facade shows members only
    // to an unrestricted scope, each part under its own grant, and `forbidden` to anyone else.
    ("dashboard.fleet", anyone(R::Nothing)),
    // A run's files (#2547): its one part checks `artifacts.read` in the facade, and each read behind
    // it is the caller's own, guarded as itself.
    ("dashboard.files", anyone(R::Nothing)),
    // The owner's dashboard methods (#2017): status and the browser sessions, by public id. Never a
    // browser session's (not in `dashboard/methods.ts`); a viewer or dashboard credential lacks the
    // grants. A revoke ends a session and leaves its credential as it was.
    ("dashboard.status", needs(P::ConfigRead, R::Nothing)),
    ("dashboard.sessions.list", needs(P::ConfigRead, R::Nothing)),
    ("dashboard.sessions.revoke", needs(P::ConfigWrite, R::Nothing).mutation()),
    // Approve-in-app sign-in (#2018): the waiting browsers, and approving (which issues a read-only
    // credential bound to that browser) or denying one. Never a browser session's; only on a
    // daemon that writes. The audit record of an approval names the credential id, never the code.
    // An approval transfers authority, so it needs `permissions.grant` (the grant for conferring
    // standing authority, which only the owner preset holds) as well as `config.write`; the handler
    // also requires every grant it issues and rechecks all of it right before it mints
    // (`signInIssuer` in dashboard/owner.ts). A denial issues nothing: `config.write` suffices.
    ("dashboard.signin.pending", needs(P::ConfigRead, R::Nothing)),
    ("dashboard.signin.approve", needs(P::PermissionsGrant, R::Nothing).and(&[P::ConfigWrite]).mutation()),
    ("dashboard.signin.deny", needs(P::ConfigWrite, R::Nothing).mutation()),
    // Authenticated production services retain current grant and exact-resource checks.
    // cancel/answer adapt into the existing guarded control methods after target validation.
    ("operator.submitRequest", needs(P::RunsStart, R::Nothing).and(&[P::PlanWrite]).mutation()),
    ("operator.admitRun", needs(P::RunsStart, R::Nothing).mutation()),
    ("operator.admission", needs(P::RunsStart, R::Nothing)),
    ("operator.reconcileAdmission", needs(P::RunsStart, R::Nothing).mutation()),
    ("operator.cancel", needs(P::RunsControl, R::Nothing).mutation()),
    ("operator.answer", needs(P::InputsAnswer, R::Nothing).decision()),
    // A read: the command's own grant and run access are checked on the claim it finds (#474).
    ("operator.commandStatus", needs(P::RunsRead, R::Nothing)),
    ("operator.continueRun", needs(P::RunsControl, R::Nothing).mutation()),
    ("operator.continuation", needs(P::RunsRead, R::Nothing)),
    ("operator.reconcileContinuation", needs(P::RunsControl, R::Nothing).mutation()),
    ("operator.revise", needs(P::InputsAnswer, R::Nothing).and(&[P::RunsControl]).decision()),
    // 2.86 (#1887; flag `coordinator`): target first, then the guarded run methods check the exact run.
    ("operator.liveSession", needs(P::RunsRead, R::Nothing)),
    ("operator.controlSession", needs(P::RunsControl, R::Nothing).and(&[P::RunsRead]).mutation()),
    ("runs.list", needs(P::RunsRead, R::RunList)),
    ("runs.get", needs(P::RunsRead, R::Run)),
    ("runs.events", needs(P::RunsRead, R::Run)),
    ("runs.recovery", needs(P::RunsRead, R::Run)),
    ("runs.dryRunReport", needs(P::RunsRead, R::Run)),
    ("search", needs(P::RunsRead, R::Search)),
    // Exact target checks live in the authenticated revision service, including after the input closes.
    ("inputs.revise", needs(P::InputsAnswer, R::Nothing).decision()),
    ("inputs.replaceRevision", needs(P::InputsAnswer, R::Nothing).mutation()),
    ("inputs.revisionPending", needs(P::RunsRead, R::Nothing)),
    ("inputs.list", needs(P::RunsRead, R::InputList)),
    ("claims.list", needs(P::RunsRead, R::ClaimList)),
    ("artifacts.list", needs(P::ArtifactsRead, R::ArtifactList)),
    ("artifacts.get", needs(P::ArtifactsRead, R::Artifact)),
    // A run's files as bytes (#2534, incubating flag `remote-files`): answered only with the flag on.
    // Every piece is a call of its own, so each is authorized as it is asked for.
    ("files.stat", needs(P::ArtifactsRead, R::File).by_ref(FILE_REF_PERMISSIONS)),
    ("files.read", needs(P::ArtifactsRead, R::File).by_ref(FILE_REF_PERMISSIONS)),
    // Which files a run has (#2544, same flag). Those in its workspace are withheld from a caller who
    // could not read them (`lists_workspace_files` in the guard).
    ("files.list", needs(P::ArtifactsRead, R::Run).audit_listing()),
    ("workflows.list", needs(P::WorkflowsRead, R::WorkflowList)),
    ("workflows.get", needs(P::WorkflowsRead, R::Workflow).param("id")),
    (WORKFLOWS_VALIDATE_INPUTS_OPERATION, needs(P::RunsStart, R::Workflow).param("workflowId").reserved()),
    ("requests.submit", needs(P::PlanWrite, R::Nothing).mutation()),
    ("requests.reconcile", needs(P::PlanWrite, R::Nothing).mutation()),
    ("requests.admission", needs(P::PlanWrite, R::Nothing)),
    ("requests.admissions", needs(P::PlanWrite, R::Nothing)),
    ("runs.admit", needs(P::RunsStart, R::Workflow).param("workflowId").mutation()),
    ("runs.continue", needs(P::RunsControl, R::Nothing).mutation()),
    ("continuations.get", needs(P::RunsRead, R::Nothing)),
    ("continuations.reconcile", needs(P::RunsControl, R::Nothing).mutation()),
    ("admissions.get", needs(P::RunsStart, R::Nothing)),
    ("admissions.find", needs(P::RunsStart, R::Nothing)),
    ("admissions.fence", needs(P::RunsStart, R::Workflow).param("workflowId").mutation()),
    ("admissions.reconcile", needs(P::RunsStart, R::Nothing).mutation()),
    ("runs.start", needs(P::RunsStart, R::Workflow).param("workflowId").mutation()),
    ("runs.resume", needs(P::RunsControl, R::Run).mutation()),
    ("runs.cancel", needs(P::RunsControl, R::Run).mutation()),
    ("runs.reviewEffect", needs(P::RunsControl, R::Run).mutation()),
    ("runs.restoreFiles", needs(P::RunsControl, R::Run).mutation()),
    // Live controls of a running step's agent session (#1144).
    ("runs.liveSession", needs(P::RunsRead, R::Run)),
    ("runs.controlSession", needs(P::RunsControl, R::Run).mutation()),
    // A checkpoint attempt is a new run of the source's workflow: the admission authority also
    // checks that workflow (and request/work item) like runs.admit, and the engine that the
    // caller started the source.
    ("runs.recover", needs(P::RunsStart, R::Run).mutation()),
    // `always` additionally needs `permissions.grant`; the guard checks it before anything else.
    ("inputs.answer", needs(P::InputsAnswer, R::Input).decision()),
    ("claims.release", needs(P::ClaimsRelease, R::Claim).mutation()),
    ("templates.get", needs(P::ConfigRead, R::Nothing)),
    ("templates.history", needs(P::ConfigRead, R::Nothing)),
    ("templates.validate", needs(P::ConfigRead, R::Nothing)),
    ("templates.preview", needs(P::ConfigRead, R::Nothing)),
    ("templates.variant", needs(P::ConfigWrite, R::Nothing).and(&[P::ConfigRead])),
    // A new template (#1379) derives source like a variant; templates.save writes it.
    ("templates.create", needs(P::ConfigWrite, R::Nothing).and(&[P::ConfigRead])),
    ("templates.delete", needs(P::ConfigWrite, R::Nothing).and(&[P::ConfigRead]).mutation()),
    ("templates.rename", needs(P::ConfigWrite, R::Nothing).and(&[P::ConfigRead]).mutation()),
    ("templates.save", needs(P::ConfigWrite, R::Nothing).and(&[P::ConfigRead]).mutation()),
    ("templates.publish", needs(P::ConfigWrite, R::Nothing).and(&[P::ConfigRead]).mutation()),
    // Workflow drafts (#180) edit workflow files under the configuration directory: reading one
    // is a configuration read, and opening, editing and publishing one are configuration writes.
    ("workflowDrafts.get", needs(P::ConfigRead, R::Nothing)),
    // A new workflow (#1373): listing the never-published drafts is a read; creating one writes a draft.
    ("workflowDrafts.listNew", needs(P::ConfigRead, R::Nothing)),
    ("workflowDrafts.create", needs(P::ConfigWrite, R::Nothing).and(&[P::ConfigRead]).mutation()),
    ("workflowDrafts.open", needs(P::ConfigWrite, R::Nothing).and(&[P::ConfigRead]).mutation()),
    ("workflowDrafts.apply", needs(P::ConfigWrite, R::Nothing).and(&[P::ConfigRead]).mutation()),
    ("workflowDrafts.undo", needs(P::ConfigWrite, R::Nothing).and(&[P::ConfigRead]).mutation()),
    ("workflowDrafts.redo", needs(P::ConfigWrite, R::Nothing).and(&[P::ConfigRead]).mutation()),
    ("workflowDrafts.review", needs(P::ConfigWrite, R::Nothing).and(&[P::ConfigRead])),
    ("workflowDrafts.publish", needs(P::ConfigWrite, R::Nothing).and(&[P::ConfigRead]).mutation()),
    // A dry run (#183) simulates the caller's draft and leaves a run tree behind: a draft write
    // that also needs the grant to start runs.
    ("workflowDrafts.dryRun", needs(P::ConfigWrite, R::Workflow).and(&[P::ConfigRead, P::RunsStart]).param("workflowId").mutation()),
    ("workflowDrafts.discard", needs(P::ConfigWrite, R::Nothing).and(&[P::ConfigRead]).mutation()),
    ("workflowDrafts.deleteWorkflow", needs(P::ConfigWrite, R::Nothing).and(&[P::ConfigRead]).mutation()),
    ("workflowDrafts.renameWorkflow", needs(P::ConfigWrite, R::Nothing).and(&[P::ConfigRead]).mutation()),
    ("config.get", needs(P::ConfigRead, R::Nothing)),
    ("config.apply", needs(P::ConfigWrite, R::Nothing).mutation()),
    // Every Save/validation receipt includes unredacted document bytes, even for an empty patch.
    // A write that changes judged (plain-language) rules also needs `permissions.grant`, as
    // `permissions.saveJudgedRule` does; `ConfigModel.set` checks it by content, under the lock (#701).
    ("config.set", needs(P::ConfigWrite, R::Nothing).and(&[P::ConfigRead]).mutation()),
    // Protocol 2.12 (#701): a saved plain-language rule is standing permission policy.
    ("permissions.saveJudgedRule", needs(P::PermissionsGrant, R::Nothing).and(&[P::ConfigWrite, P::ConfigRead]).mutation()),
    // A plan-scoped principal (#366) holds these for the plans its scope names, and only here.
    ("plans.list", needs(P::PlanRead, R::PlanList)),
    ("plan.get", needs(P::PlanRead, R::Plan)),
    ("items.list", needs(P::PlanRead, R::Plan)),
    ("schedule.get", needs(P::PlanRead, R::Plan)),
    ("schedule.explain", needs(P::PlanRead, R::Plan)),
    ("dependencies.list", needs(P::PlanRead, R::Plan)),
    ("risks.list", needs(P::PlanRead, R::Plan)),
    ("decisions.list", needs(P::PlanRead, R::Plan)),
    ("journal.list", needs(P::PlanRead, R::Plan)),
    ("dependencies.waive", needs(P::PlanWrite, R::Plan).decision()),
    ("decisions.decide", needs(P::PlanWrite, R::Plan).decision()),
    ("decisions.reopen", needs(P::PlanWrite, R::Plan).decision()),
    ("risks.update", needs(P::PlanWrite, R::Plan).decision()),
    ("agents.list", needs(P::AgentsRead, R::Nothing)),
    ("agents.ping", needs(P::AgentsPing, R::Nothing).mutation()),
    ("agents.detect", needs(P::AgentsRead, R::Nothing)),
    // Secret reference metadata (#336): never a value; filtered to the caller's grant.
    ("secrets.list", needs(P::SecretsRead, R::Nothing)),
    ("secrets.check", needs(P::SecretsRead, R::Nothing)),
    // Where the plain-language rule judge's setup stands (#701): no value, no key, read-only.
    ("judge.status", needs(P::ConfigRead, R::Nothing)),
    // Delegation remotes enrolled by the daemon that owns the workspace (#1206). The list names
    // credential ids and pinned fingerprints, never a token; enrolling pins host keys and saves or
    // has the remote issue a credential beside the config, which is a configuration write.
    ("remotes.list", needs(P::ConfigRead, R::Nothing)),
    // One remote with the binding an enrollment of it is checked against (#1229): no token either.
    ("remotes.binding", needs(P::ConfigRead, R::Nothing)),
    ("remotes.tailnetBinding", needs(P::ConfigRead, R::Nothing)),
    ("remotes.enroll", needs(P::ConfigWrite, R::Nothing).and(&[P::ConfigRead]).mutation()),
    // Project memory (#1397, experimental flag `project-memory`): answered only with the flag on.
    // The service decides who the caller is from its exact credential and filters what it may
    // see; these grants are workspace-wide and only an unrestricted scope holds them.
    ("memory.list", needs(P::MemoryRead, R::Nothing)),
    ("memory.get", needs(P::MemoryRead, R::Nothing)),
    ("memory.history", needs(P::MemoryRead, R::Nothing)),
    ("memory.add", needs(P::MemoryWrite, R::Nothing).mutation()),
    ("memory.supersede", needs(P::MemoryWrite, R::Nothing).mutation()),
    ("memory.pin", needs(P::MemoryWrite, R::Nothing).mutation()),
    ("memory.unpin", needs(P::MemoryWrite, R::Nothing).mutation()),
    ("memory.forget", needs(P::MemoryWrite, R::Nothing).mutation()),
    ("memory.digest", needs(P::MemoryRead, R::Nothing)),
    ("memory.accept", needs(P::MemoryWrite, R::Nothing).mutation()),
    ("memory.reject", needs(P::MemoryWrite, R::Nothing).mutation()),
    ("memory.undo", needs(P::MemoryWrite, R::Nothing).mutation()),
    ("memory.declinePin", needs(P::MemoryWrite, R::Nothing).mutation()),
    // The usage ledger (#345, incubating flag `usage-ledger`): answered only with the flag on. The
    // model sums only the runs the caller may see (`plan_run_visible`).
    ("usage.summary", needs(P::RunsRead, R::Nothing)),
    // Mobile devices (#472, experimental flag `mobile-companion`): answered only with the flag on.
    // Pairing, the inventory and revocation are the owner's; the claim and the status poll are
    // the phone's, under the pairing credential's one mobile grant (`MOBILE_OPERATIONS`).
    ("devices.pairBegin", needs(P::DevicesManage, R::Nothing).mutation()),
    ("devices.pairConfirm", needs(P::DevicesManage, R::Nothing).decision()),
    ("devices.list", needs(P::DevicesManage, R::Nothing)),
    ("devices.rename", needs(P::DevicesManage, R::Nothing).mutation()),
    ("devices.revoke", needs(P::DevicesManage, R::Nothing).mutation()),
    ("devices.setPolicy", needs(P::DevicesManage, R::Nothing).mutation()),
    ("devices.setMode", needs(P::DevicesManage, R::Nothing).mutation()),
    ("devices.pairClaim", anyone(R::Nothing).mutation().mobile(MobilePermission::Pair)),
    // Not audited per call: a phone polls it. Delivery of the credential is recorded by the model.
    ("devices.pairStatus", anyone(R::Nothing).mobile(MobilePermission::Pair)),
    // The mobile read facade (#472, protocol 2.121): an enrolled device's reads. `resource` is
    // `none` because the facade enforces the device's scope itself, row by row, and rechecks its
    // authority after each await (mobile-facade.ts). Reads, so not audited per call.
    ("mobile.session", anyone(R::Nothing).mobile(MobilePermission::Read)),
    ("mobile.runs", anyone(R::Nothing).mobile(MobilePermission::Read)),
    ("mobile.run", anyone(R::Nothing).mobile(MobilePermission::Read)),
    ("mobile.attention", anyone(R::Nothing).mobile(MobilePermission::Read)),
    ("mobile.artifact", anyone(R::Nothing).mobile(MobilePermission::Read)),
    // The device's own feed and credential renewal (#472, protocol 2.122). `mobile.watch` starts
    // the `mobile.invalidated` feed on a socket; each invalidation is authorized as it is sent
    // (`Authorizer.allowsMobileInvalidation`). `mobile.renew` replaces the device credential
    // against a signature by the enrolled device key, so it is audited as a mutation.
    ("mobile.watch", anyone(R::Nothing).mobile(MobilePermission::Read)),
    ("mobile.renew", anyone(R::Nothing).mutation().mobile(MobilePermission::Read)),
    // Push addresses (#475, protocol 2.123): the caller's own enrollment only, never one a
    // parameter names. Audited; the target names no token.
    ("mobile.pushRegister", anyone(R::Nothing).mutation().mobile(MobilePermission::Read)),
    ("mobile.pushUnregister", anyone(R::Nothing).mutation().mobile(MobilePermission::Read)),
    // Mobile commands (#476, protocol 2.124). Catalog, preparation and lookup change no run; a
    // submission is audited as a mutation here and again by the facade with its attribution.
    ("mobile.catalog", anyone(R::Nothing).mobile(MobilePermission::Read)),
    ("mobile.commandPrepare", anyone(R::Nothing).mobile(MobilePermission::Read)),
    ("mobile.commandSubmit", anyone(R::Nothing).mutation().mobile(MobilePermission::Read)),
    ("mobile.commandGet", anyone(R::Nothing).mobile(MobilePermission::Read)),
    // A run's files on a phone (#2548, protocol 2.198): reads, checked by the facade on every piece.
    ("mobile.fileStat", anyone(R::Nothing).mobile(MobilePermission::Read)),
    ("mobile.filePiece", anyone(R::Nothing).mobile(MobilePermission::Read)),
    // Peer collaboration's operator reads (#377, experimental flag `peer-collaboration`): answered
    // only with the flag on. `runId` names any run of the scope; access is its root run's, so a
    // hidden run answers RUN_NOT_FOUND and a message outside the scope PEER_NOT_FOUND, as missing ones.
    ("peers.participants.list", needs(P::RunsRead, R::Run)),
    ("peers.messages.list", needs(P::RunsRead, R::Run)),
    ("peers.messages.get", needs(P::RunsRead, R::Run)),
    // 2.101: an operator cancels a message's deliveries not yet received. A control of the run, so
    // `runs.control` on it, audited like `runs.cancel`.
    ("peers.messages.cancel", needs(P::RunsControl, R::Run).mutation()),
    // 2.103: an operator's guidance into one step's running turn (#1854), through the engine's live
    // delivery. A control of the run the step is in, audited; answered only with the flag on and for
    // a step whose node opted in to steering.
    ("peers.steer", needs(P::RunsControl, R::Run).mutation()),
    // 2.102: the delegation bridge's remote end (#376), a parent daemon's bridge acting on the
    // delegated run's mailbox through mirrors only. A control of the run; the writes are audited.
    ("peers.bridge.participants", needs(P::RunsControl, R::Run)),
    ("peers.bridge.mirror", needs(P::RunsControl, R::Run).mutation()),
    ("peers.bridge.closeMirror", needs(P::RunsControl, R::Run).mutation()),
    // A claim is the bridge's poll (a lease a confirm or a release settles): not audited each pass.
    ("peers.bridge.claim", needs(P::RunsControl, R::Run)),
    ("peers.bridge.confirm", needs(P::RunsControl, R::Run).mutation()),
    ("peers.bridge.release", needs(P::RunsControl, R::Run).mutation()),
    ("peers.bridge.send", needs(P::RunsControl, R::Run).mutation()),
    ("peers.bridge.counterparts", needs(P::RunsControl, R::Run)),
    // 2.104 (#1890, experimental flags `peer-collaboration` and `coordinator`): a coordinator thread as
    // a principal participant, under its owner's `peers.participate`. Joining and sending put the
    // thread's words in front of the run's agents, so they also need `runs.control` on the run (and,
    // for a restricted principal, on its root), and are audited; reading and acknowledging its own
    // inbox need `runs.read`. Each answers only for a call the daemon makes for a coordinator thread.
    ("peers.join", needs(P::PeersParticipate, R::Run).and(&[P::RunsControl]).mutation()),
    ("peers.send", needs(P::PeersParticipate, R::Run).and(&[P::RunsControl]).mutation()),
    ("peers.inbox", needs(P::PeersParticipate, R::Run).and(&[P::RunsRead])),
    ("peers.ack", needs(P::PeersParticipate, R::Run).and(&[P::RunsRead])),
    // The coordinator (#1880, incubating flag `coordinator`): answered only with the flag on. The
    // service decides whose thread it is from the exact credential; another principal's thread is
    // not found. Workspace-wide, as the coordinator reads the whole workspace for its person.
    ("coordinator.threads.list", needs(P::CoordinatorUse, R::Nothing)),
    ("coordinator.threads.get", needs(P::CoordinatorUse, R::Nothing)),
    ("coordinator.threads.open", needs(P::CoordinatorUse, R::Nothing).mutation()),
    ("coordinator.threads.close", needs(P::CoordinatorUse, R::Nothing).mutation()),
    ("coordinator.send", needs(P::CoordinatorUse, R::Nothing).mutation()),
    ("coordinator.cancelTurn", needs(P::CoordinatorUse, R::Nothing).mutation()),
    ("coordinator.stop", needs(P::CoordinatorUse, R::Nothing).mutation()),
    // The tool gateway the agent's tool server reaches. Every write it makes waits on the action gate.
    ("coordinator.tools.list", needs(P::CoordinatorUse, R::Nothing)),
    ("coordinator.tools.call", needs(P::CoordinatorUse, R::Nothing).mutation()),
    // The action gate (#1885, 2.85). Deciding also needs the permission of the method the action
    // calls, which the service checks against the deciding credential (and again at the call) because
    // it depends on the action, not the params; the call itself then goes through this table as the
    // approver, with every guard, scope and ownership check, and is audited with its `via`.
    ("coordinator.actions.list", needs(P::CoordinatorUse, R::Nothing)),
    ("coordinator.actions.decide", needs(P::CoordinatorUse, R::Nothing).decision()),
    // Linked daemons (#1898, 2.89): this daemon and the remotes its coordinator reaches, each read
    // there with the coordinator credential the remote issued, under the remote's own checks.
    ("coordinator.daemons.list", needs(P::CoordinatorUse, R::Nothing)),
    // The app relay (#1903, 2.90): the socket's own. Offering makes the caller's connection a link only
    // their own coordinator threads may use; a result answers only a call that connection was sent.
    ("coordinator.relay.offer", needs(P::CoordinatorUse, R::Nothing)),
    ("coordinator.relay.result", needs(P::CoordinatorUse, R::Nothing)),
    // The relay's credential (#1903, on the app's bundled daemon): issuing one confers authority, so it
    // needs `permissions.grant` (only the owner preset holds it), `config.write` and `coordinator.use`;
    // the handler also asks for an unrestricted scope and every grant the coordinator preset hands out.
    ("coordinator.relay.credential", needs(P::PermissionsGrant, R::Nothing).and(&[P::ConfigWrite, P::CoordinatorUse]).mutation()),
    // Mandates (#1894, 2.88): the owner's own, read and revoked. Granting one is deciding its
    // `request_mandate` action above; a mandate's use is the call it covers, audited with its `via`.
    ("coordinator.mandates.list", needs(P::CoordinatorUse, R::Nothing)),
    ("coordinator.mandates.revoke", needs(P::CoordinatorUse, R::Nothing).decision()),
    // Watches (#1895, 2.91): the owner's cancel of one of their thread's watches, from the thread view.
    // The agent turns its own watches off through `watch_run`; this is never one of its tools.
    ("coordinator.watches.cancel", needs(P::CoordinatorUse, R::Nothing).decision()),
    // Feedback triggers (#1852, experimental flag `feedback-triggers`): answered only with the flag on
    // and the trigger stores wired. Read from the stores alone; no reviewer text, token or secret id.
    // Workspace-wide grants, so only an unrestricted scope holds them.
    ("triggers.list", needs(P::TriggersRead, R::Nothing)),
    ("triggers.get", needs(P::TriggersRead, R::Nothing)),
    // The intake journal (#1852, 2.80): envelopes only; `intake.get` with `payload` also needs
    // `artifacts.read`, checked against the caller's current credential before any text is read.
    ("intake.list", needs(P::TriggersRead, R::Nothing)),
    ("intake.get", needs(P::TriggersRead, R::Nothing)),
    // Pause or resume a binding (#1852, 2.81); `cancel` stops its lanes' runs as its trigger principal.
    ("triggers.setEnabled", needs(P::TriggersManage, R::Nothing).mutation()),
    ("triggers.settleEffect", needs(P::TriggersManage, R::Nothing).mutation()),
    // Evals (#2474, incubating flag `evals`): answered only with the flag on. The service holds each
    // call to the workflows an experiment runs and to who started it (orrery-control's evals/access.rs),
    // and refuses the writes to anyone but a person, whatever grants they hold.
    ("evals.suites.list", needs(P::RunsRead, R::Nothing)),
    ("evals.experiments.list", needs(P::RunsRead, R::Nothing)),
    ("evals.experiments.get", needs(P::RunsRead, R::Nothing)),
    ("evals.trials.list", needs(P::RunsRead, R::Nothing)),
    ("evals.plan", needs(P::RunsStart, R::Nothing)),
    ("evals.start", needs(P::RunsStart, R::Nothing).mutation()),
    ("evals.cancel", needs(P::RunsControl, R::Nothing).mutation()),
    ("evals.regrade", needs(P::RunsStart, R::Nothing).mutation()),
    // Writing a suite (#2476, 2.177), which is a file of the workspace's configuration.
    ("evals.suites.get", needs(P::ConfigWrite, R::Nothing).and(&[P::ConfigRead])),
    ("evals.suites.choices", needs(P::ConfigWrite, R::Nothing).and(&[P::ConfigRead])),
    ("evals.suites.check", needs(P::ConfigWrite, R::Nothing).and(&[P::ConfigRead])),
    ("evals.suites.save", needs(P::ConfigWrite, R::Nothing).and(&[P::ConfigRead]).mutation()),
    ("evals.cases.fromRun", needs(P::RunsRead, R::Run).and(&[P::ArtifactsRead])),
    // The hook reads (#1938, experimental flag `hooks`): answered only with the flag on. Workspace
    // configuration, like `config.get`; a view never carries a command, an address or hook output.
    ("hooks.list", needs(P::ConfigRead, R::Nothing)),
    ("hooks.get", needs(P::ConfigRead, R::Nothing)),
    // The owner's acts (#1944, 2.132-2.134), absent on a --read-only daemon. Trust and revoke audit
    // themselves (hook-trust.ts: the reference and digests); a guard line would repeat them.
    ("hooks.trust", needs(P::HooksTrust, R::Nothing)),
    ("hooks.revoke", needs(P::HooksTrust, R::Nothing)),
    ("hooks.test", needs(P::HooksTrust, R::Nothing).mutation()),
    ("hooks.deliveries.retry", needs(P::HooksTrust, R::Nothing).mutation()),
    // A read: a run's deliveries only from a run the caller may read (hooks-model.ts).
    ("hooks.deliveries.list", needs(P::ConfigRead, R::Nothing)),
    // Agent-designed UI (#1965, incubating flag `agent-ui`): answered only with the flag on. These two
    // read fixed registries and write nothing. A view's data is not read here: each binding is
    // resolved as its caller through that source's own row in this table.
    ("ui.catalog", needs(P::UiRead, R::Nothing)),
    ("ui.views.validate", needs(P::UiRead, R::Nothing)),
    // A person's own views (#1967). The view service decides whose a view is from the actor the
    // guard bound to the call; another principal's view answers as one that does not exist.
    ("ui.views.list", needs(P::UiRead, R::Nothing)),
    ("ui.views.get", needs(P::UiRead, R::Nothing)),
    // Proposing and keeping are different grants (ADR 0016, "Authority"). A save adds a draft or a
    // revision and moves nothing a person sees; a caller with `ui.propose` and not `ui.manage` (an
    // outside agent's credential, the coordinator's gateway) can call it and none of the five
    // below, and the service records what it saves as an agent's.
    ("ui.views.save", needs(P::UiPropose, R::Nothing).mutation()),
    // The person's own decisions: which revision they see, what is kept, renamed and deleted.
    ("ui.views.activate", needs(P::UiManage, R::Nothing).mutation()),
    ("ui.views.pin", needs(P::UiManage, R::Nothing).mutation()),
    ("ui.views.unpin", needs(P::UiManage, R::Nothing).mutation()),
    ("ui.views.rename", needs(P::UiManage, R::Nothing).mutation()),
    ("ui.views.delete", needs(P::UiManage, R::Nothing).mutation()),
    // `ui.data.query` (#1968) names a view and a revision, never a run or a plan, and answers only
    // the caller's own view: there is no resource for the guard to check here. It needs the
    // viewer's own grant, `ui.data.read`, not `ui.read`: a caller that may read specs and propose
    // (an agent's credential, the coordinator's gateway) is refused here, at the outer method.
    // What the view shows is then read by calling each binding's method through the guard again,
    // as the caller: the second boundary, unchanged.
    ("ui.data.query", needs(P::UiDataRead, R::Nothing)),
    // A person's comments on their own view (#1972). Reading them is `ui.read`: a proposer reads
    // what the person asked for. Writing and resolving one are the person's own acts, `ui.manage`:
    // the guard refuses both to a credential that may only propose, so a comment is never an
    // agent's words recorded as the person's.
    ("ui.feedback.list", needs(P::UiRead, R::Nothing)),
    ("ui.feedback.add", needs(P::UiManage, R::Nothing).mutation()),
    ("ui.feedback.resolve", needs(P::UiManage, R::Nothing).mutation()),
    // Store-wide subscriptions are open to any principal: each notification is gated on its own
    // (guard.ts `notificationGate`). A run-scoped one needs `runs.read` and the run.
    ("subscribe", anyone(R::Subscription)),
    // A subscription id is only ever looked up on the caller's own connection.
    ("unsubscribe", anyone(R::Subscription)),
    ("maintenance", needs(P::DaemonMaintenance, R::Nothing).mutation()),
    ("maintenance.runtime", needs(P::DaemonMaintenance, R::Nothing).mutation()),
];

/// The capabilities `hello` advertises, and the grant each needs before a principal is told
/// about it. A capability not listed here is shown to a principal holding every permission
/// and to nobody else.
pub fn capability_permissions(capability: &str) -> Option<&'static [Permission]> {
    CAPABILITY_PERMISSIONS
        .iter()
        .find(|(name, _)| *name == capability)
        .map(|(_, needs)| *needs)
}

pub const CAPABILITY_PERMISSIONS: &[(&str, &[Permission])] = &[
    (
        "operator.discover",
        &[
            P::HostTelemetryRead,
            P::RunsRead,
            P::ArtifactsRead,
            P::WorkflowsRead,
            P::RunsStart,
            P::ConfigRead,
            P::PlanRead,
        ],
    ),
    (
        "operator.page",
        &[
            P::RunsRead,
            P::ArtifactsRead,
            P::WorkflowsRead,
            P::ConfigRead,
            P::PlanRead,
        ],
    ),
    ("operator.hostResources", &[P::HostTelemetryRead]),
    ("operator.config", &[P::ConfigRead]),
    ("operator.preflight", &[P::RunsStart]),
    ("operator.artifact", &[P::ArtifactsRead]),
    ("inputs.revise", &[P::InputsAnswer]),
    ("inputs.replaceRevision", &[P::InputsAnswer]),
    ("inputs.revisionPending", &[P::RunsRead]),
    ("runs.admit", &[P::RunsStart]),
    ("runs.continue", &[P::RunsControl]),
    ("continuations.get", &[P::RunsRead]),
    ("continuations.reconcile", &[P::RunsControl]),
    ("admissions.get", &[P::RunsStart]),
    ("admissions.reconcile", &[P::RunsStart]),
    ("inputs.live", &[P::InputsAnswer]),
    ("runs.read", &[P::RunsRead]),
    ("runs.subscribe", &[P::RunsRead]),
    // The app derives "can write" from this one capability (`useWritability`), so it is shown
    // to a principal that can make any run write at all; each method is still checked.
    (
        "runs.control",
        &[P::RunsControl, P::RunsStart, P::InputsAnswer, P::ClaimsRelease],
    ),
    ("plan.read", &[P::PlanRead]),
    ("plan.write", &[P::PlanWrite]),
    ("workflows.validateInputs", &[P::RunsStart]),
];
