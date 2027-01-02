/**
 * The guard: a wrapper over an existing method table that authorizes every call against the
 * principal the transport bound to its context.
 *
 * It is a wrapper rather than a change to the methods because the methods are shared and
 * this is not their business: `guard(table)` returns a table with the same names and param
 * schemas whose handlers check, filter and audit around the originals. It works on any table
 * - `methodsFor(ctx)`, a test's injected table, or one carrying a method no daemon registers
 * yet - so the contract can be exercised without the daemon.
 *
 * Order, per call:
 *
 * 1. `checkOperation` - the transport calls it after the envelope parses and *before* the
 *    params do, so a caller learns nothing about a method's params it may not call. An
 *    operation missing from the inventory is refused even if the table answers it.
 * 2. Params validation - `dispatch`, unchanged.
 * 3. The handler below: the operation check again (a table used without the transport is
 *    not a bypass), then the resource check, then the original handler, then filtering of
 *    what it returned, then the audit record.
 *
 * A principal with an unrestricted scope skips step 3's resource work entirely, so the
 * owner sees exactly the daemon it always saw.
 */
import type { ScopedRuleGrantAuthority } from "@orrery/agents";
import { featureEnabled, OrreryError, isOrreryError, type ActorVia } from "@orrery/core";
import {
  AGENT_CHANGED,
  AGENT_UPDATE,
  CONFIG_CHANGED,
  EVENT_APPENDED,
  INPUT_ANSWERED,
  INPUT_INVALIDATED,
  INPUT_OPENED,
  PLAN_CHANGED,
  MEMORY_CHANGED,
  PEERS_CHANGED,
  COORDINATOR_CHANGED,
  COORDINATOR_UPDATE,
  TRIGGERS_CHANGED,
  EVALS_CHANGED,
  UI_CHANGED,
  HOOKS_CHANGED,
  DASHBOARD_SIGNIN_CHANGED,
  RUN_CHANGED,
  STEP_CHANGED,
  WORKFLOWS_CHANGED,
  isAfterRunsListCursor,
  runsListCursor,
  type ArtifactView,
  type ClaimView,
  type FileRef,
  type AgentsListResult,
  type HelloResult,
  type PeersMessagesGetResult,
  type ItemsListResult,
  type JournalListResult,
  type PlanItemView,
  type PlanJournalEntryView,
  type PlansListResult,
  type OpenInputView,
  type NotificationMessage,
  type RunsGetResult,
  type RunsEventsResult,
  type RunSummaryView,
  type WorkflowSummaryView,
  type SearchHit,
  type SearchResult,
} from "@orrery/protocol";
import type { OrreryEvent } from "@orrery/core";
import type { MethodContext, MethodTable } from "../methods.js";
import type { RunListScope } from "../read-model.js";
import {
  artifactEvent,
  eventWithoutArtifacts,
  journalWithoutArtifacts,
  runWithoutArtifacts,
} from "./artifact-projection.js";
import { actorOf, targetOf, type AuditRecord, type AuditSink } from "./audit.js";
import {
  artifactNotFound,
  mediaNotFound,
  workspaceFileNotFound,
  authForbidden,
  authRequired,
  claimNotFound,
  inputNotFound,
  planNotFound,
  runNotFound,
  workflowNotFound,
} from "./errors.js";
import {
  CAPABILITY_PERMISSIONS,
  FILE_REF_PERMISSIONS,
  MOBILE_OPERATIONS,
  OPERATIONS,
  type OperationSpec,
} from "./operations.js";
import type { OwnershipStore } from "./ownership.js";
import {
  PERMISSIONS,
  PLAN_PERMISSIONS,
  holds,
  holdsMobile,
  holdsPlan,
  planAllowed,
  plansRestricted,
  runsUnrestricted,
  workflowAllowed,
  type Permission,
  type Principal,
} from "./principal.js";
import { RunAccess, type ResourceResolver } from "./resources.js";
import type { WorkspaceRead } from "../files/model.js";

export interface RequestMeta {
  /**
   * `dashboard`: a browser session's request under `/dashboard/` (#2006). `coordinator`: the
   * coordinator's gateway, reading on behalf of a thread's owner (#1881), or the daemon making an
   * approved coordinator action's call as its approver (#1885, with `via`).
   */
  transport: "http" | "socket" | "dashboard" | "coordinator" | "hook";
  /** The peer address, or the client address a trusted proxy forwarded. */
  remote?: string | undefined;
  /**
   * Set only by the daemon's coordinator execution path (`startDaemon`), never from a request: the
   * thread and action an approved call is made for. It rides on the bound actor (`mutationActor`)
   * into the events the call writes, and on every audit record of the call.
   */
  via?: ActorVia | undefined;
  /**
   * For `coordinator` only: the thread whose hosted session made the call, as the coordinator's
   * own service knows it (#1973). Set by the daemon's gateway from its session binding and by
   * nothing a request carries, so a method may treat it as verified: an HTTP or socket call
   * never has one. For an approved action's call (and a call an approval covers, #1974) the daemon's
   * execution path sets it from `via` as well, with the action whose approval the call is made
   * under (`actionId`), which a view's revision records in `author.via`.
   */
  coordinator?: { threadId: string; actionId?: string } | undefined;
  /**
   * Set only by the daemon's hook execution path (`hookOperatorExecute`, #1943), never from a
   * request: a synchronous check the guard calls as the very last step before the operation's
   * inner handler, after every resource, ownership and credential await of its own, with no await
   * in between. Anything but `true`, or a throw, and the handler is not called: the call is refused
   * `HOOK_UNTRUSTED` and audited as `authz.denied` (reason `hook-trust-changed`, with `via`). It
   * rides on the binding, so a guarded method the handler dispatches to (`invokeLegacy`) asks it
   * again before its own handler. Absent, the guard behaves exactly as without it.
   */
  beforeHandle?: (() => boolean) | undefined;
}

interface Binding {
  principal: Principal;
  meta: RequestMeta;
}

const bindings = new WeakMap<object, Binding>();

/**
 * A copy of `ctx` that carries `principal`. The binding lives in a WeakMap keyed by the copy,
 * so it cannot be forged by a field a caller controls and it does not change `MethodContext`.
 */
export function bindPrincipal(ctx: MethodContext, principal: Principal, meta: RequestMeta): MethodContext {
  const bound = { ...ctx };
  bindings.set(bound, { principal, meta });
  return bound;
}

export function principalOf(ctx: MethodContext): Binding | undefined {
  return bindings.get(ctx);
}

/** A refusal the guard decided on: the error the caller sees, and the reason only the audit log sees. */
class Denied extends Error {
  constructor(
    readonly error: Error,
    readonly reason: string,
  ) {
    super(reason);
  }
}

/** The engine feed, for attributing a started run at `run.created` (see `startOwned`). */
export interface AdmissionSource {
  subscribe(listener: (event: OrreryEvent) => void, filter?: { runId?: string | undefined }): () => void;
}

export interface AuthorizerOptions {
  resolver: ResourceResolver;
  /** Live-answer acceptance rechecks credentials under the owner lease. */
  currentPrincipal?: (principal: Principal) => Principal;
  ownership: OwnershipStore;
  audit?: AuditSink | undefined;
  admissions?: AdmissionSource | undefined;
  now?: (() => Date) | undefined;
}

const RUN_NOTIFICATIONS = new Set<string>([
  RUN_CHANGED,
  STEP_CHANGED,
  AGENT_UPDATE,
  INPUT_OPENED,
  INPUT_ANSWERED,
  INPUT_INVALIDATED,
  EVENT_APPENDED,
  // A scoped invalidation naming a root run (#377): runs.read and that run, like the rest.
  PEERS_CHANGED,
]);

/** Pages are read this long when a restricted list has to see everything to filter it. */
const PAGE = 500;
/** How many workspace reads are remembered as written to the audit log. */
const MAX_READS_SEEN = 4096;
/** How long after a listing (`auditListing`) another by the same caller of the same run is not recorded. */
const LISTING_AUDIT_MS = 60_000;
/** Reads taken through the list scope before a moving ownership fails the list closed. */
const SCOPED_ATTEMPTS = 3;

/** Retryable, and names nothing: not which run moved, nor that one was visible. */
function visibilityMoved(): OrreryError {
  return new OrreryError("RUN_STATE", "run visibility changed while this list was read; try again");
}

/**
 * What a restricted principal's list reads are filtered through (#367): its runs, by the same
 * root rule every other check uses. A store-wide artifact listing also leaves out dry runs'
 * artifacts, as it did when it was rebuilt from a default `runs.list`.
 *
 * It remembers every run it let through, so the guard can judge them again once the read
 * that built the rows has finished, against ownership as it is then.
 */
class GuardListScope implements RunListScope {
  applied = false;
  private readonly allowed = new Set<string>();

  constructor(
    private readonly runs: RunAccess,
    private readonly principal: Principal,
  ) {}

  reset(): void {
    this.applied = false;
    this.allowed.clear();
  }

  async visible(runId: string): Promise<boolean> {
    const ok = await this.runs.allows(this.principal, runId, "read");
    if (ok) this.allowed.add(runId);
    return ok;
  }

  async artifactsVisible(runId: string): Promise<boolean> {
    // A run's dry-run flag is fixed at `run.created`; only its visibility can move.
    return (await this.visible(runId)) && !(await this.runs.dryRun(runId));
  }

  /** Whether every run let through is still visible now, judged against one read of ownership. */
  stillAllowed(): Promise<boolean> {
    return this.runs.allowsAll(this.principal, this.allowed, "read");
  }
}

// eslint-disable-next-line @typescript-eslint/no-explicit-any -- params are whatever the method's schema produced.
type Params = any;

/** A caller as the audit log tells them apart: the same credential from another address is another one. */
const callerOf = (principal: Principal, { transport, remote }: RequestMeta) => [
  principal.id,
  principal.credentialId,
  transport,
  remote,
];

export class Authorizer {
  readonly runs: RunAccess;
  private readonly audit: AuditSink | undefined;
  private readonly now: () => Date;
  private readonly currentPrincipal: AuthorizerOptions["currentPrincipal"];
  /** The workspace reads already in the audit log (`workspaceRead`), oldest first. */
  private readonly readsSeen = new Set<string>();
  /** When a listing was last written to the audit log (`listed`), by caller and run, oldest first. */
  private readonly listingsSeen = new Map<string, number>();

  constructor(opts: AuthorizerOptions) {
    this.runs = new RunAccess(opts.resolver, opts.ownership);
    this.audit = opts.audit;
    this.now = opts.now ?? (() => new Date());
    this.currentPrincipal = opts.currentPrincipal;
  }

  get resolver(): ResourceResolver {
    return this.runs.resolver;
  }

  // ------------------------------------------------------------------ operations

  /**
   * The operation check, before params are parsed. `exists` is whether the table answers the
   * method: an un-inventoried method nobody answers falls through to `PROTOCOL_METHOD`, which
   * discloses nothing `hello` does not; an un-inventoried method somebody *does* answer is
   * refused, because that is the bypass deny-by-default exists to stop.
   */
  checkOperation(principal: Principal, method: string, exists: boolean, meta: RequestMeta): void {
    // The audience fence (#472), ahead of everything else. A device may call the mobile
    // operations and nothing more, whether or not anything answers the method it named: an
    // unknown method is refused like a known one, so a device learns nothing from the difference.
    const mobile = Object.hasOwn(MOBILE_OPERATIONS, method) ? MOBILE_OPERATIONS[method] : undefined;
    if (principal.device) {
      if (!mobile || !holdsMobile(principal, mobile)) {
        const reason = mobile ? `missing-permission:${mobile}` : "device-audience";
        this.deny(principal, meta, method, undefined, "AUTH_FORBIDDEN", reason);
        throw authForbidden();
      }
      return;
    }
    if (mobile) {
      this.deny(principal, meta, method, undefined, "AUTH_FORBIDDEN", "not-a-device");
      throw authForbidden();
    }
    if (method.startsWith("requests.") && (!holds(principal, "runs.start") || !holds(principal, "plan.write"))) {
      this.deny(principal, meta, method, undefined, "AUTH_FORBIDDEN", "request-submission-not-permitted");
      throw authForbidden();
    }
    if (
      (method === "inputs.revise" || method === "inputs.replaceRevision") &&
      (!holds(principal, "inputs.answer") || !holds(principal, "runs.control"))
    ) {
      this.deny(principal, meta, method, undefined, "AUTH_FORBIDDEN", "revision-not-permitted");
      throw authForbidden();
    }
    const spec = OPERATIONS[method];
    if (!spec) {
      if (!exists) return;
      this.deny(principal, meta, method, undefined, "AUTH_FORBIDDEN", "operation-not-inventoried");
      throw authForbidden();
    }
    const missing = missingGrant(principal, spec);
    if (missing) {
      // The hook acts (#1944) with the `hooks` flag off: no daemon answers them and no credential
      // issued then holds their grant, so they answer as any unknown method does
      // (`PROTOCOL_METHOD`) rather than naming a grant nobody can hold.
      if (!exists && missing === "hooks.trust" && !featureEnabled("hooks")) return;
      this.deny(principal, meta, method, undefined, "AUTH_FORBIDDEN", `missing-permission:${missing}`);
      throw authForbidden();
    }
  }

  /** The methods of `names` this principal may call - what `hello.methods` tells it. */
  permittedMethods(principal: Principal, names: readonly string[]): string[] {
    return names.filter((name) => {
      const spec = OPERATIONS[name];
      const mobile = Object.hasOwn(MOBILE_OPERATIONS, name) ? MOBILE_OPERATIONS[name] : undefined;
      if (principal.device) return spec !== undefined && mobile !== undefined && holdsMobile(principal, mobile);
      return (
        spec !== undefined &&
        mobile === undefined &&
        missingGrant(principal, spec) === undefined &&
        (name !== "operator.artifact" || holds(principal, "runs.read")) &&
        (!name.startsWith("requests.") || holds(principal, "runs.start")) &&
        (!(name === "inputs.revise" || name === "inputs.replaceRevision") || holds(principal, "runs.control"))
      );
    });
  }

  /** Same credential-pinned authority for transport calls and trusted durable recovery. */
  executionResumeAuthority(principal: Principal): NonNullable<MethodContext["executionResumeAuthority"]> {
    return {
      actor: {
        principalId: principal.id,
        ...(principal.credentialId ? { credentialId: principal.credentialId } : {}),
      },
      authorize: async (origin) => {
        if (!this.currentPrincipal) throw authRequired();
        const current = this.currentPrincipal(principal);
        if (
          current.id !== principal.id ||
          current.credentialId !== principal.credentialId ||
          current.id !== origin.actor.principalId ||
          !holds(current, "runs.control") ||
          !holds(current, "runs.start") ||
          (origin.request && !holds(current, "plan.write")) ||
          !workflowAllowed(current.scope, origin.workflowId)
        )
          throw authForbidden();
        if (!(await this.runs.allows(current, origin.rootId))) throw runNotFound(origin.rootId);
      },
    };
  }

  /** Inactive persistence owner seam; no method/endpoint registration. Same original-principal
   * permissions.grant semantics as live standing answers, with a captured authority ceiling. */
  scopedRuleGrantAuthority(
    principal: Principal,
    review: {
      readonly readAuthorityRevision: () => Promise<string>;
      readonly verifyApproval: ScopedRuleGrantAuthority["verifyApproval"];
      readonly assertCommitCurrent: ScopedRuleGrantAuthority["assertCommitCurrent"];
    },
  ): ScopedRuleGrantAuthority {
    const original: Principal = {
      ...principal,
      permissions: new Set(principal.permissions),
      scope: structuredClone(principal.scope),
    };
    const capturedGrant = holds(original, "permissions.grant");
    const readRevision = review.readAuthorityRevision;
    const verifyApproval = review.verifyApproval;
    const assertCommitCurrent = review.assertCommitCurrent;
    const check = () => {
      if (!this.currentPrincipal) throw authRequired();
      const current = this.currentPrincipal(original);
      if (
        !capturedGrant ||
        current.id !== original.id ||
        current.credentialId !== original.credentialId ||
        !holds(current, "permissions.grant")
      )
        throw authForbidden();
    };
    return Object.freeze({
      actor: Object.freeze({
        principalId: original.id,
        ...(original.credentialId ? { credentialId: original.credentialId } : {}),
      }),
      authorizeGrant: async () => {
        check();
        const revision = await readRevision();
        check();
        if (!revision.trim()) throw authForbidden();
        return revision;
      },
      verifyApproval,
      assertCommitCurrent: (
        ...[command, actor, proof]: Parameters<ScopedRuleGrantAuthority["assertCommitCurrent"]>
      ): undefined => {
        check();
        if (actor.principalId !== original.id || actor.credentialId !== original.credentialId) throw authForbidden();
        // The protected review owner must synchronously validate the exact approval and
        // current authority revision. Async observation alone is not a commit capability.
        if (assertCommitCurrent(command, actor, proof) !== undefined) throw authForbidden();
        check();
        return undefined;
      },
    });
  }

  /** Attribute a root run to a principal. The integration seam for `ControlModel.startRun`. */
  attributeRun(runId: string, principal: Principal): void {
    this.runs.ownership.record(runId, principal.id);
  }

  // ----------------------------------------------------------------- the table

  guard(table: MethodTable): MethodTable {
    const guarded: MethodTable = {};
    for (const [name, method] of Object.entries(table)) {
      const spec = OPERATIONS[name];
      guarded[name] = {
        params: method.params,
        handle: async (params: Params, ctx: MethodContext) => {
          const bound = principalOf(ctx);
          // No principal is no call: a context that did not come through an authenticating
          // transport is refused, never treated as local.
          if (!bound) throw authRequired();
          const { principal, meta } = bound;
          this.checkOperation(principal, name, true, meta);
          if (!spec) {
            this.deny(principal, meta, name, params, "AUTH_FORBIDDEN", "operation-not-inventoried");
            throw authForbidden();
          }
          const missing = missingGrant(principal, spec);
          if (missing) {
            this.deny(principal, meta, name, params, "AUTH_FORBIDDEN", `missing-permission:${missing}`);
            throw authForbidden();
          }
          const listScope = runsUnrestricted(principal.scope) ? undefined : new GuardListScope(this.runs, principal);
          const invocation = bindPrincipal(
            {
              ...ctx,
              ...(listScope ? { listScope } : {}),
              readScope: {
                // Restricted: only the named run, which `case "search"` authorizes first.
                runs: runsUnrestricted(principal.scope) ? "all" : "named",
                artifacts: holds(principal, "artifacts.read"),
              },
              mutationActor: {
                principalId: principal.id,
                ...(principal.credentialId ? { credentialId: principal.credentialId } : {}),
                ...(meta.via ? { via: { ...meta.via } } : {}),
              },
              ...(spec.resource === "file"
                ? { recordWorkspaceRead: (read: WorkspaceRead) => this.workspaceRead(principal, meta, name, read) }
                : {}),
              // The files of a run's workspace are listed for a caller who may ask for them (#2544).
              ...(spec.auditListing ? { listsWorkspaceFiles: readsWorkspaces(principal, meta) } : {}),
              // A plan read that would look inside an item's run asks first (#366).
              ...(seesEveryRun(principal) ? {} : { planRunVisible: (runId: string) => this.seesRun(principal, runId) }),
              // `plans.list` builds views only for plans in scope (#366); the guard filters again.
              ...(plansRestricted(principal.scope)
                ? { planScope: (plan: { id: string; key: string }) => planAllowed(principal.scope, plan) }
                : {}),
              configurationAuthority: async (write, read = true, grant = false) => {
                if (!this.currentPrincipal) throw authRequired();
                const current = this.currentPrincipal(principal);
                if (
                  current.id !== principal.id ||
                  current.credentialId !== principal.credentialId ||
                  (read && !holds(current, "config.read")) ||
                  (write && !holds(current, "config.write")) ||
                  (grant && !holds(current, "permissions.grant"))
                )
                  throw authForbidden();
              },
              liveAnswerAuthority: {
                actor: {
                  principalId: principal.id,
                  ...(principal.credentialId ? { credentialId: principal.credentialId } : {}),
                },
                authorize: async (target, standing) => {
                  if (!this.currentPrincipal) throw authRequired();
                  const current = this.currentPrincipal(principal);
                  if (
                    current.id !== principal.id ||
                    current.credentialId !== principal.credentialId ||
                    !holds(current, "inputs.answer") ||
                    (standing && !holds(current, "permissions.grant"))
                  )
                    throw authForbidden();
                  if (!(await this.runs.allows(current, target.runId)))
                    throw inputNotFound(target.requestId, target.runId);
                },
              },
              executionResumeAuthority: this.executionResumeAuthority(principal),
              dryRunAuthority: async (workflowId) => {
                if (!this.currentPrincipal) throw authRequired();
                const current = this.currentPrincipal(principal);
                if (
                  current.id !== principal.id ||
                  current.credentialId !== principal.credentialId ||
                  !holds(current, "config.read") ||
                  !holds(current, "config.write") ||
                  !holds(current, "runs.start")
                )
                  throw authForbidden();
                if (!workflowAllowed(current.scope, workflowId)) throw workflowNotFound(workflowId);
              },
              runReadAuthority: async (runId) => {
                if (!this.currentPrincipal) throw authRequired();
                const current = this.currentPrincipal(principal);
                if (current.id !== principal.id || current.credentialId !== principal.credentialId)
                  throw authForbidden();
                if (!(await this.seesRun(current, runId))) throw runNotFound(runId);
              },
              attributeStartedRun: async (runId) => {
                this.attributeRun(runId, principal);
                await this.runs.ownership.flush(runId);
                if (this.runs.ownership.owner(runId) !== principal.id)
                  throw new OrreryError("INTERNAL", "run ownership could not be persisted; execution was not started");
              },
            },
            principal,
            meta,
          );
          // The caller's last-moment check (`beforeHandle`), synchronously and immediately before
          // each call of the inner handler: every await of the guard is behind it.
          const confirm = meta.beforeHandle;
          const gate = confirm
            ? () => {
                let current: unknown;
                try {
                  current = confirm();
                } catch {
                  current = false;
                }
                if (current !== true)
                  throw new Denied(
                    new OrreryError("HOOK_UNTRUSTED", "The caller's binding is no longer current; nothing was called"),
                    "hook-trust-changed",
                  );
              }
            : undefined;
          const original = gate
            ? (p: Params) => {
                gate();
                return method.handle(p, invocation);
              }
            : (p: Params) => method.handle(p, invocation);
          try {
            const result = await this.authorized(name, spec, principal, params, original, table, ctx, listScope, gate);
            if (spec.audit) this.operation(principal, meta, name, params, "succeeded", undefined, result);
            if (spec.auditListing) this.listed(principal, meta, name, params as { runId: string });
            return result;
          } catch (e) {
            if (e instanceof Denied) {
              const code = isOrreryError(e.error) ? e.error.code : (e.error as { code?: string }).code;
              this.deny(principal, meta, name, params, code ?? "AUTH_FORBIDDEN", e.reason);
              throw e.error;
            }
            if (name.startsWith("operator.") && ["AUTH_REQUIRED", "AUTH_INVALID", "AUTH_FORBIDDEN"].includes(codeOf(e)))
              this.deny(principal, meta, name, params, codeOf(e), "operator-authority-refused");
            if (spec.audit)
              this.operation(principal, meta, name, params, "failed", codeOf(e), undefined, refusedGateTarget(e));
            throw e;
          }
        },
      };
    }
    return guarded;
  }

  private async authorized(
    name: string,
    spec: OperationSpec,
    principal: Principal,
    params: Params,
    original: (p: Params) => unknown,
    table: MethodTable,
    ctx: MethodContext,
    listScope?: GuardListScope,
    gate?: () => void,
  ): Promise<unknown> {
    // Restricted in its runs: a plan list alone narrows plans, which `plan` below checks.
    const restricted = !runsUnrestricted(principal.scope);
    /* A restricted list is filtered inside the read model, through `listScope`, before any
       hidden run's log is read (#367). Visibility is judged before the reads that build the
       rows, so every run the scope let through is judged again after them, against one read
       of ownership: if ownership changed in between (a `forget` correcting a root), the read
       is taken again, and after SCOPED_ATTEMPTS the call fails closed with a retryable
       RUN_STATE and nothing of what was read. Only a table that never applies the scope - a
       test's, or a method no read model answers yet - gets the filter-afterwards path below;
       `undefined` means "use it". */
    const scoped = async (): Promise<unknown> => {
      if (!listScope) return undefined;
      for (let attempt = 0; attempt < SCOPED_ATTEMPTS; attempt++) {
        listScope.reset();
        const result = await original(params);
        if (!listScope.applied) return undefined;
        if (await listScope.stillAllowed()) return result;
      }
      throw new Denied(visibilityMoved(), "list-visibility-changed");
    };
    if (name === "hello") return this.hello(principal, (await original(params)) as HelloResult);
    // The second line behind `agents.list`'s own check (#1237): its pool fields are
    // configuration, so a caller without `config.read` never receives them.
    if (name === "agents.list" && !holds(principal, "config.read"))
      return withoutPoolFields((await original(params)) as AgentsListResult);

    switch (spec.resource) {
      case "none":
        return original(params);

      case "plan-list": {
        const result = (await original(params)) as PlansListResult;
        if (!plansRestricted(principal.scope)) return result;
        // The model already skipped hidden plans (`planScope`); this is the second line, for a
        // table that does not apply it.
        return { ...result, plans: result.plans.filter((plan) => planAllowed(principal.scope, plan)) };
      }

      case "plan":
        return this.plan(name, principal, params, original);
      case "subscription":
        return original(params);

      case "search": {
        const named = params.runId as string | undefined;
        if (restricted) {
          /* A caller limited to some runs searches one named run. Walking the store and asking
             run by run would read facts of hidden runs and spend this caller's deadline on
             them, so hidden work could change which visible hits are found and whether the
             answer says it was cut short. Workspace-wide search for a restricted caller waits
             for an authorization-scoped run catalog. */
          if (named === undefined) throw new Denied(authForbidden(), "search-needs-named-run");
          // A run the caller cannot see answers as one with no matches, never as a refusal.
          if (!(await this.runs.allows(principal, named, "read")))
            return { hits: [], scannedRuns: 0, asOf: this.now().toISOString() };
        }
        const result = (await original(params)) as SearchResult;
        const artifacts = holds(principal, "artifacts.read");
        // A second line behind the scan's own scope; it never calls the resolver.
        const hits: SearchHit[] = result.hits.filter(
          (hit) =>
            (artifacts || (hit.kind !== "artifact" && !artifactEvent(hit.type))) &&
            (!restricted || hit.runId === named),
        );
        return { ...result, hits };
      }

      case "run": {
        const runId = params.runId as string;
        // Reading a run may go through a borrowed audience; controlling or recovering it may not.
        const access =
          spec.permission === "runs.read" ||
          spec.permission === "artifacts.read" ||
          // A principal participant's own inbox (#1890) is a read of the run.
          name === "peers.inbox" ||
          name === "peers.ack"
            ? "read"
            : "act";
        if (restricted && !(await this.runs.allows(principal, runId, access)))
          throw new Denied(runNotFound(runId), "run-not-visible");
        // A peer cancel changes the whole tree's mailbox, not the run named (#377 review): it
        // needs control of the root itself, so a grant over one run never reaches its parent's or
        // siblings' messages. Judged at the root today anyway; this keeps it so if grants narrow.
        if (
          restricted &&
          (name === "peers.messages.cancel" || name === "peers.join" || name === "peers.send") &&
          !(await this.controlsRoot(principal, runId))
        )
          throw new Denied(runNotFound(runId), "peer-root-not-controlled");
        const result = await (restricted
          ? rethrowAs(original(params), "RUN_NOT_FOUND", () => runNotFound(runId))
          : original(params));
        // A peer message's artifact references (#377): none without `artifacts.read`, and never
        // one naming a run the caller cannot read. The count stays the message's own.
        if (name === "peers.messages.get")
          return this.peerMessageRefs(principal, restricted, result as PeersMessagesGetResult);
        if (!holds(principal, "artifacts.read")) {
          if (name === "runs.get") return runWithoutArtifacts(result as RunsGetResult);
          if (name === "runs.events") {
            const page = result as RunsEventsResult;
            // Retain scan cursors: even an entirely hidden page must allow forward/backward progress.
            return {
              ...page,
              events: page.events.filter((event) => !artifactEvent(event.type)).map(eventWithoutArtifacts),
            };
          }
        }
        return result;
      }

      case "run-list":
        if (!restricted) return original(params);
        return (await scoped()) ?? this.runsList(principal, params, original);

      case "input-list": {
        type Inputs = { inputs: OpenInputView[]; waiting: number };
        const fromScope = restricted ? ((await scoped()) as Inputs | undefined) : undefined;
        const result = fromScope ?? ((await original(params)) as Inputs);
        let inputs =
          restricted && !fromScope ? await this.visible(principal, result.inputs, (i) => i.runId) : result.inputs;
        if (!holds(principal, "artifacts.read")) inputs = inputs.map((input) => ({ ...input, artifacts: [] }));
        return { ...result, inputs, waiting: inputs.length };
      }

      case "claim-list": {
        if (!restricted) return original(params);
        const fromScope = await scoped();
        if (fromScope !== undefined) return fromScope;
        const result = (await original(params)) as { claims: ClaimView[] };
        return { ...result, claims: await this.visible(principal, result.claims, (c) => c.owner.runId) };
      }

      case "artifact-list":
        if (!restricted) return original(params);
        // One named run is authorized whole, as before; the scope filters a store-wide listing.
        if (params.runId === undefined) {
          const result = await scoped();
          if (result !== undefined) return result;
        }
        return this.artifactsList(principal, params, original, table, ctx, gate);

      case "artifact": {
        if (!restricted) return original(params);
        const runId =
          params.artifactId !== undefined
            ? await this.resolver.artifactRun(params.artifactId as string)
            : (params.runId as string);
        if (!runId || !(await this.runs.allows(principal, runId, "read")))
          throw new Denied(artifactNotFound(params), "artifact-not-visible");
        return rethrowAs(original(params), "ARTIFACT_MISSING", () => artifactNotFound(params));
      }

      case "file": {
        const ref = params.ref as FileRef;
        // What this kind needs, before anything is looked up (#2539). An unlisted kind is refused.
        const needed = spec.refPermissions;
        if (!needed || !Object.hasOwn(needed, ref.kind)) throw new Denied(authForbidden(), "file-kind-not-inventoried");
        const lacking = needed[ref.kind].find((permission) => !grants(principal, spec, permission));
        if (lacking) throw new Denied(authForbidden(), `missing-permission:${lacking}`);
        const meta = principalOf(ctx)?.meta;
        if (ref.kind === "workspace" && !(meta && readsWorkspaces(principal, meta)))
          throw new Denied(authForbidden(), "workspace-file-transport");
        if (!restricted) return original(params);
        const { runId, missing } = await this.fileOwner(ref);
        if (!runId || !(await this.runs.allows(principal, runId, "read")))
          throw new Denied(missing(), "file-not-visible");
        return original(params);
      }

      case "workflow": {
        // Linked documents are workspace resources, not made visible by owning a new run.
        // Work-item execution may settle the plan, so reading it alone is insufficient.
        if (name === "runs.start" || name === "runs.admit") {
          if (params.requestId !== undefined && !holds(principal, "plan.read"))
            throw new Denied(authForbidden(), "linked-request-not-permitted");
          if (params.workItemId !== undefined && (!holds(principal, "plan.read") || !holds(principal, "plan.write")))
            throw new Denied(authForbidden(), "linked-work-item-not-permitted");
        }
        const workflowId = params[spec.param ?? "workflowId"] as string;
        if (!workflowAllowed(principal.scope, workflowId))
          throw new Denied(workflowNotFound(workflowId), "workflow-not-in-scope");
        const call = () => original(params);
        // A restricted principal never sees `known`: the not-found is rebuilt without it.
        return principal.scope.workflows === "*"
          ? call()
          : rethrowAs(call(), "WORKFLOW_NOT_FOUND", () => workflowNotFound(workflowId));
      }

      case "workflow-list": {
        const result = (await original(params)) as { workflows: WorkflowSummaryView[] };
        if (principal.scope.workflows === "*") return result;
        return { ...result, workflows: result.workflows.filter((w) => workflowAllowed(principal.scope, w.id)) };
      }

      case "input":
        return this.answer(principal, params, original, restricted);

      case "claim": {
        if (!restricted) return original(params);
        const workItemId = params.workItemId as string;
        const runId = await this.resolver.claimRun(workItemId);
        if (!runId || !(await this.runs.allows(principal, runId)))
          throw new Denied(claimNotFound(workItemId), "claim-not-visible");
        return original(params);
      }
    }
  }

  /** `hello` tells a principal about the methods and capabilities it may actually use. */
  private hello(principal: Principal, result: HelloResult): HelloResult {
    const everything = PERMISSIONS.every((p) => holds(principal, p));
    const { storeDir, deployment, ...rest } = result;
    return {
      ...rest,
      // The store's path on disk is the configuration's business, and so is the installation's.
      ...(storeDir !== undefined && holds(principal, "config.read") ? { storeDir } : {}),
      ...(deployment !== undefined && holds(principal, "config.read") ? { deployment } : {}),
      capabilities: result.capabilities.filter((c) => {
        if (c === "inputs.revise" || c === "inputs.replaceRevision")
          return holds(principal, "inputs.answer") && holds(principal, "runs.control");
        if (c === "operator.artifact") return holds(principal, "artifacts.read") && holds(principal, "runs.read");
        if (c === "inputs.revisionPending") return holds(principal, "runs.read");
        // Operator capabilities name individual methods; every operation grant is required.
        if (c.startsWith("operator.") && OPERATIONS[c]?.permission)
          return this.permittedMethods(principal, [c]).length === 1;
        // A plan-scoped principal is told about the plan methods it may call for its plans.
        if (c === "plan.read" || c === "plan.write") return holdsPlan(principal, c);
        const needs = CAPABILITY_PERMISSIONS[c];
        return needs ? needs.some((p) => holds(principal, p)) : everything;
      }),
      ...(result.methods ? { methods: this.permittedMethods(principal, result.methods) } : {}),
      ...(result.hostReadingMethods
        ? { hostReadingMethods: this.permittedMethods(principal, result.hostReadingMethods) }
        : {}),
    };
  }

  /**
   * `inputs.answer` - a decision, which is the thing this story most has to get right.
   *
   * A standing rule (`always`) is its own grant, checked first. Then the gate itself: the
   * exact pending request, in a run the caller can see, inside the run the caller named if it
   * named one. A request this check cannot place is the same not-found `control.ts` gives for
   * an id that names nothing. Stale state - already answered, run no longer waiting, an option
   * that does not exist - is still the control model's to refuse, and it does, under the lease.
   */
  private async answer(
    principal: Principal,
    params: Params,
    original: (p: Params) => unknown,
    restricted: boolean,
  ): Promise<unknown> {
    if (params.always && !holds(principal, "permissions.grant"))
      throw new Denied(authForbidden(), "missing-permission:permissions.grant");
    if (!restricted) return original(params);
    const requestId = params.requestId as string;
    const named = params.runId as string | undefined;
    const notFound = () => inputNotFound(requestId, named);
    if (named !== undefined && !(await this.runs.allows(principal, named)))
      throw new Denied(notFound(), "input-run-not-visible");
    const open = await this.resolver.inputRun(requestId);
    if (open !== undefined) {
      if (!(await this.runs.allows(principal, open))) throw new Denied(notFound(), "input-not-visible");
      if (named !== undefined && !(await this.runs.within(open, named)))
        throw new Denied(notFound(), "input-run-mismatch");
    } else if (named === undefined) {
      // Not open, and no run to scope the search to: the control model would search the whole
      // store and might name a run this caller cannot see. Answered gates in a visible run are
      // still reported precisely when the caller passes that run's id.
      throw new Denied(notFound(), "input-not-open");
    }
    return original(params);
  }

  /**
   * The plan methods (#366). A plan outside a plan-scoped principal's scope is the not-found a
   * plan that does not exist gets, by id or by key, before the model reads anything. Inside a
   * visible plan, a principal is not shown the id of a run it could not read with `runs.read`
   * (the grant and its run scope, both): an item's `runId` and `claim` are omitted, and the
   * journal drops those ids from its entries and summaries. `schedule.explain` asks before it
   * reads an item's run (`planRunVisible`). Plan structure - items, edges, risks, decisions - is the plan's, and
   * a principal that may see the plan sees all of it (per-item access is not a goal).
   */
  private async plan(
    name: string,
    principal: Principal,
    params: Params,
    original: (p: Params) => unknown,
  ): Promise<unknown> {
    const planId = params.planId as string;
    const redact = !seesEveryRun(principal);
    if (plansRestricted(principal.scope) && !(await this.planVisible(principal, planId)))
      throw new Denied(planNotFound(planId), "plan-not-visible");
    let result = await original(params);
    if (name === "journal.list") {
      if (!holds(principal, "artifacts.read")) result = journalWithoutArtifacts(result as JournalListResult);
      if (redact) result = await this.journalWithoutHiddenRuns(principal, result as JournalListResult);
    }
    if (name === "items.list" && redact) {
      const page = result as ItemsListResult;
      const items: PlanItemView[] = [];
      for (const item of page.items) items.push(await this.itemWithoutHiddenRuns(principal, item));
      result = { ...page, items };
    }
    return result;
  }

  /** Whether a plan, named by id or key, exists and is in the principal's plan scope. */
  private async planVisible(principal: Principal, idOrKey: string): Promise<boolean> {
    if (!plansRestricted(principal.scope)) return true;
    let plan: { id: string; key: string } | undefined;
    try {
      plan = await this.resolver.plan?.(idOrKey);
    } catch {
      // A store this check cannot read is a plan it cannot vouch for.
      return false;
    }
    return plan !== undefined && planAllowed(principal.scope, plan);
  }

  /** Whether the principal could read this run: `runs.read`, and the run in its run scope. */
  private async seesRun(principal: Principal, runId: string): Promise<boolean> {
    return holds(principal, "runs.read") && (await this.runs.allows(principal, runId, "read"));
  }

  private async itemWithoutHiddenRuns(principal: Principal, item: PlanItemView): Promise<PlanItemView> {
    const { runId, claim, ...rest } = item;
    return {
      ...rest,
      ...(claim && (await this.seesRun(principal, claim.runId)) ? { claim } : {}),
      ...(runId !== undefined && (await this.seesRun(principal, runId)) ? { runId } : {}),
    };
  }

  /**
   * Every run id a journal page names, in `runId` fields wherever they sit (origins, entity
   * origins, dispatch payloads, a work item and its updates) and in the summary a payload's
   * JSON can carry. A hidden one's field is removed, and its text in a summary is replaced.
   */
  private async journalWithoutHiddenRuns(principal: Principal, page: JournalListResult): Promise<JournalListResult> {
    const named = new Set<string>();
    for (const entry of page.entries) collectRunIds(entry, named);
    const hidden = new Set<string>();
    for (const runId of named) if (!(await this.seesRun(principal, runId))) hidden.add(runId);
    if (hidden.size === 0) return page;
    return {
      ...page,
      entries: page.entries.map((entry) => {
        const visible = withoutRunIds(entry, hidden) as PlanJournalEntryView;
        let summary = visible.summary;
        for (const runId of hidden) summary = summary.split(runId).join("(hidden run)");
        return { ...visible, summary };
      }),
    };
  }

  private async runsList(principal: Principal, params: Params, original: (p: Params) => unknown): Promise<unknown> {
    type Page = { runs: RunSummaryView[]; total: number; asOf: string; nextCursor?: string };
    const rows: RunSummaryView[] = [];
    const seen = new Set<string>();
    let last: Page;
    // Visibility first, on plain rows: the operations facts (the log's tail, the lease) are
    // read only for the rows this principal is then shown, never for a hidden run (#340).
    // The cursor is applied here, after visibility, so it walks the rows this caller sees.
    const { operations, cursor, ...plain } = params;
    for (let offset = 0; ;) {
      last = (await original({ ...plain, limit: PAGE, offset })) as Page;
      for (const row of last.runs) {
        if (seen.has(row.id)) continue;
        seen.add(row.id);
        // A root nobody started may borrow its readers from another run (#1402), which only its
        // `run.created` says; a row cannot, so such a root is resolved from its log instead.
        if (row.parentRunId !== undefined || row.startedBy !== undefined)
          this.runs.learn(row.id, {
            workflowId: row.workflowId,
            parentRunId: row.parentRunId,
            ...(row.dryRun ? { dryRun: true } : {}),
            startedBy: row.startedBy?.principalId,
          });
        rows.push(row);
      }
      offset += last.runs.length;
      if (last.runs.length === 0 || offset >= last.total) break;
    }
    const visible = await this.visible(principal, rows, (r) => r.id);
    const after = cursor === undefined ? visible : visible.filter((r) => isAfterRunsListCursor(r, cursor as string));
    let page = after.slice(params.offset as number, (params.offset as number) + (params.limit as number));
    const more = (params.offset as number) + page.length < after.length && page.length > 0;
    const nextCursor = more ? runsListCursor(page[page.length - 1]!) : undefined;
    if (operations === true && page.length) {
      const detailed = (await original({
        ...plain,
        runIds: page.map((r) => r.id),
        operations: true,
        offset: 0,
        limit: page.length,
      })) as Page;
      const byId = new Map(detailed.runs.map((r) => [r.id, r]));
      // A row that moved out of the filter between the two reads keeps its plain form.
      page = page.map((r) => byId.get(r.id) ?? r);
    }
    const { nextCursor: _inner, ...rest } = last;
    return { ...rest, runs: page, total: visible.length, ...(nextCursor ? { nextCursor } : {}) };
  }

  /**
   * The run a file ref (#2534) belongs to, and what a ref of its kind that names nothing answers:
   * a caller who may not see the run gets exactly that. A new kind does not compile without a case.
   */
  private async fileOwner(ref: FileRef): Promise<{ runId: string | undefined; missing: () => OrreryError }> {
    switch (ref.kind) {
      case "artifact":
        return {
          runId: await this.resolver.artifactRun(ref.artifactId),
          missing: () => artifactNotFound({ artifactId: ref.artifactId }),
        };
      case "media":
        // The caller named the run. Whether that run names the media is the resolver's to check.
        return { runId: ref.runId, missing: () => mediaNotFound(ref) };
      case "workspace":
        return { runId: ref.runId, missing: workspaceFileNotFound };
    }
  }

  /**
   * `artifacts.list` for a restricted principal. `ArtifactView` does not carry its run, so a
   * store-wide listing is rebuilt from the runs the principal can see, one run at a time, in
   * the read model's own order (name, version, id).
   */
  private async artifactsList(
    principal: Principal,
    params: Params,
    original: (p: Params) => unknown,
    table: MethodTable,
    ctx: MethodContext,
    gate?: () => void,
  ): Promise<unknown> {
    type Page = { artifacts: ArtifactView[]; total: number; asOf: string };
    const all = async (runId: string): Promise<Page & { rows: ArtifactView[] }> => {
      const rows: ArtifactView[] = [];
      let page: Page;
      for (let offset = 0; ;) {
        page = (await original({ ...params, runId, limit: PAGE, offset })) as Page;
        rows.push(...page.artifacts);
        offset += page.artifacts.length;
        if (page.artifacts.length === 0 || offset >= page.total) break;
      }
      return { ...page!, rows };
    };
    if (params.runId !== undefined) {
      const runId = params.runId as string;
      if (!(await this.runs.allows(principal, runId, "read"))) {
        // The same answer a run with no artifacts - or no existence - gets.
        const page = (await original(params)) as Page;
        return { ...page, artifacts: [], total: 0 };
      }
      return original(params);
    }
    const runsList = table["runs.list"];
    const asOf = this.now().toISOString();
    if (!runsList) return { artifacts: [], total: 0, asOf };
    const listed = (await this.runsList(principal, { offset: 0, limit: Number.MAX_SAFE_INTEGER }, (p) => {
      gate?.();
      return runsList.handle(p, ctx);
    })) as { runs: RunSummaryView[] };
    const rows: ArtifactView[] = [];
    let stamp = asOf;
    for (const run of listed.runs) {
      const page = await all(run.id);
      rows.push(...page.rows);
      stamp = page.asOf;
    }
    rows.sort((a, b) => a.name.localeCompare(b.name) || a.version - b.version || a.id.localeCompare(b.id));
    return {
      artifacts: rows.slice(params.offset as number, (params.offset as number) + (params.limit as number)),
      total: rows.length,
      asOf: stamp,
    };
  }

  /**
   * A peer message's artifact references are the sender's claims, not facts: `runId` may be left
   * out or may name the wrong run. For a restricted caller each one is judged by the run that
   * really holds the artifact, and by the run it claims when it claims one; an artifact the store
   * does not place is withheld (#377 review).
   */
  private async peerMessageRefs(
    principal: Principal,
    restricted: boolean,
    result: PeersMessagesGetResult,
  ): Promise<PeersMessagesGetResult> {
    const { message } = result;
    const refs = [];
    if (holds(principal, "artifacts.read"))
      for (const ref of message.artifactRefs)
        if (!restricted || (await this.peerRefVisible(principal, ref))) refs.push(ref);
    if (refs.length === message.artifactRefs.length) return result;
    // The count stays the message's own, as `peers.messages.list` shows it to the same caller: a
    // reader learns that references were withheld, never which.
    return { message: { ...message, artifactRefs: refs } };
  }

  private async controlsRoot(principal: Principal, runId: string): Promise<boolean> {
    const root = await this.runs.root(runId);
    return root !== undefined && (await this.runs.allows(principal, root.rootRunId, "act"));
  }

  private async peerRefVisible(principal: Principal, ref: { artifactId: string; runId?: string | undefined }) {
    const owner = await this.resolver.artifactRun(ref.artifactId);
    if (owner === undefined || !(await this.runs.allows(principal, owner, "read"))) return false;
    return ref.runId === undefined || ref.runId === owner || (await this.runs.allows(principal, ref.runId, "read"));
  }

  private async visible<T>(principal: Principal, rows: readonly T[], runOf: (row: T) => string): Promise<T[]> {
    const out: T[] = [];
    // Only lists use it, so a read.
    for (const row of rows) if (await this.runs.allows(principal, runOf(row), "read")) out.push(row);
    return out;
  }

  // ------------------------------------------------------------- notifications

  /**
   * Whether one pushed notification may reach this principal. Run notifications need
   * `runs.read` and the run; the store-wide ones each need their own read grant. A method
   * this gate does not know is withheld - a newer push is not a bypass either.
   */
  async allowsNotification(principal: Principal, method: string, params: Record<string, unknown>): Promise<boolean> {
    // A device is sent none of these: its own feed comes with the mobile read facade (#472).
    if (principal.device) return false;
    if (method === EVENT_APPENDED && !holds(principal, "artifacts.read")) {
      const event = params.event as { type?: string } | undefined;
      if (!event?.type || artifactEvent(event.type)) return false;
    }
    if (RUN_NOTIFICATIONS.has(method))
      return holds(principal, "runs.read") && (await this.runs.allows(principal, String(params.runId), "read"));
    switch (method) {
      case AGENT_CHANGED:
        return holds(principal, "agents.read");
      case CONFIG_CHANGED:
        return holds(principal, "config.read");
      case PLAN_CHANGED:
        return holdsPlan(principal, "plan.read") && (await this.planVisible(principal, String(params.planId)));
      case WORKFLOWS_CHANGED:
        return holds(principal, "workflows.read") && workflowAllowed(principal.scope, String(params.id));
      // Names no entry. Which changes reach this subscriber at all is decided before this, by
      // whose entries they touched (`MemoryModel.changesFor`, #1397).
      case MEMORY_CHANGED:
        return holds(principal, "memory.read");
      // Only ever about the subscriber's own threads: which changes reach it at all is decided
      // before this, by whose thread they touched (`CoordinatorModel.changesFor`, #1880).
      case COORDINATOR_CHANGED:
      case COORDINATOR_UPDATE:
        return holds(principal, "coordinator.use");
      // Ids only (#1852); every binding in the workspace is visible to a holder of the grant.
      case TRIGGERS_CHANGED:
        return holds(principal, "triggers.read");
      // Names an experiment and nothing in it. Which ones reach this subscriber is decided before
      // this, by what they run and who started them (`EvalsService.changesFor`, #2474).
      case EVALS_CHANGED:
        return holds(principal, "runs.read");
      // Names a view and carries no content. Whose views reach this subscriber is decided
      // before this, by who owns them (`UiViewService.changesFor`, #1967).
      case UI_CHANGED:
        return holds(principal, "ui.read");
      // Names no hook: the daemon's hooks may have changed (#1938). Read as `hooks.list` is. And
      // what `dashboard.signin.pending` needs (#2018, 2.106): that frame names no request, but
      // that one exists at all is the read's to tell.
      case HOOKS_CHANGED:
      case DASHBOARD_SIGNIN_CHANGED:
        return holds(principal, "config.read");
      default:
        return false;
    }
  }

  /**
   * Whether a run notification may become a `mobile.invalidated` for this device (#472). The
   * same per-notification rule as above, for the one audience it refuses outright: the device
   * must hold `mobile.read`, the notification must be about a run, and that run must be one the
   * device's own scope reads. Nothing of the notification is sent; the feed derives a collection,
   * a run id and a position from it (mobile-watch.ts).
   */
  async allowsMobileInvalidation(
    principal: Principal,
    method: string,
    params: Record<string, unknown>,
  ): Promise<boolean> {
    if (!principal.device || !holdsMobile(principal, "mobile.read")) return false;
    if (!RUN_NOTIFICATIONS.has(method) || typeof params.runId !== "string") return false;
    return this.runs.allows(principal, params.runId, "read");
  }

  /** Authorize and project for this recipient, without changing a shared frame or stored event. */
  async projectNotification(
    principal: Principal,
    message: NotificationMessage,
  ): Promise<NotificationMessage | undefined> {
    const params = (message.params ?? {}) as Record<string, unknown>;
    if (!(await this.allowsNotification(principal, message.method, params))) return undefined;
    if (message.method !== EVENT_APPENDED || holds(principal, "artifacts.read")) return message;
    return { ...message, params: { ...params, event: eventWithoutArtifacts(params.event as OrreryEvent) } };
  }

  /**
   * `subscribe` over the socket. A run-scoped stream needs `runs.read`; for a run the caller
   * cannot see it is answered exactly as one for a run that does not exist - a subscription
   * that replays nothing and delivers nothing - so `replayed` is never a count of hidden events.
   */
  async subscribeScope(
    principal: Principal,
    runId: string | undefined,
    meta: RequestMeta,
  ): Promise<"replay" | "silent"> {
    if (principal.device) {
      this.deny(principal, meta, "subscribe", undefined, "AUTH_FORBIDDEN", "device-audience");
      throw authForbidden();
    }
    if (runId === undefined) return "replay";
    if (!holds(principal, "runs.read")) {
      this.deny(principal, meta, "subscribe", { runId }, "AUTH_FORBIDDEN", "missing-permission:runs.read");
      throw authForbidden();
    }
    if (await this.runs.allows(principal, runId, "read")) return "replay";
    this.deny(principal, meta, "subscribe", { runId }, "SUBSCRIPTION_SILENCED", "run-not-visible");
    return "silent";
  }

  // --------------------------------------------------------------------- audit

  private record(entry: Omit<AuditRecord, "at">): void {
    this.audit?.record({ at: this.now().toISOString(), ...entry });
  }

  deny(
    principal: Principal | undefined,
    meta: RequestMeta,
    operation: string | undefined,
    params: unknown,
    code: string,
    reason: string,
  ): void {
    this.record({
      event: principal ? "authz.denied" : "authn.denied",
      transport: meta.transport,
      ...(principal ? { actor: actorOf(principal) } : {}),
      ...(operation ? { operation } : {}),
      target: operationTarget(operation, params),
      outcome: "denied",
      code,
      reason,
      remote: meta.remote,
      ...(meta.via ? { via: { ...meta.via } } : {}),
    });
  }

  /**
   * One look at a file of a run's workspace (#2539): the run, the path and the version, never what is
   * in it. A file read in a thousand pieces is one entry: an entry is written once for a caller at an
   * address, a file and a version (while this daemon runs and remembers it, `MAX_READS_SEEN`),
   * whichever of the two methods came first. So is one that failed, for each reason. A refusal is
   * written every time, with the reason the caller is not told.
   */
  private workspaceRead(principal: Principal, meta: RequestMeta, operation: string, read: WorkspaceRead): void {
    const { outcome, path, runId, stepRunId, contentHash, reason } = read;
    if (outcome !== "refused") {
      const file = [runId, stepRunId, path, contentHash];
      const seen = JSON.stringify([...callerOf(principal, meta), ...file, outcome, reason]);
      if (this.readsSeen.has(seen)) return;
      this.readsSeen.add(seen);
      for (const oldest of this.readsSeen) {
        if (this.readsSeen.size <= MAX_READS_SEEN) break;
        this.readsSeen.delete(oldest);
      }
    }
    this.record({
      event: outcome === "refused" ? "authz.denied" : "operation",
      transport: meta.transport,
      actor: actorOf(principal),
      operation,
      target: { ...targetOf(undefined, { runId, stepRunId, contentHash }), path: path.slice(0, 1024) },
      outcome: outcome === "served" ? "succeeded" : outcome === "refused" ? "denied" : "failed",
      ...(outcome === "refused" ? { code: "FILE_NOT_FOUND" } : {}),
      ...(reason === undefined ? {} : { reason: outcome === "omitted" ? `omitted: ${reason}` : reason }),
      remote: meta.remote,
    });
  }

  /**
   * A listing of a run's files (#2544): the caller and the run, never a name on it. It is asked for a
   * page at a time and again while a run goes on, so for a caller and a run it is written at most once
   * in `LISTING_AUDIT_MS`.
   */
  private listed(principal: Principal, meta: RequestMeta, operation: string, { runId }: { runId: string }): void {
    const key = JSON.stringify([...callerOf(principal, meta), runId]);
    const now = this.now().getTime();
    const last = this.listingsSeen.get(key);
    if (last !== undefined && now - last < LISTING_AUDIT_MS) return;
    this.listingsSeen.delete(key);
    this.listingsSeen.set(key, now);
    for (const oldest of this.listingsSeen.keys()) {
      if (this.listingsSeen.size <= MAX_READS_SEEN) break;
      this.listingsSeen.delete(oldest);
    }
    this.operation(principal, meta, operation, { runId }, "succeeded");
  }

  /** An authentication refusal at the transport: no principal, and the reason is internal. */
  denyAuthentication(meta: RequestMeta, code: string, reason: string, credentialId?: string): void {
    this.record({
      event: "authn.denied",
      transport: meta.transport,
      outcome: "denied",
      code,
      reason,
      ...(credentialId ? { target: { credentialId } } : {}),
      remote: meta.remote,
    });
  }

  /**
   * A dashboard browser session opened or closed (#2006): the credential id, the listener and the
   * client address. Never the credential or the cookie, which nothing here is handed.
   */
  dashboardSession(
    event: "session.opened" | "session.closed",
    principal: Principal | { id: string; credentialId: string },
    meta: RequestMeta,
    listener: string,
    reason?: string,
    /** The session's public id (#2017), never its cookie. */
    session?: string,
  ): void {
    this.record({
      event,
      transport: meta.transport,
      actor:
        "kind" in principal
          ? actorOf(principal)
          : { principal: principal.id, kind: "credential", credential: principal.credentialId },
      target: { listener, ...(session ? { session } : {}) },
      outcome: "succeeded",
      ...(reason ? { reason } : {}),
      remote: meta.remote,
    });
  }

  /**
   * A browser asked to sign in with the owner's approval, or such a request ended unclaimed
   * (#2018): the listener and the client address, and why it ended. Never the code, the
   * pre-session cookie or a token, none of which this is handed. The approval itself is the
   * owner's `operation` record, and a claimed one is `session.opened` with reason `approved`.
   */
  dashboardSignIn(
    event: "signin.requested" | "signin.ended",
    meta: RequestMeta,
    listener: string,
    reason?: string,
  ): void {
    this.record({
      event,
      transport: meta.transport,
      target: { listener },
      outcome: "succeeded",
      ...(reason ? { reason } : {}),
      remote: meta.remote,
    });
  }

  /** A socket the daemon closed because its credential stopped being valid. */
  connectionClosed(principal: Principal, meta: RequestMeta, reason: string): void {
    this.record({
      event: "connection.closed",
      transport: meta.transport,
      actor: actorOf(principal),
      outcome: "denied",
      code: "AUTH_INVALID",
      reason,
      remote: meta.remote,
    });
  }

  private operation(
    principal: Principal,
    meta: RequestMeta,
    name: string,
    params: unknown,
    outcome: "succeeded" | "failed",
    code?: string,
    result?: unknown,
    refused?: Record<string, string>,
  ): void {
    const resultRun =
      result && typeof result === "object" && typeof (result as { runId?: unknown }).runId === "string"
        ? (result as { runId: string }).runId
        : undefined;
    this.record({
      event: "operation",
      transport: meta.transport,
      actor: actorOf(principal),
      operation: name,
      target: withRefusedGate(
        operationTarget(
          name,
          params,
          result,
          resultRun && resultRun !== (params as { runId?: string })?.runId ? { resultRunId: resultRun } : undefined,
        ),
        refused,
      ),
      outcome,
      ...(code ? { code } : {}),
      remote: meta.remote,
      ...(meta.via ? { via: { ...meta.via } } : {}),
    });
  }
}

/** Read fixed structural paths only. Retry keys, arbitrary payloads and caller actors never enter audit. */
function operationTarget(
  name: string | undefined,
  params: unknown,
  result?: unknown,
  legacyExtra?: Record<string, string | undefined>,
): Record<string, string> | undefined {
  // An approved dashboard sign-in (#2018) is recorded by the credential it issued: never the code,
  // and never a token, which nothing here is handed.
  if (name === "dashboard.signin.approve") {
    const issued = (result as { credentialId?: unknown } | undefined)?.credentialId;
    return targetOf(undefined, typeof issued === "string" ? { credentialId: issued } : undefined);
  }
  if (
    !name ||
    ![
      "operator.submitRequest",
      "operator.admitRun",
      "operator.admission",
      "operator.reconcileAdmission",
      "operator.cancel",
      "operator.answer",
      "operator.commandStatus",
      "operator.continueRun",
      "operator.continuation",
      "operator.reconcileContinuation",
      "operator.revise",
    ].includes(name)
  )
    return targetOf(params, legacyExtra);
  const object = (value: unknown): Record<string, unknown> =>
    value && typeof value === "object" && !Array.isArray(value) ? (value as Record<string, unknown>) : {};
  const out: Record<string, string> = {};
  const ids = (value: unknown, keys: readonly string[]) => {
    const source = object(value);
    for (const key of keys) if (typeof source[key] === "string") out[key] = source[key].slice(0, 200);
  };
  const input = object(params);
  const command = object(input.command);
  const decision = object(input.decision);
  ids(input.target, ["workspaceId", "instanceId"]);
  ids(input, ["runId", "operationId", "continuationId"]);
  ids(command, ["workflowId", "requestId", "workItemId", "runId", "actionId", "supersedesRevisionId"]);
  ids(command.target, ["runId", "stepRunId", "requestId", "destinationId"]);
  ids(command.decision, ["requestId"]);
  ids(decision, ["runId", "stepRunId", "requestId"]);
  ids(decision.live, ["runId", "stepRunId", "requestId", "sessionId", "turnId", "invocationId"]);
  const liveInstanceId = object(decision.live).instanceId;
  if (typeof liveInstanceId === "string") out.liveInstanceId = liveInstanceId.slice(0, 200);

  // Service receipts carry correlation IDs at the top level or in a resolved retry result.
  // Preserve a caller's target when a service returns a different resulting run/request.
  const receiptIds = ["operationId", "continuationId", "admissionId", "revisionId", "attemptId"] as const;
  const output = object(result);
  ids(output, receiptIds);
  ids(output.result, receiptIds);
  for (const receipt of [output, object(output.result)]) {
    for (const key of ["runId", "requestId"] as const) {
      const value = receipt[key];
      if (typeof value !== "string") continue;
      const destination = out[key] && out[key] !== value ? (key === "runId" ? "resultRunId" : "resultRequestId") : key;
      out[destination] = value.slice(0, 200);
    }
  }
  return Object.keys(out).length ? out : undefined;
}

/**
 * A run refused at a gate (#2251, from #1940): `HOOK_REFUSED` names the gate that decided it (a
 * hook's id, `hooks` when the run's hooks could not be read, or a plugin gate's id) and, when that
 * gate failed, its fixed failure code. The audit record keeps both, as ids and codes only: never
 * the refusal's message or a reason a hook wrote.
 */
function refusedGateTarget(e: unknown): Record<string, string> | undefined {
  if (!isOrreryError(e) || e.code !== "HOOK_REFUSED") return undefined;
  const { gate, failure } = e.details ?? {};
  if (typeof gate !== "string") return undefined;
  return { gate: gate.slice(0, 64), ...(typeof failure === "string" ? { gateFailure: failure.slice(0, 64) } : {}) };
}

function withRefusedGate(
  target: Record<string, string> | undefined,
  refused: Record<string, string> | undefined,
): Record<string, string> | undefined {
  return refused ? { ...target, ...refused } : target;
}

function codeOf(e: unknown): string {
  if (isOrreryError(e)) return e.code;
  const code = (e as { code?: unknown })?.code;
  return typeof code === "string" ? code : "INTERNAL";
}

/** Await `value`, replacing a thrown error with `code` by the canonical one. */
async function rethrowAs(value: unknown, code: string, canonical: () => OrreryError): Promise<unknown> {
  try {
    return await value;
  } catch (e) {
    if (isOrreryError(e) && e.code === code) throw canonical();
    throw e;
  }
}

/**
 * Whether the principal has `permission` for this operation. The plan methods take a plan
 * grant from a plan-scoped principal too (`holdsPlan`), because each checks its plan; every
 * other operation asks `holds`, so a plan list never opens a workspace-wide plan path (#366).
 */
function grants(principal: Principal, spec: OperationSpec, permission: Permission): boolean {
  if ((spec.resource === "plan" || spec.resource === "plan-list") && PLAN_PERMISSIONS.includes(permission))
    return holdsPlan(principal, permission);
  return holds(principal, permission);
}

/**
 * The first grant the caller lacks for this operation, before its params are read. Where the grant
 * depends on the file ref (`refPermissions`) the caller passes with those of any one kind, and
 * `case "file"` then asks for the ones of the kind it named.
 */
function missingGrant(principal: Principal, spec: OperationSpec): Permission | undefined {
  const lacking = (needed: readonly (Permission | null)[]) =>
    needed.find((permission) => permission !== null && !grants(principal, spec, permission)) ?? undefined;
  const kinds = Object.values(spec.refPermissions ?? {});
  if (kinds.some((needed) => lacking(needed) === undefined)) return undefined;
  return lacking([spec.permission, ...(spec.additionalPermissions ?? [])]);
}

/**
 * Whether files of a run's workspace are the caller's to have (#2539), for a run it may see: it holds
 * what a `workspace` ref needs, and is a client on its own connection. A workspace is never read for a
 * page, a hook or a coordinator.
 */
function readsWorkspaces(principal: Principal, { transport }: RequestMeta): boolean {
  return (
    (transport === "http" || transport === "socket") &&
    FILE_REF_PERMISSIONS.workspace.every((permission) => holds(principal, permission))
  );
}

/** Whether every run id is the principal's to see: `runs.read` over an unrestricted run scope. */
function seesEveryRun(principal: Principal): boolean {
  return holds(principal, "runs.read") && runsUnrestricted(principal.scope);
}

/** Every string under a `runId` key, at any depth. */
function collectRunIds(value: unknown, into: Set<string>): void {
  if (Array.isArray(value)) for (const v of value) collectRunIds(v, into);
  else if (value && typeof value === "object")
    for (const [key, v] of Object.entries(value)) {
      if (key === "runId" && typeof v === "string") into.add(v);
      else collectRunIds(v, into);
    }
}

/** A copy with every `runId` field naming a hidden run removed. Nothing else changes. */
function withoutRunIds(value: unknown, hidden: ReadonlySet<string>): unknown {
  if (Array.isArray(value)) return value.map((v) => withoutRunIds(v, hidden));
  if (!value || typeof value !== "object") return value;
  const out: Record<string, unknown> = {};
  for (const [key, v] of Object.entries(value)) {
    if (key === "runId" && typeof v === "string" && hidden.has(v)) continue;
    out[key] = withoutRunIds(v, hidden);
  }
  return out;
}

/** `agents.list` as a caller without `config.read` sees it: no `pools`, no `inUse.remotes`. */
function withoutPoolFields(result: AgentsListResult): AgentsListResult {
  const { pools: _pools, sessionSlots, ...rest } = result;
  if (!sessionSlots) return rest;
  const { remotes: _remotes, ...inUse } = sessionSlots.inUse;
  return { ...rest, sessionSlots: { ...sessionSlots, inUse } };
}
