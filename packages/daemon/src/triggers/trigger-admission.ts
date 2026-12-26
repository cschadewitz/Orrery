/**
 * In-process admission for the feedback dispatcher (#452; experimental flag `feedback-triggers`,
 * #1852). Design: docs/feedback-triggers.md, "Dispatch through existing admission".
 *
 * A batch's intent is admitted through the same retry-safe direct admission `runs.admit` uses,
 * as the binding's trigger principal, never as the daemon or an operator:
 *
 * - The expected scope is the binding's principal and the daemon's own workspace: an intent for
 *   another principal or workspace is refused before anything is asked.
 * - The binding is re-read from the bindings store, and then the principal, at every
 *   authorization step (`resolveCurrentTriggerPrincipal`): the binding must still exist, be
 *   enabled and be at the revision the batch was sealed under, and its credential must be the
 *   exact grant issued at enrollment. The binding a caller passed in is never the authority.
 * - The dispatcher's effect boundary (`FeedbackDispatchBoundary.check`: its lease and lane, the
 *   binding revision, the profile) is checked at the same steps, so a dispatcher that lost its
 *   lease, or a binding that changed after the intent was stored, admits nothing.
 * - The pull request's head branch and the batch's head are allowed for this one admission
 *   (`gitRefAllowance`) because the binding, not a caller, named them; the admission records the
 *   allowance, and its replay and recovery need the same one. The wire `runs.admit` path is
 *   unchanged.
 * - `triggerLookup` only reads: the admission under the key, or `absent`.
 * - `triggerAuthority` is the same authority for recovery (find, reconcile, fence): `current`
 *   requires the binding enabled at the given revision on every check, `read` only that the
 *   stored binding still names the exact grant.
 *
 * Answers, mapped for the dispatcher: an accepted admission; a final refusal (`GIT_REF_MOVED` is
 * `head-moved`, a different command under the key is `retry-conflict`, a fenced key or a known
 * refusal before the key was claimed is `admission-refused`); an admission that needs
 * reconciling; or not known yet. A thrown error is final only when nothing was claimed under the
 * key, which is looked up, and its code is a known refusal; otherwise it stays not known and the
 * dispatcher asks again under the same key.
 */
import { OrreryError, type FeedbackBinding, type FeedbackDispatchIntent } from "@orrery/core";
import { feedbackBoundaryRefusal, type FeedbackAdmissionAnswer, type FeedbackDispatchBoundary } from "@orrery/engine";
import type { FeedbackBindingStore } from "@orrery/store";
import type {
  DirectAdmissionAuthority,
  DirectAdmissionCommand,
  DirectAdmissionResult,
  RetryResult,
} from "../../../core/src/model/admission-retry.js";
import { directAdmissionAuthority, type AdmissionAuthorities, type AdmissionRetryModel } from "../admission-retry.js";
import type { Authorizer } from "../auth/guard.js";
import type { CredentialStore } from "../auth/credentials.js";
import { holds } from "../auth/principal.js";
import { authForbidden, authInvalid } from "../auth/errors.js";
import { resolveCurrentTriggerPrincipal, resolveTriggerPrincipal, triggerPrincipalName } from "./trigger-principal.js";

export interface TriggerAdmissionOptions {
  /** The daemon's workspace: the only one a trigger admits into. */
  workspaceId: string;
  credentials: Pick<CredentialStore, "current">;
  /** The bindings as they stand; re-read at every authorization step. */
  bindings: Pick<FeedbackBindingStore, "get">;
  authorizer: Authorizer;
  admissions: Pick<AdmissionRetryModel, "admitRetry" | "find">;
}

/** Refusals admission gives before it claims a key, that asking again would only repeat. */
const REFUSALS: ReadonlySet<string> = new Set([
  "WORKFLOW_INVALID",
  "WORKFLOW_INPUT_INVALID",
  "WORKFLOW_NOT_FOUND",
  "WORKFLOW_VERSION_NOT_FOUND",
  "NOT_SUPPORTED",
  "CONFIG_INVALID",
  "RETRY_LIMIT",
]);

const codeOf = (error: unknown): string | undefined =>
  typeof error === "object" && error !== null && typeof (error as { code?: unknown }).code === "string"
    ? (error as { code: string }).code
    : undefined;

/** The answer a resolved admission gives the dispatcher. */
export function triggerAdmissionAnswer(response: RetryResult<unknown>): FeedbackAdmissionAnswer {
  if (response.state !== "resolved") return { kind: "pending", operationId: response.operationId };
  const { operationId } = response;
  const result = response.result as DirectAdmissionResult;
  switch (result.state) {
    case "accepted":
      return { kind: "accepted", operationId, admissionId: result.admissionId, runId: result.runId };
    case "fenced":
      return { kind: "refused", reason: "admission-refused", operationId, admissionId: result.admissionId };
    case "recoverable-failure":
      // Recorded as final by admission: the ref no longer named the batch's head.
      if (result.failure.code === "GIT_REF_MOVED")
        return { kind: "refused", reason: "head-moved", operationId, admissionId: result.admissionId };
      return {
        kind: "reconcile",
        operationId,
        admissionId: result.admissionId,
        ...(result.runId !== undefined ? { runId: result.runId } : {}),
      };
    case "prepared":
      return { kind: "pending", operationId };
  }
}

/** The binding id a trigger principal is named for (`triggerPrincipalName`). */
const bindingIdOf = (principalId: string) => principalId.slice(triggerPrincipalName("").length);

/** The scope checks no credential can widen: this daemon's workspace, the binding's repository and workflow. */
function outOfScope(
  options: Pick<TriggerAdmissionOptions, "workspaceId">,
  binding: FeedbackBinding,
  intent: FeedbackDispatchIntent,
) {
  return (
    binding.workspaceId !== options.workspaceId ||
    intent.lane.workspaceId !== options.workspaceId ||
    intent.lane.repositoryId !== binding.repositoryId ||
    intent.command.workflowId !== binding.workflowId
  );
}

/**
 * The authorities to admit or look up `intent` as its binding's trigger principal. `principal`
 * re-reads the binding (at `expected`) and its credential, and checks `boundary` when given, on
 * every call.
 */
function triggerAuthorities(
  options: Pick<TriggerAdmissionOptions, "credentials" | "bindings">,
  intent: FeedbackDispatchIntent,
  expected: { bindingId: string; revision: number } | "read",
  boundary?: FeedbackDispatchBoundary,
) {
  const principal = async () => {
    if (boundary) {
      try {
        await boundary.check();
      } catch (error) {
        if (feedbackBoundaryRefusal(error) !== undefined) throw error;
        throw authInvalid();
      }
    }
    if (expected === "read") {
      // A lookup grants nothing: the binding need only still exist (enabled or not), and its
      // credential still be the exact grant.
      const stored = await options.bindings.get(bindingIdOf(intent.principalId));
      const now = stored ? resolveTriggerPrincipal(options.credentials, stored) : undefined;
      if (!now?.ok || now.principal.id !== intent.principalId) throw authInvalid();
      return now.principal;
    }
    const now = await resolveCurrentTriggerPrincipal(options.credentials, options.bindings, expected);
    if (!now.ok || now.principal.id !== intent.principalId) throw authInvalid();
    return now.principal;
  };
  return principal;
}

/** A trigger's authority for one intent, or why there is none. */
export type TriggerAuthority =
  | { ok: true; direct: DirectAdmissionAuthority; authorities: AdmissionAuthorities }
  | { ok: false; reason: "admission-refused" | "principal-revoked" };

/**
 * The authority to find, reconcile or fence `intent` with: the binding's trigger principal in the
 * daemon's workspace, re-read from the bindings store at every check, with the intent's ref and
 * head allowed for it alone. `current` requires the binding still enabled at `binding.revision`
 * (anything that can finish a run); `read` only that the stored binding still names the grant
 * (a fence, which can only stop one).
 */
export function triggerAuthority(
  options: Pick<TriggerAdmissionOptions, "workspaceId" | "credentials" | "bindings" | "authorizer">,
  binding: FeedbackBinding,
  intent: FeedbackDispatchIntent,
  mode: "current" | "read",
): TriggerAuthority {
  if (outOfScope(options, binding, intent)) return { ok: false, reason: "admission-refused" };
  const checked = resolveTriggerPrincipal(options.credentials, binding);
  if (
    !checked.ok ||
    checked.principal.id !== intent.principalId ||
    intent.principalId !== triggerPrincipalName(binding.bindingId)
  )
    return { ok: false, reason: "principal-revoked" };
  const actor = { principalId: intent.principalId, credentialId: binding.principal!.credentialId };
  const principal = triggerAuthorities(
    options,
    intent,
    mode === "read" ? "read" : { bindingId: binding.bindingId, revision: binding.revision },
  );
  const direct: DirectAdmissionAuthority = {
    ...directAdmissionAuthority({ workspaceId: options.workspaceId, actor, authorizer: options.authorizer, principal }),
    gitRefAllowance: { ref: intent.command.gitRef, object: intent.command.expectedGitRefObject },
  };
  const authorities: AdmissionAuthorities = {
    principalId: actor.principalId,
    workspaceId: options.workspaceId,
    check: async () => {
      if (!holds(await principal(), "runs.start")) throw authForbidden();
    },
    request: () => Promise.reject(new OrreryError("NOT_SUPPORTED", "a trigger submits no requests")),
    direct: async () => direct,
  };
  return { ok: true, direct, authorities };
}

/** The admission already under `intent`'s key, or `absent`. Reads only; never admits. */
export function triggerLookup(
  options: TriggerAdmissionOptions,
): (binding: FeedbackBinding, intent: FeedbackDispatchIntent) => Promise<FeedbackAdmissionAnswer | { kind: "absent" }> {
  return async (binding, intent) => {
    if (outOfScope(options, binding, intent)) return { kind: "refused", reason: "admission-refused" };
    const credentialId = binding.principal?.credentialId;
    if (!credentialId || binding.principal!.id !== intent.principalId)
      return { kind: "refused", reason: "principal-revoked" };
    const actor = { principalId: intent.principalId, credentialId };
    // A lookup reads as the principal whose key it is, under the binding as it stands now.
    if (intent.principalId !== triggerPrincipalName(binding.bindingId))
      return { kind: "refused", reason: "principal-revoked" };
    const principal = triggerAuthorities(options, intent, "read");
    const direct = {
      ...directAdmissionAuthority({
        workspaceId: options.workspaceId,
        actor,
        authorizer: options.authorizer,
        principal,
      }),
      gitRefAllowance: { ref: intent.command.gitRef, object: intent.command.expectedGitRefObject },
    };
    const found = await options.admissions.find(intent.idempotencyKey, {
      principalId: actor.principalId,
      workspaceId: options.workspaceId,
      check: async () => {
        if (!holds(await principal(), "runs.read")) throw authForbidden();
      },
      request: () => Promise.reject(new OrreryError("NOT_SUPPORTED", "a trigger submits no requests")),
      direct: async () => direct,
    });
    return found.state === "absent" ? { kind: "absent" } : triggerAdmissionAnswer(found);
  };
}

/** Admit a dispatch intent as its binding's trigger principal, within the dispatcher's boundary. */
export function triggerAdmission(
  options: TriggerAdmissionOptions,
): (
  binding: FeedbackBinding,
  intent: FeedbackDispatchIntent,
  boundary: FeedbackDispatchBoundary,
) => Promise<FeedbackAdmissionAnswer> {
  return async (binding, intent, boundary) => {
    if (outOfScope(options, binding, intent) || binding.bindingId !== boundary.expected.bindingId)
      return { kind: "refused", reason: "admission-refused" };
    const checked = await resolveCurrentTriggerPrincipal(options.credentials, options.bindings, boundary.expected);
    // A binding that changed since the batch was sealed is not a revoked principal: nothing is
    // asked, and the dispatcher's next pass looks the key up and re-gates (superseding the batch).
    if (!checked.ok && checked.reason === "binding-not-current") return { kind: "pending" };
    if (!checked.ok) return { kind: "refused", reason: "principal-revoked" };
    if (checked.principal.id !== intent.principalId || !checked.binding.principal)
      return { kind: "refused", reason: "principal-revoked" };
    const actor = { principalId: intent.principalId, credentialId: checked.binding.principal.credentialId };
    // The dispatcher's boundary (its lease and its `dispatched` lane) guards the admission call
    // only. The same authority later attaches the accepted run's execution (`AdmissionRetryModel`),
    // after the dispatcher has recorded the receipt and moved the lane to `running`, which the
    // boundary would refuse: then only the binding (enabled, at the sealed revision) and the exact
    // grant are checked again, as recovery's `current` authority checks them (#1852, C10).
    const call = { open: true };
    const admitting: FeedbackDispatchBoundary = {
      expected: boundary.expected,
      check: () => (call.open ? boundary.check() : Promise.resolve()),
    };
    const principal = triggerAuthorities(options, intent, boundary.expected, admitting);
    const direct = {
      ...directAdmissionAuthority({
        workspaceId: options.workspaceId,
        actor,
        authorizer: options.authorizer,
        principal,
      }),
      gitRefAllowance: { ref: intent.command.gitRef, object: intent.command.expectedGitRefObject },
    };
    const command: DirectAdmissionCommand = {
      workflowId: intent.command.workflowId,
      expectedWorkflowRevision: intent.command.expectedWorkflowRevision,
      gitRef: intent.command.gitRef,
      expectedGitRefObject: intent.command.expectedGitRefObject,
      vars: { ...intent.command.vars },
    };
    try {
      return triggerAdmissionAnswer(
        await options.admissions.admitRetry(command, { idempotencyKey: intent.idempotencyKey }, direct),
      );
    } catch (error) {
      return await refusedOrPending(error);
    } finally {
      call.open = false;
    }
    async function refusedOrPending(error: unknown): Promise<FeedbackAdmissionAnswer> {
      const code = codeOf(error);
      if (code === "RETRY_CONFLICT") return { kind: "refused", reason: "retry-conflict" };
      // Final only if nothing is claimed under the key; a lookup that cannot answer is not known.
      const authorities: AdmissionAuthorities = {
        principalId: actor.principalId,
        workspaceId: options.workspaceId,
        check: async () => {
          if (!holds(await principal(), "runs.start")) throw authForbidden();
        },
        request: () => Promise.reject(new OrreryError("NOT_SUPPORTED", "a trigger submits no requests")),
        direct: async () => direct,
      };
      let found: Awaited<ReturnType<AdmissionRetryModel["find"]>>;
      try {
        found = await options.admissions.find(intent.idempotencyKey, authorities);
      } catch {
        return { kind: "pending" };
      }
      if (found.state !== "absent") return triggerAdmissionAnswer(found);
      if (code === "GIT_REF_MOVED") return { kind: "refused", reason: "head-moved" };
      if (code === "AUTH_INVALID" || code === "AUTH_FORBIDDEN" || code === "AUTH_REQUIRED")
        return { kind: "refused", reason: "principal-revoked" };
      if (code !== undefined && REFUSALS.has(code)) return { kind: "refused", reason: "admission-refused" };
      // Anything else (a store that failed, say) may pass: the same key asks again.
      return { kind: "pending" };
    }
  };
}
