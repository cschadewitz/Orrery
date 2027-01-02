/**
 * The operation inventory: every method the daemon can answer, the permission it needs, the
 * resource it touches and whether a call is audited. This table *is* the permission matrix in
 * `docs/daemon-security.md`, and `auth-operations.test.ts` holds the two to each other and to
 * every method the protocol package declares.
 *
 * Deny by default. A method that is not in this table is refused with `AUTH_FORBIDDEN` even
 * when a method table answers it, so a method added to `methods.ts` without a line here
 * cannot be reached by anyone until somebody decides who may call it. Reads are not exempt
 * and neither is anything that "only" reports a capability.
 */
import type { FileRef } from "@orrery/protocol";
import type { MobilePermission, Permission } from "./principal.js";

/**
 * What a call is aimed at, which decides how the guard checks it (guard.ts):
 *
 * - `none`: nothing but the operation grant - a process-level or workspace-level method.
 * - `run`: `params.runId` names a run the caller must be able to see.
 * - `run-list`: a list over runs, filtered to what the caller can see, with counts recomputed.
 * - `workflow`: `params[param]` names a workflow the caller's scope must include.
 * - `workflow-list`, `artifact`, `artifact-list`, `input-list`, `claim-list`: lists and lookups
 *   with their own filtering.
 * - `file`: `params.ref` (a `FileRef`, #2534) names a record of a run the caller must be able to
 *   see; what the ref's kind says decides which run that is.
 * - `input`: a gate decision - the exact pending request and the run it belongs to.
 * - `claim`: the run holding a claim on `params.workItemId`.
 * - `subscription`: the socket's own subscribe/unsubscribe; notifications are gated one by one.
 * - `search`: a scan across runs (#255). The guard hands the method the caller's read scope,
 *   so hidden runs are never opened and artifacts are read only with `artifacts.read`; it
 *   also filters the hits afterwards, and a named run the caller cannot see answers empty.
 * - `plan`: `params.planId` (an id or a key) names a plan the caller's plan scope must include
 *   (#366); run ids in the answer are withheld unless the caller can see the run.
 * - `plan-list`: `plans.list`, filtered to the plans in the caller's plan scope.
 */
export type ResourceKind =
  | "none"
  | "run"
  | "run-list"
  | "workflow"
  | "workflow-list"
  | "artifact"
  | "artifact-list"
  | "file"
  | "input"
  | "input-list"
  | "claim"
  | "claim-list"
  | "subscription"
  | "search"
  | "plan"
  | "plan-list";

export interface OperationSpec {
  /** The grant the call needs. `null`: any authenticated principal (hello, unsubscribe). */
  permission: Permission | null;
  /** Additional operation grants, all required before parameter diagnostics and discovery. */
  additionalPermissions?: readonly Permission[];
  /**
   * For `file` (#2539): everything a ref of each kind needs, in place of `permission`, which names
   * the grant of the kinds every release knows. Before the params are read the caller must hold all
   * a kind needs, for at least one kind; then all of the kind it named. Every kind is listed, so a
   * new one does not compile without its grants, and one that is not listed is refused.
   */
  refPermissions?: Readonly<Record<FileRef["kind"], readonly Permission[]>>;
  resource: ResourceKind;
  /** For `workflow`: which param names the workflow. */
  param?: string;
  /**
   * `mutation` and `decision` calls are written to the audit log with their outcome whether
   * they succeed or fail; every denial is written regardless of this.
   */
  audit?: "mutation" | "decision";
  /** A read of a run that is written to the audit log once it was answered, at most once a minute (#2544). */
  auditListing?: true;
  /** The method is reserved for a story that has not shipped; nothing registers it yet. */
  reserved?: true;
  /**
   * A device-audience operation (#472): only a device principal holding this mobile grant may
   * call it, and `permission` is `null`. It is `MOBILE_OPERATIONS[method]`, repeated here so the
   * one inventory says who may call every method.
   */
  mobile?: MobilePermission;
}

/**
 * The audience fence's table (#472): every method a device credential may call, and the mobile
 * grant each needs. A device principal is refused every method that is not here, before its
 * params are read, whatever its record says; a principal that is not a device is refused every
 * method that is. It holds the pairing side, the read facade's five `mobile.*` reads, the feed
 * and renewal methods that came with protocol 2.122, the two push address methods (2.123), the
 * four command methods (2.124) and the two file methods (2.198).
 */
export const MOBILE_OPERATIONS: Readonly<Record<string, MobilePermission>> = {
  "devices.pairClaim": "mobile.pair",
  "devices.pairStatus": "mobile.pair",
  "mobile.session": "mobile.read",
  "mobile.runs": "mobile.read",
  "mobile.run": "mobile.read",
  "mobile.attention": "mobile.read",
  "mobile.artifact": "mobile.read",
  "mobile.watch": "mobile.read",
  "mobile.renew": "mobile.read",
  // A push address (#475): besides `mobile.renew`, the only writes a read-only device holds, and
  // they write nothing but that device's own entry in the push address file.
  "mobile.pushRegister": "mobile.read",
  "mobile.pushUnregister": "mobile.read",
  // The command surface (#476, protocol 2.124). The fence admits a reading device; the facade
  // then requires the enrollment's `commands` policy, which only the owner sets, and each submit
  // a signature by the enrolled confirmation key. `mobile.command` stays unissued: the policy in
  // the registry is the one switch, so a credential copied before it changed gains nothing.
  "mobile.catalog": "mobile.read",
  "mobile.commandPrepare": "mobile.read",
  "mobile.commandSubmit": "mobile.read",
  "mobile.commandGet": "mobile.read",
  // A run's files (#2548, protocol 2.198). The facade decides about each file and each piece.
  "mobile.fileStat": "mobile.read",
  "mobile.filePiece": "mobile.read",
};

/** The method string reserved by #330 for preflight validation of launch inputs. */
export const WORKFLOWS_VALIDATE_INPUTS_OPERATION = "workflows.validateInputs";

/**
 * What reading each kind of file needs. What a run recorded is the artifact grant's; a file in its
 * workspace, which nobody chose to record, needs a grant of its own beside seeing the run (#2539).
 */
export const FILE_REF_PERMISSIONS: NonNullable<OperationSpec["refPermissions"]> = {
  artifact: ["artifacts.read"],
  media: ["artifacts.read"],
  workspace: ["runs.read", "files.read"],
};

export const OPERATIONS: Readonly<Record<string, OperationSpec>> = {
  "scopedPermissions.review": {
    permission: "permissions.grant",
    additionalPermissions: ["inputs.answer"],
    resource: "none",
  },
  "scopedPermissions.choose": { permission: "inputs.answer", resource: "none", audit: "decision" },
  "scopedPermissions.inspect": { permission: "permissions.grant", resource: "none" },
  "scopedPermissions.cancel": { permission: "inputs.answer", resource: "none" },
  hello: { permission: null, resource: "none" },
  "operator.discover": { permission: null, resource: "none" },
  // The closed collection discriminant selects a grant; OperatorReadModel checks it before diagnostics.
  "operator.page": { permission: null, resource: "none" },
  "operator.hostResources": { permission: "host.telemetry.read", resource: "none" },
  "operator.config": { permission: "config.read", resource: "none" },
  "operator.preflight": { permission: "runs.start", resource: "none" },
  "operator.artifact": { permission: "artifacts.read", resource: "run" },
  // The daemon dashboard's reads (#2004, experimental flag `daemon-dashboard`): answered only with
  // the flag on. Like `operator.page`, any authenticated principal may call them and each part of
  // the answer checks its own grant in the facade (`runs.read`, `agents.read`,
  // `host.telemetry.read`): a part the caller lacks answers `forbidden`, never the call. Every
  // part is the caller's own guarded read, so its scope filter and recount are the guard's.
  "dashboard.session": { permission: null, resource: "none" },
  "dashboard.overview": { permission: null, resource: "none" },
  // Its rows (#2005), on the same terms: a part without its grant answers `forbidden`, and every
  // row comes from the caller's own guarded `runs.list`, `runs.get`, `inputs.list` or
  // `agents.list`. `dashboard.run` names a run, and its resource is `none` on purpose: the facade
  // reads the run through the caller's `runs.get`, so the run check, its audit record and its
  // not-found are that method's, and a second check here could only disagree with it.
  "dashboard.runs": { permission: null, resource: "none" },
  "dashboard.run": { permission: null, resource: "none" },
  "dashboard.attention": { permission: null, resource: "none" },
  "dashboard.agents": { permission: null, resource: "none" },
  // Its invalidations (#2007): the socket's own, like `subscribe`. Any authenticated principal
  // may watch; each invalidation is derived from a notification that passed `allowsNotification`
  // for that principal, so it names only what the caller's own reads would show changed.
  "dashboard.watch": { permission: null, resource: "subscription" },
  // A hub's members (#2012): any authenticated principal may ask; the facade shows members only
  // to an unrestricted scope, each part under its own grant, and `forbidden` to anyone else.
  "dashboard.fleet": { permission: null, resource: "none" },
  // A run's files (#2547): its one part checks `artifacts.read` in the facade, and each read behind
  // it is the caller's own, guarded as itself.
  "dashboard.files": { permission: null, resource: "none" },
  // The owner's dashboard methods (#2017): status and the browser sessions, by public id. Never a
  // browser session's (not in `dashboard/methods.ts`); a viewer or dashboard credential lacks the
  // grants. A revoke ends a session and leaves its credential as it was.
  "dashboard.status": { permission: "config.read", resource: "none" },
  "dashboard.sessions.list": { permission: "config.read", resource: "none" },
  "dashboard.sessions.revoke": { permission: "config.write", resource: "none", audit: "mutation" },
  // Approve-in-app sign-in (#2018): the waiting browsers, and approving (which issues a read-only
  // credential bound to that browser) or denying one. Never a browser session's; only on a
  // daemon that writes. The audit record of an approval names the credential id, never the code.
  // An approval transfers authority, so it needs `permissions.grant` (the grant for conferring
  // standing authority, which only the owner preset holds) as well as `config.write`; the handler
  // also requires every grant it issues and rechecks all of it right before it mints
  // (`signInIssuer` in dashboard/owner.ts). A denial issues nothing: `config.write` suffices.
  "dashboard.signin.pending": { permission: "config.read", resource: "none" },
  "dashboard.signin.approve": {
    permission: "permissions.grant",
    additionalPermissions: ["config.write"],
    resource: "none",
    audit: "mutation",
  },
  "dashboard.signin.deny": { permission: "config.write", resource: "none", audit: "mutation" },

  // Authenticated production services retain current grant and exact-resource checks.
  // cancel/answer adapt into the existing guarded control methods after target validation.
  "operator.submitRequest": {
    permission: "runs.start",
    additionalPermissions: ["plan.write"],
    resource: "none",
    audit: "mutation",
  },
  "operator.admitRun": { permission: "runs.start", resource: "none", audit: "mutation" },
  "operator.admission": { permission: "runs.start", resource: "none" },
  "operator.reconcileAdmission": { permission: "runs.start", resource: "none", audit: "mutation" },
  "operator.cancel": { permission: "runs.control", resource: "none", audit: "mutation" },
  "operator.answer": { permission: "inputs.answer", resource: "none", audit: "decision" },
  // A read: the command's own grant and run access are checked on the claim it finds (#474).
  "operator.commandStatus": { permission: "runs.read", resource: "none" },
  "operator.continueRun": { permission: "runs.control", resource: "none", audit: "mutation" },
  "operator.continuation": { permission: "runs.read", resource: "none" },
  "operator.reconcileContinuation": { permission: "runs.control", resource: "none", audit: "mutation" },
  "operator.revise": {
    permission: "inputs.answer",
    additionalPermissions: ["runs.control"],
    resource: "none",
    audit: "decision",
  },
  // 2.86 (#1887; flag `coordinator`): target first, then the guarded run methods check the exact run.
  "operator.liveSession": { permission: "runs.read", resource: "none" },
  "operator.controlSession": {
    permission: "runs.control",
    additionalPermissions: ["runs.read"],
    resource: "none",
    audit: "mutation",
  },

  "runs.list": { permission: "runs.read", resource: "run-list" },
  "runs.get": { permission: "runs.read", resource: "run" },
  "runs.events": { permission: "runs.read", resource: "run" },
  "runs.recovery": { permission: "runs.read", resource: "run" },
  "runs.dryRunReport": { permission: "runs.read", resource: "run" },
  search: { permission: "runs.read", resource: "search" },
  // Exact target checks live in the authenticated revision service, including after the input closes.
  "inputs.revise": { permission: "inputs.answer", resource: "none", audit: "decision" },
  "inputs.replaceRevision": { permission: "inputs.answer", resource: "none", audit: "mutation" },
  "inputs.revisionPending": { permission: "runs.read", resource: "none" },
  "inputs.list": { permission: "runs.read", resource: "input-list" },
  "claims.list": { permission: "runs.read", resource: "claim-list" },
  "artifacts.list": { permission: "artifacts.read", resource: "artifact-list" },
  "artifacts.get": { permission: "artifacts.read", resource: "artifact" },
  // A run's files as bytes (#2534, incubating flag `remote-files`): answered only with the flag on.
  // Every piece is a call of its own, so each is authorized as it is asked for.
  "files.stat": { permission: "artifacts.read", refPermissions: FILE_REF_PERMISSIONS, resource: "file" },
  "files.read": { permission: "artifacts.read", refPermissions: FILE_REF_PERMISSIONS, resource: "file" },
  // Which files a run has (#2544, same flag). Those in its workspace are withheld from a caller who
  // could not read them (`listsWorkspaceFiles` in the guard).
  "files.list": { permission: "artifacts.read", resource: "run", auditListing: true },
  "workflows.list": { permission: "workflows.read", resource: "workflow-list" },
  "workflows.get": { permission: "workflows.read", resource: "workflow", param: "id" },
  [WORKFLOWS_VALIDATE_INPUTS_OPERATION]: {
    permission: "runs.start",
    resource: "workflow",
    param: "workflowId",
    reserved: true,
  },

  "requests.submit": { permission: "plan.write", resource: "none", audit: "mutation" },
  "requests.reconcile": { permission: "plan.write", resource: "none", audit: "mutation" },
  "requests.admission": { permission: "plan.write", resource: "none" },
  "requests.admissions": { permission: "plan.write", resource: "none" },
  "runs.admit": { permission: "runs.start", resource: "workflow", param: "workflowId", audit: "mutation" },
  "runs.continue": { permission: "runs.control", resource: "none", audit: "mutation" },
  "continuations.get": { permission: "runs.read", resource: "none" },
  "continuations.reconcile": { permission: "runs.control", resource: "none", audit: "mutation" },
  "admissions.get": { permission: "runs.start", resource: "none" },
  "admissions.find": { permission: "runs.start", resource: "none" },
  "admissions.fence": {
    permission: "runs.start",
    resource: "workflow",
    param: "workflowId",
    audit: "mutation",
  },
  "admissions.reconcile": { permission: "runs.start", resource: "none", audit: "mutation" },
  "runs.start": { permission: "runs.start", resource: "workflow", param: "workflowId", audit: "mutation" },
  "runs.resume": { permission: "runs.control", resource: "run", audit: "mutation" },
  "runs.cancel": { permission: "runs.control", resource: "run", audit: "mutation" },
  "runs.reviewEffect": { permission: "runs.control", resource: "run", audit: "mutation" },
  "runs.restoreFiles": { permission: "runs.control", resource: "run", audit: "mutation" },
  // Live controls of a running step's agent session (#1144).
  "runs.liveSession": { permission: "runs.read", resource: "run" },
  "runs.controlSession": { permission: "runs.control", resource: "run", audit: "mutation" },
  // A checkpoint attempt is a new run of the source's workflow: the admission authority also
  // checks that workflow (and request/work item) like runs.admit, and the engine that the
  // caller started the source.
  "runs.recover": { permission: "runs.start", resource: "run", audit: "mutation" },
  // `always` additionally needs `permissions.grant`; the guard checks it before anything else.
  "inputs.answer": { permission: "inputs.answer", resource: "input", audit: "decision" },
  "claims.release": { permission: "claims.release", resource: "claim", audit: "mutation" },

  "templates.get": { permission: "config.read", resource: "none" },
  "templates.history": { permission: "config.read", resource: "none" },
  "templates.validate": { permission: "config.read", resource: "none" },
  "templates.preview": { permission: "config.read", resource: "none" },
  "templates.variant": { permission: "config.write", additionalPermissions: ["config.read"], resource: "none" },
  // A new template (#1379) derives source like a variant; templates.save writes it.
  "templates.create": { permission: "config.write", additionalPermissions: ["config.read"], resource: "none" },
  "templates.delete": {
    permission: "config.write",
    additionalPermissions: ["config.read"],
    resource: "none",
    audit: "mutation",
  },
  "templates.rename": {
    permission: "config.write",
    additionalPermissions: ["config.read"],
    resource: "none",
    audit: "mutation",
  },
  "templates.save": {
    permission: "config.write",
    additionalPermissions: ["config.read"],
    resource: "none",
    audit: "mutation",
  },
  "templates.publish": {
    permission: "config.write",
    additionalPermissions: ["config.read"],
    resource: "none",
    audit: "mutation",
  },
  // Workflow drafts (#180) edit workflow files under the configuration directory: reading one
  // is a configuration read, and opening, editing and publishing one are configuration writes.
  "workflowDrafts.get": { permission: "config.read", resource: "none" },
  // A new workflow (#1373): listing the never-published drafts is a read; creating one writes a draft.
  "workflowDrafts.listNew": { permission: "config.read", resource: "none" },
  "workflowDrafts.create": {
    permission: "config.write",
    additionalPermissions: ["config.read"],
    resource: "none",
    audit: "mutation",
  },
  "workflowDrafts.open": {
    permission: "config.write",
    additionalPermissions: ["config.read"],
    resource: "none",
    audit: "mutation",
  },
  "workflowDrafts.apply": {
    permission: "config.write",
    additionalPermissions: ["config.read"],
    resource: "none",
    audit: "mutation",
  },
  "workflowDrafts.undo": {
    permission: "config.write",
    additionalPermissions: ["config.read"],
    resource: "none",
    audit: "mutation",
  },
  "workflowDrafts.redo": {
    permission: "config.write",
    additionalPermissions: ["config.read"],
    resource: "none",
    audit: "mutation",
  },
  "workflowDrafts.review": { permission: "config.write", additionalPermissions: ["config.read"], resource: "none" },
  "workflowDrafts.publish": {
    permission: "config.write",
    additionalPermissions: ["config.read"],
    resource: "none",
    audit: "mutation",
  },
  // A dry run (#183) simulates the caller's draft and leaves a run tree behind: a draft write
  // that also needs the grant to start runs.
  "workflowDrafts.dryRun": {
    permission: "config.write",
    additionalPermissions: ["config.read", "runs.start"],
    resource: "workflow",
    param: "workflowId",
    audit: "mutation",
  },
  "workflowDrafts.discard": {
    permission: "config.write",
    additionalPermissions: ["config.read"],
    resource: "none",
    audit: "mutation",
  },
  "workflowDrafts.deleteWorkflow": {
    permission: "config.write",
    additionalPermissions: ["config.read"],
    resource: "none",
    audit: "mutation",
  },
  "workflowDrafts.renameWorkflow": {
    permission: "config.write",
    additionalPermissions: ["config.read"],
    resource: "none",
    audit: "mutation",
  },
  "config.get": { permission: "config.read", resource: "none" },
  "config.apply": { permission: "config.write", resource: "none", audit: "mutation" },
  // Every Save/validation receipt includes unredacted document bytes, even for an empty patch.
  // A write that changes judged (plain-language) rules also needs `permissions.grant`, as
  // `permissions.saveJudgedRule` does; `ConfigModel.set` checks it by content, under the lock (#701).
  "config.set": {
    permission: "config.write",
    additionalPermissions: ["config.read"],
    resource: "none",
    audit: "mutation",
  },
  // Protocol 2.12 (#701): a saved plain-language rule is standing permission policy.
  "permissions.saveJudgedRule": {
    permission: "permissions.grant",
    // config.read too: the answer says whether an equal rule is on file, where and until when.
    additionalPermissions: ["config.write", "config.read"],
    resource: "none",
    audit: "mutation",
  },

  // A plan-scoped principal (#366) holds these for the plans its scope names, and only here.
  "plans.list": { permission: "plan.read", resource: "plan-list" },
  "plan.get": { permission: "plan.read", resource: "plan" },
  "items.list": { permission: "plan.read", resource: "plan" },
  "schedule.get": { permission: "plan.read", resource: "plan" },
  "schedule.explain": { permission: "plan.read", resource: "plan" },
  "dependencies.list": { permission: "plan.read", resource: "plan" },
  "risks.list": { permission: "plan.read", resource: "plan" },
  "decisions.list": { permission: "plan.read", resource: "plan" },
  "journal.list": { permission: "plan.read", resource: "plan" },
  "dependencies.waive": { permission: "plan.write", resource: "plan", audit: "decision" },
  "decisions.decide": { permission: "plan.write", resource: "plan", audit: "decision" },
  "decisions.reopen": { permission: "plan.write", resource: "plan", audit: "decision" },
  "risks.update": { permission: "plan.write", resource: "plan", audit: "decision" },

  "agents.list": { permission: "agents.read", resource: "none" },
  "agents.ping": { permission: "agents.ping", resource: "none", audit: "mutation" },
  "agents.detect": { permission: "agents.read", resource: "none" },

  // Secret reference metadata (#336): never a value; filtered to the caller's grant.
  "secrets.list": { permission: "secrets.read", resource: "none" },
  "secrets.check": { permission: "secrets.read", resource: "none" },
  // Where the plain-language rule judge's setup stands (#701): no value, no key, read-only.
  "judge.status": { permission: "config.read", resource: "none" },
  // Delegation remotes enrolled by the daemon that owns the workspace (#1206). The list names
  // credential ids and pinned fingerprints, never a token; enrolling pins host keys and saves or
  // has the remote issue a credential beside the config, which is a configuration write.
  "remotes.list": { permission: "config.read", resource: "none" },
  // One remote with the binding an enrollment of it is checked against (#1229): no token either.
  "remotes.binding": { permission: "config.read", resource: "none" },
  "remotes.tailnetBinding": { permission: "config.read", resource: "none" },
  "remotes.enroll": {
    permission: "config.write",
    additionalPermissions: ["config.read"],
    resource: "none",
    audit: "mutation",
  },

  // Project memory (#1397, experimental flag `project-memory`): answered only with the flag on.
  // The service decides who the caller is from its exact credential and filters what it may
  // see; these grants are workspace-wide and only an unrestricted scope holds them.
  "memory.list": { permission: "memory.read", resource: "none" },
  "memory.get": { permission: "memory.read", resource: "none" },
  "memory.history": { permission: "memory.read", resource: "none" },
  "memory.add": { permission: "memory.write", resource: "none", audit: "mutation" },
  "memory.supersede": { permission: "memory.write", resource: "none", audit: "mutation" },
  "memory.pin": { permission: "memory.write", resource: "none", audit: "mutation" },
  "memory.unpin": { permission: "memory.write", resource: "none", audit: "mutation" },
  "memory.forget": { permission: "memory.write", resource: "none", audit: "mutation" },
  "memory.digest": { permission: "memory.read", resource: "none" },
  "memory.accept": { permission: "memory.write", resource: "none", audit: "mutation" },
  "memory.reject": { permission: "memory.write", resource: "none", audit: "mutation" },
  "memory.undo": { permission: "memory.write", resource: "none", audit: "mutation" },
  "memory.declinePin": { permission: "memory.write", resource: "none", audit: "mutation" },

  // The usage ledger (#345, incubating flag `usage-ledger`): answered only with the flag on. The
  // model sums only the runs the caller may see (`planRunVisible`).
  "usage.summary": { permission: "runs.read", resource: "none" },

  // Mobile devices (#472, experimental flag `mobile-companion`): answered only with the flag on.
  // Pairing, the inventory and revocation are the owner's; the claim and the status poll are
  // the phone's, under the pairing credential's one mobile grant (`MOBILE_OPERATIONS`).
  "devices.pairBegin": { permission: "devices.manage", resource: "none", audit: "mutation" },
  "devices.pairConfirm": { permission: "devices.manage", resource: "none", audit: "decision" },
  "devices.list": { permission: "devices.manage", resource: "none" },
  "devices.rename": { permission: "devices.manage", resource: "none", audit: "mutation" },
  "devices.revoke": { permission: "devices.manage", resource: "none", audit: "mutation" },
  "devices.setPolicy": { permission: "devices.manage", resource: "none", audit: "mutation" },
  "devices.setMode": { permission: "devices.manage", resource: "none", audit: "mutation" },
  "devices.pairClaim": { permission: null, resource: "none", audit: "mutation", mobile: "mobile.pair" },
  // Not audited per call: a phone polls it. Delivery of the credential is recorded by the model.
  "devices.pairStatus": { permission: null, resource: "none", mobile: "mobile.pair" },
  // The mobile read facade (#472, protocol 2.121): an enrolled device's reads. `resource` is
  // `none` because the facade enforces the device's scope itself, row by row, and rechecks its
  // authority after each await (mobile-facade.ts). Reads, so not audited per call.
  "mobile.session": { permission: null, resource: "none", mobile: "mobile.read" },
  "mobile.runs": { permission: null, resource: "none", mobile: "mobile.read" },
  "mobile.run": { permission: null, resource: "none", mobile: "mobile.read" },
  "mobile.attention": { permission: null, resource: "none", mobile: "mobile.read" },
  "mobile.artifact": { permission: null, resource: "none", mobile: "mobile.read" },
  // The device's own feed and credential renewal (#472, protocol 2.122). `mobile.watch` starts
  // the `mobile.invalidated` feed on a socket; each invalidation is authorized as it is sent
  // (`Authorizer.allowsMobileInvalidation`). `mobile.renew` replaces the device credential
  // against a signature by the enrolled device key, so it is audited as a mutation.
  "mobile.watch": { permission: null, resource: "none", mobile: "mobile.read" },
  "mobile.renew": { permission: null, resource: "none", audit: "mutation", mobile: "mobile.read" },
  // Push addresses (#475, protocol 2.123): the caller's own enrollment only, never one a
  // parameter names. Audited; the target names no token.
  "mobile.pushRegister": { permission: null, resource: "none", audit: "mutation", mobile: "mobile.read" },
  "mobile.pushUnregister": { permission: null, resource: "none", audit: "mutation", mobile: "mobile.read" },
  // Mobile commands (#476, protocol 2.124). Catalog, preparation and lookup change no run; a
  // submission is audited as a mutation here and again by the facade with its attribution.
  "mobile.catalog": { permission: null, resource: "none", mobile: "mobile.read" },
  "mobile.commandPrepare": { permission: null, resource: "none", mobile: "mobile.read" },
  "mobile.commandSubmit": { permission: null, resource: "none", audit: "mutation", mobile: "mobile.read" },
  "mobile.commandGet": { permission: null, resource: "none", mobile: "mobile.read" },
  // A run's files on a phone (#2548, protocol 2.198): reads, checked by the facade on every piece.
  "mobile.fileStat": { permission: null, resource: "none", mobile: "mobile.read" },
  "mobile.filePiece": { permission: null, resource: "none", mobile: "mobile.read" },

  // Peer collaboration's operator reads (#377, experimental flag `peer-collaboration`): answered
  // only with the flag on. `runId` names any run of the scope; access is its root run's, so a
  // hidden run answers RUN_NOT_FOUND and a message outside the scope PEER_NOT_FOUND, as missing ones.
  "peers.participants.list": { permission: "runs.read", resource: "run" },
  "peers.messages.list": { permission: "runs.read", resource: "run" },
  "peers.messages.get": { permission: "runs.read", resource: "run" },
  // 2.101: an operator cancels a message's deliveries not yet received. A control of the run, so
  // `runs.control` on it, audited like `runs.cancel`.
  "peers.messages.cancel": { permission: "runs.control", resource: "run", audit: "mutation" },
  // 2.103: an operator's guidance into one step's running turn (#1854), through the engine's live
  // delivery. A control of the run the step is in, audited; answered only with the flag on and for
  // a step whose node opted in to steering.
  "peers.steer": { permission: "runs.control", resource: "run", audit: "mutation" },
  // 2.102: the delegation bridge's remote end (#376), a parent daemon's bridge acting on the
  // delegated run's mailbox through mirrors only. A control of the run; the writes are audited.
  "peers.bridge.participants": { permission: "runs.control", resource: "run" },
  "peers.bridge.mirror": { permission: "runs.control", resource: "run", audit: "mutation" },
  "peers.bridge.closeMirror": { permission: "runs.control", resource: "run", audit: "mutation" },
  // A claim is the bridge's poll (a lease a confirm or a release settles): not audited each pass.
  "peers.bridge.claim": { permission: "runs.control", resource: "run" },
  "peers.bridge.confirm": { permission: "runs.control", resource: "run", audit: "mutation" },
  "peers.bridge.release": { permission: "runs.control", resource: "run", audit: "mutation" },
  "peers.bridge.send": { permission: "runs.control", resource: "run", audit: "mutation" },
  "peers.bridge.counterparts": { permission: "runs.control", resource: "run" },
  // 2.104 (#1890, experimental flags `peer-collaboration` and `coordinator`): a coordinator thread as
  // a principal participant, under its owner's `peers.participate`. Joining and sending put the
  // thread's words in front of the run's agents, so they also need `runs.control` on the run (and,
  // for a restricted principal, on its root), and are audited; reading and acknowledging its own
  // inbox need `runs.read`. Each answers only for a call the daemon makes for a coordinator thread.
  "peers.join": {
    permission: "peers.participate",
    additionalPermissions: ["runs.control"],
    resource: "run",
    audit: "mutation",
  },
  "peers.send": {
    permission: "peers.participate",
    additionalPermissions: ["runs.control"],
    resource: "run",
    audit: "mutation",
  },
  "peers.inbox": { permission: "peers.participate", additionalPermissions: ["runs.read"], resource: "run" },
  "peers.ack": { permission: "peers.participate", additionalPermissions: ["runs.read"], resource: "run" },
  // The coordinator (#1880, incubating flag `coordinator`): answered only with the flag on. The
  // service decides whose thread it is from the exact credential; another principal's thread is
  // not found. Workspace-wide, as the coordinator reads the whole workspace for its person.
  "coordinator.threads.list": { permission: "coordinator.use", resource: "none" },
  "coordinator.threads.get": { permission: "coordinator.use", resource: "none" },
  "coordinator.threads.open": { permission: "coordinator.use", resource: "none", audit: "mutation" },
  "coordinator.threads.close": { permission: "coordinator.use", resource: "none", audit: "mutation" },
  "coordinator.send": { permission: "coordinator.use", resource: "none", audit: "mutation" },
  "coordinator.cancelTurn": { permission: "coordinator.use", resource: "none", audit: "mutation" },
  "coordinator.stop": { permission: "coordinator.use", resource: "none", audit: "mutation" },
  // The tool gateway the agent's tool server reaches. Every write it makes waits on the action gate.
  "coordinator.tools.list": { permission: "coordinator.use", resource: "none" },
  "coordinator.tools.call": { permission: "coordinator.use", resource: "none", audit: "mutation" },
  // The action gate (#1885, 2.85). Deciding also needs the permission of the method the action
  // calls, which the service checks against the deciding credential (and again at the call) because
  // it depends on the action, not the params; the call itself then goes through this table as the
  // approver, with every guard, scope and ownership check, and is audited with its `via`.
  "coordinator.actions.list": { permission: "coordinator.use", resource: "none" },
  "coordinator.actions.decide": { permission: "coordinator.use", resource: "none", audit: "decision" },
  // Linked daemons (#1898, 2.89): this daemon and the remotes its coordinator reaches, each read
  // there with the coordinator credential the remote issued, under the remote's own checks.
  "coordinator.daemons.list": { permission: "coordinator.use", resource: "none" },
  // The app relay (#1903, 2.90): the socket's own. Offering makes the caller's connection a link only
  // their own coordinator threads may use; a result answers only a call that connection was sent.
  "coordinator.relay.offer": { permission: "coordinator.use", resource: "none" },
  "coordinator.relay.result": { permission: "coordinator.use", resource: "none" },
  // The relay's credential (#1903, on the app's bundled daemon): issuing one confers authority, so it
  // needs `permissions.grant` (only the owner preset holds it), `config.write` and `coordinator.use`;
  // the handler also asks for an unrestricted scope and every grant the coordinator preset hands out.
  "coordinator.relay.credential": {
    permission: "permissions.grant",
    additionalPermissions: ["config.write", "coordinator.use"],
    resource: "none",
    audit: "mutation",
  },
  // Mandates (#1894, 2.88): the owner's own, read and revoked. Granting one is deciding its
  // `request_mandate` action above; a mandate's use is the call it covers, audited with its `via`.
  "coordinator.mandates.list": { permission: "coordinator.use", resource: "none" },
  "coordinator.mandates.revoke": { permission: "coordinator.use", resource: "none", audit: "decision" },
  // Watches (#1895, 2.91): the owner's cancel of one of their thread's watches, from the thread view.
  // The agent turns its own watches off through `watch_run`; this is never one of its tools.
  "coordinator.watches.cancel": { permission: "coordinator.use", resource: "none", audit: "decision" },
  // Feedback triggers (#1852, experimental flag `feedback-triggers`): answered only with the flag on
  // and the trigger stores wired. Read from the stores alone; no reviewer text, token or secret id.
  // Workspace-wide grants, so only an unrestricted scope holds them.
  "triggers.list": { permission: "triggers.read", resource: "none" },
  "triggers.get": { permission: "triggers.read", resource: "none" },
  // The intake journal (#1852, 2.80): envelopes only; `intake.get` with `payload` also needs
  // `artifacts.read`, checked against the caller's current credential before any text is read.
  "intake.list": { permission: "triggers.read", resource: "none" },
  "intake.get": { permission: "triggers.read", resource: "none" },
  // Pause or resume a binding (#1852, 2.81); `cancel` stops its lanes' runs as its trigger principal.
  "triggers.setEnabled": { permission: "triggers.manage", resource: "none", audit: "mutation" },
  "triggers.settleEffect": { permission: "triggers.manage", resource: "none", audit: "mutation" },
  // Evals (#2474, incubating flag `evals`): answered only with the flag on. The service holds each
  // call to the workflows an experiment runs and to who started it (evals/access.ts), and refuses
  // the writes to anyone but a person, whatever grants they hold.
  "evals.suites.list": { permission: "runs.read", resource: "none" },
  "evals.experiments.list": { permission: "runs.read", resource: "none" },
  "evals.experiments.get": { permission: "runs.read", resource: "none" },
  "evals.trials.list": { permission: "runs.read", resource: "none" },
  "evals.plan": { permission: "runs.start", resource: "none" },
  "evals.start": { permission: "runs.start", resource: "none", audit: "mutation" },
  "evals.cancel": { permission: "runs.control", resource: "none", audit: "mutation" },
  "evals.regrade": { permission: "runs.start", resource: "none", audit: "mutation" },
  // Writing a suite (#2476, 2.177), which is a file of the workspace's configuration.
  "evals.suites.get": { permission: "config.write", additionalPermissions: ["config.read"], resource: "none" },
  "evals.suites.choices": { permission: "config.write", additionalPermissions: ["config.read"], resource: "none" },
  "evals.suites.check": { permission: "config.write", additionalPermissions: ["config.read"], resource: "none" },
  "evals.suites.save": {
    permission: "config.write",
    additionalPermissions: ["config.read"],
    resource: "none",
    audit: "mutation",
  },
  "evals.cases.fromRun": {
    permission: "runs.read",
    additionalPermissions: ["artifacts.read"],
    resource: "run",
    param: "runId",
  },
  // The hook reads (#1938, experimental flag `hooks`): answered only with the flag on. Workspace
  // configuration, like `config.get`; a view never carries a command, an address or hook output.
  "hooks.list": { permission: "config.read", resource: "none" },
  "hooks.get": { permission: "config.read", resource: "none" },
  // The owner's acts (#1944, 2.132-2.134), absent on a --read-only daemon. Trust and revoke audit
  // themselves (hook-trust.ts: the reference and digests); a guard line would repeat them.
  "hooks.trust": { permission: "hooks.trust", resource: "none" },
  "hooks.revoke": { permission: "hooks.trust", resource: "none" },
  "hooks.test": { permission: "hooks.trust", resource: "none", audit: "mutation" },
  "hooks.deliveries.retry": { permission: "hooks.trust", resource: "none", audit: "mutation" },
  // A read: a run's deliveries only from a run the caller may read (hooks-model.ts).
  "hooks.deliveries.list": { permission: "config.read", resource: "none" },

  // Agent-designed UI (#1965, incubating flag `agent-ui`): answered only with the flag on. These two
  // read fixed registries and write nothing. A view's data is not read here: each binding is
  // resolved as its caller through that source's own row in this table.
  "ui.catalog": { permission: "ui.read", resource: "none" },
  "ui.views.validate": { permission: "ui.read", resource: "none" },
  // A person's own views (#1967). The view service decides whose a view is from the actor the
  // guard bound to the call; another principal's view answers as one that does not exist.
  "ui.views.list": { permission: "ui.read", resource: "none" },
  "ui.views.get": { permission: "ui.read", resource: "none" },
  // Proposing and keeping are different grants (ADR 0016, "Authority"). A save adds a draft or a
  // revision and moves nothing a person sees; a caller with `ui.propose` and not `ui.manage` (an
  // outside agent's credential, the coordinator's gateway) can call it and none of the five
  // below, and the service records what it saves as an agent's.
  "ui.views.save": { permission: "ui.propose", resource: "none", audit: "mutation" },
  // The person's own decisions: which revision they see, what is kept, renamed and deleted.
  "ui.views.activate": { permission: "ui.manage", resource: "none", audit: "mutation" },
  "ui.views.pin": { permission: "ui.manage", resource: "none", audit: "mutation" },
  "ui.views.unpin": { permission: "ui.manage", resource: "none", audit: "mutation" },
  "ui.views.rename": { permission: "ui.manage", resource: "none", audit: "mutation" },
  "ui.views.delete": { permission: "ui.manage", resource: "none", audit: "mutation" },
  // `ui.data.query` (#1968) names a view and a revision, never a run or a plan, and answers only
  // the caller's own view: there is no resource for the guard to check here. It needs the
  // viewer's own grant, `ui.data.read`, not `ui.read`: a caller that may read specs and propose
  // (an agent's credential, the coordinator's gateway) is refused here, at the outer method.
  // What the view shows is then read by calling each binding's method through the guard again,
  // as the caller: the second boundary, unchanged.
  "ui.data.query": { permission: "ui.data.read", resource: "none" },
  // A person's comments on their own view (#1972). Reading them is `ui.read`: a proposer reads
  // what the person asked for. Writing and resolving one are the person's own acts, `ui.manage`:
  // the guard refuses both to a credential that may only propose, so a comment is never an
  // agent's words recorded as the person's.
  "ui.feedback.list": { permission: "ui.read", resource: "none" },
  "ui.feedback.add": { permission: "ui.manage", resource: "none", audit: "mutation" },
  "ui.feedback.resolve": { permission: "ui.manage", resource: "none", audit: "mutation" },

  // Store-wide subscriptions are open to any principal: each notification is gated on its own
  // (guard.ts `notificationGate`). A run-scoped one needs `runs.read` and the run.
  subscribe: { permission: null, resource: "subscription" },
  // A subscription id is only ever looked up on the caller's own connection.
  unsubscribe: { permission: null, resource: "subscription" },

  maintenance: { permission: "daemon.maintenance", resource: "none", audit: "mutation" },
  "maintenance.runtime": { permission: "daemon.maintenance", resource: "none", audit: "mutation" },
};

/**
 * The capabilities `hello` advertises, and the grant each needs before a principal is told
 * about it. A capability not listed here is shown to a principal holding every permission
 * and to nobody else.
 */
export const CAPABILITY_PERMISSIONS: Readonly<Record<string, readonly Permission[]>> = {
  "operator.discover": [
    "host.telemetry.read",
    "runs.read",
    "artifacts.read",
    "workflows.read",
    "runs.start",
    "config.read",
    "plan.read",
  ],
  "operator.page": ["runs.read", "artifacts.read", "workflows.read", "config.read", "plan.read"],
  "operator.hostResources": ["host.telemetry.read"],
  "operator.config": ["config.read"],
  "operator.preflight": ["runs.start"],
  "operator.artifact": ["artifacts.read"],
  "inputs.revise": ["inputs.answer"],
  "inputs.replaceRevision": ["inputs.answer"],
  "inputs.revisionPending": ["runs.read"],
  "runs.admit": ["runs.start"],
  "runs.continue": ["runs.control"],
  "continuations.get": ["runs.read"],
  "continuations.reconcile": ["runs.control"],
  "admissions.get": ["runs.start"],
  "admissions.reconcile": ["runs.start"],
  "inputs.live": ["inputs.answer"],
  "runs.read": ["runs.read"],
  "runs.subscribe": ["runs.read"],
  // The app derives "can write" from this one capability (`useWritability`), so it is shown
  // to a principal that can make any run write at all; each method is still checked.
  "runs.control": ["runs.control", "runs.start", "inputs.answer", "claims.release"],
  "plan.read": ["plan.read"],
  "plan.write": ["plan.write"],
  "workflows.validateInputs": ["runs.start"],
};
