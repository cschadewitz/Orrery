/** Owner-local callbacks retain the original run's current execution authority. */
import { OrreryError, type MutationActor, type RunState } from "@orrery/core";
import {
  LiveHumanInput,
  type Orchestrator,
  type ExecutionResumeAuthority,
  type ExecutionResumeOrigin,
  type AdmissionExecutionPolicy,
} from "@orrery/engine";
import { executionEvents } from "@orrery/store";
import type { CredentialStore } from "./auth/credentials.js";
import type { OwnershipStore } from "./auth/ownership.js";
import { holds, workflowAllowed } from "./auth/principal.js";
import { LiveExecutionAuthorities } from "./live-input-authority.js";
import { RuntimeActivity } from "./runtime-activity.js";
type ExecutionOrigin = ExecutionResumeOrigin;

/**
 * The execution's credential is still current, but no longer holds a grant or the workflow scope the
 * run needs. `details` are those of every expired authority: a caller that is not `principalId`, the
 * run's own principal, must not learn more. `ControlModel.answerInput` tells that principal.
 */
export class ExecutionAuthorityNarrowed extends OrreryError {
  readonly #principalId: string;
  constructor(principalId: string) {
    super("RUN_STATE", RESUME_REQUIRED, { executionResumeRequired: true });
    this.#principalId = principalId;
  }
  concerns(principalId: string | undefined): boolean {
    return principalId === this.#principalId;
  }
}
const RESUME_REQUIRED =
  "execution authority expired; resume explicitly with the original principal's current launch authority";

export function daemonExecutionRuntime(options: {
  instanceId: string;
  workspaceId?: string;
  orchestrator: Orchestrator;
  credentials: CredentialStore;
  ownership: OwnershipStore;
  revalidateMs?: number;
}) {
  const port = new LiveHumanInput(options.instanceId);
  const activity = new RuntimeActivity();
  port.runtimeActivity = activity;
  let closed = false;
  const origins = new Map<string, ExecutionOrigin>();
  const renewed = new Map<string, { origin: ExecutionOrigin; authority: ExecutionResumeAuthority }>();
  const renewing = new Set<string>();
  /** Attached runs whose authority is a renewed binding, as decided when they attached. */
  const renewals = new Set<string>();
  /** The live credential's principal while it is the run's owner, whatever it is still granted. */
  const ownerPrincipal = (origin: ExecutionOrigin | undefined, actor: MutationActor) => {
    if (!origin || !actor.credentialId || options.ownership.owner(origin.rootId) !== actor.principalId) return;
    const current = options.credentials.current(actor.credentialId);
    if (current.ok && current.principal.id === actor.principalId) return current.principal;
  };
  const currentPrincipal = (origin: ExecutionOrigin | undefined, actor: MutationActor) => {
    const principal = ownerPrincipal(origin, actor);
    if (
      origin &&
      principal &&
      holds(principal, "runs.start") &&
      (!origin.request || holds(principal, "plan.write")) &&
      workflowAllowed(principal.scope, origin.workflowId)
    )
      return principal;
  };
  const authorities = new LiveExecutionAuthorities(
    // Every use of an attached run and the background poll, so a renewed binding that loses
    // `runs.control` stops here and not only at its next attachment.
    (actor, runId) => {
      const origin = origins.get(runId);
      return origin !== undefined && executes(origin, actor, renewals.has(runId));
    },
    options.revalidateMs,
  );
  const originOf = async (runId: string): Promise<ExecutionOrigin | undefined> => {
    const seen = new Set<string>();
    for (let id = runId; ;) {
      if (seen.has(id)) throw new OrreryError("RUN_STATE", "execution lineage is unavailable");
      seen.add(id);
      const publicEvents = await options.orchestrator.stores.events.readRange(id, { limit: 1 });
      const first = publicEvents[0];
      if (!first || first.type !== "run.created") throw new OrreryError("RUN_STATE", "execution origin is unavailable");
      if (!first.executionPayloadRef) {
        // Unsealed public metadata is never execution authority, even if a marker was
        // removed. Legacy actorless work remains recoverable without a live callback.
        const protectedInputs = await options.orchestrator.stores.execution.getInputs(id);
        if (protectedInputs || first.payload.executionInputsStored)
          throw new OrreryError("RUN_STATE", "authenticated execution origin is unavailable");
        return undefined;
      }
      const event = (await executionEvents(publicEvents, options.orchestrator.stores.execution))[0];
      if (!event || event.type !== "run.created") throw new OrreryError("RUN_STATE", "execution origin is unavailable");
      if (event.payload.parentRunId) {
        id = event.payload.parentRunId;
        continue;
      }
      if (!event.payload.actor?.credentialId) return undefined;
      return {
        rootId: id,
        actor: event.payload.actor,
        workflowId: event.payload.workflowId,
        request: "requestAdmissionId" in event.payload,
      };
    }
  };
  const resumeRequired = () => new OrreryError("RUN_STATE", RESUME_REQUIRED, { executionResumeRequired: true });
  /**
   * Whether `actor` may execute now. A renewed binding was granted by a credential that also held
   * `runs.control`, so it needs that for as long as it is used; an original launch never did.
   */
  const executes = (origin: ExecutionOrigin, actor: MutationActor, renewal: boolean): boolean => {
    const principal = currentPrincipal(origin, actor);
    return principal !== undefined && (!renewal || holds(principal, "runs.control"));
  };
  /** Why it may not: a missing, revoked or replaced credential, or a live one that was narrowed. */
  const authorityRefusal = (origin: ExecutionOrigin, actor: MutationActor): OrreryError =>
    ownerPrincipal(origin, actor) ? new ExecutionAuthorityNarrowed(actor.principalId) : resumeRequired();
  const sameOrigin = (a: ExecutionOrigin, b: ExecutionOrigin) =>
    a.rootId === b.rootId &&
    a.workflowId === b.workflowId &&
    a.request === b.request &&
    a.actor.principalId === b.actor.principalId &&
    a.actor.credentialId === b.actor.credentialId;
  const refuseIfAttached = (rootId: string) => {
    // Never replace the authority of an attached interpreter or its old callbacks.
    if (renewing.has(rootId) || [...origins.values()].some((entry) => entry.rootId === rootId))
      throw new OrreryError("RUN_LEASED", "execution is already attached");
  };
  const resumeBinding = async (runId: string, authority: ExecutionResumeAuthority | undefined) => {
    const origin = await originOf(runId);
    if (!origin) return;
    const prior = renewed.get(origin.rootId);
    if (prior && !sameOrigin(origin, prior.origin)) throw resumeRequired();
    // A renewed binding that lost any grant it needs is replaceable by a credential that has them all.
    const holder = prior?.authority.actor ?? origin.actor;
    if (executes(origin, holder, prior !== undefined)) return;
    // Nobody offered to renew (a recorded answer continuing its run): say what became of the holder.
    if (!authority) throw authorityRefusal(origin, holder);
    if (authority.actor.principalId !== origin.actor.principalId) throw resumeRequired();
    refuseIfAttached(origin.rootId);
    await authority.authorize(origin);
    if (!executes(origin, authority.actor, true)) throw resumeRequired();
    refuseIfAttached(origin.rootId);
    return { origin, authority };
  };
  return {
    port,
    activity,
    orchestrator: options.orchestrator,
    workspaceId: options.workspaceId,
    matchesAuthentication: (credentials: CredentialStore, ownership: OwnershipStore) =>
      credentials === options.credentials && ownership === options.ownership,
    get available() {
      return !closed && port.available;
    },
    get originCount() {
      return origins.size + renewing.size;
    },
    /** First attachment is checked with the actor actually bound under the run lease. */
    async authorizeAdmissionExecution(policy: Readonly<AdmissionExecutionPolicy>): Promise<void> {
      if (closed) throw resumeRequired();
      const release = activity.enter("renewal");
      try {
        const binding = policy.binding;
        const origin = origins.get(binding.runId);
        const exactOrigin = () =>
          options.workspaceId === binding.workspaceId &&
          origin !== undefined &&
          origin.rootId === binding.runId &&
          origin.workflowId === binding.workflow.id &&
          origin.request === (binding.kind === "request") &&
          origin.actor.principalId === binding.actor.principalId &&
          origin.actor.credentialId === binding.actor.credentialId;
        const current = () =>
          exactOrigin() &&
          authorities.allowsCurrent(
            binding.runId,
            (actor) => actor.principalId === binding.actor.principalId && currentPrincipal(origin, actor) !== undefined,
          );
        if (!current()) throw resumeRequired();
        await options.ownership.verify(binding.runId, binding.actor.principalId);
        if (!current()) throw resumeRequired();
      } finally {
        release();
      }
    },
    /** Protected revision delivery rechecks the attached execution actor at every boundary. */
    async authorizeExecution(runId: string): Promise<void> {
      if (closed) throw resumeRequired();
      const release = activity.enter("renewal");
      try {
        const origin = origins.get(runId);
        if (
          !origin ||
          !authorities.allowsCurrent(runId, (actor) => {
            const current = currentPrincipal(origin, actor);
            return (
              current !== undefined &&
              holds(current, "runs.read") &&
              holds(current, "inputs.answer") &&
              holds(current, "runs.control")
            );
          })
        )
          throw resumeRequired();
      } finally {
        release();
      }
    },
    /** Read-only preflight for asynchronous recovery; attachment rechecks before execution. */
    async checkResumeAuthority(runId: string, authority: ExecutionResumeAuthority | undefined): Promise<void> {
      const release = activity.enter("renewal");
      try {
        await resumeBinding(runId, authority);
      } finally {
        release();
      }
    },
    async withResumeAuthority(
      runId: string,
      authority: ExecutionResumeAuthority | undefined,
      operation: () => Promise<RunState>,
    ): Promise<RunState> {
      const release = activity.enter("renewal");
      try {
        const binding = await resumeBinding(runId, authority);
        if (!binding) return await operation();
        const { origin } = binding;
        // Preflight does not reserve anything. Recheck after its asynchronous return so
        // concurrent attachments cannot replace each other's verified authority.
        refuseIfAttached(origin.rootId);
        const prior = renewed.get(origin.rootId);
        renewing.add(origin.rootId);
        renewed.set(origin.rootId, binding);
        try {
          const result = await operation();
          if (["completed", "failed", "cancelled"].includes(result.run.status)) renewed.delete(origin.rootId);
          return result;
        } catch (error) {
          if (renewed.get(origin.rootId) === binding) {
            if (prior) renewed.set(origin.rootId, prior);
            else renewed.delete(origin.rootId);
          }
          throw error;
        } finally {
          renewing.delete(origin.rootId);
        }
      } finally {
        release();
      }
    },
    async prepareExecution(runId: string) {
      const release = activity.enter("renewal");
      try {
        const origin = await originOf(runId);
        if (!origin) return;
        const binding = renewed.get(origin.rootId);
        const actor = binding?.authority.actor ?? origin.actor;
        // Revocation while awaiting the lease still means explicit execution recovery,
        // including when a durable gate answer has already been recorded. So does narrowing,
        // which the refusal keeps apart for the run's own principal (#409).
        const requireAuthority = () => {
          if (!executes(origin, actor, binding !== undefined)) throw authorityRefusal(origin, actor);
        };
        requireAuthority();
        if (binding) {
          if (!sameOrigin(origin, binding.origin)) throw resumeRequired();
          try {
            await binding.authority.authorize(origin);
          } catch (error) {
            requireAuthority();
            throw error;
          }
        }
        requireAuthority();
        origins.set(runId, origin);
        if (binding) renewals.add(runId);
        else renewals.delete(runId);
        authorities.bind(runId, actor);
      } finally {
        release();
      }
    },
    executionSignal: (runId: string) =>
      origins.has(runId) ? authorities.signalFor(runId) : AbortSignal.abort("no verified execution authority"),
    executionVerified: (runId: string) => origins.has(runId),
    releaseExecution(runId: string) {
      authorities.forget(runId);
      origins.delete(runId);
      renewals.delete(runId);
    },
    close() {
      closed = true;
      // First: closing the authorities and the port ends the asks agents hold open, and nothing
      // that follows from that may be recorded as the runs' own progress (#2597).
      options.orchestrator.halt();
      activity.close();
      authorities.close();
      port.close();
      origins.clear();
      renewed.clear();
      renewals.clear();
      renewing.clear();
    },
  };
}
