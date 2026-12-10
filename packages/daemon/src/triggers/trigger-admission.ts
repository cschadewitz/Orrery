/**
 * In-process admission for the feedback dispatcher (#452; incubating flag `feedback-triggers`,
 * #1852). Design: docs/feedback-triggers.md, "Dispatch through existing admission".
 *
 * A batch's intent is admitted through the same retry-safe direct admission `runs.admit` uses,
 * as the binding's trigger principal, never as the daemon or an operator:
 *
 * - The expected scope is the binding's principal and the daemon's own workspace: an intent for
 *   another principal or workspace is refused before anything is asked.
 * - The principal is re-read at every authorization step (`resolveTriggerPrincipal`): anything
 *   but the exact grant issued at enrollment refuses, so a revoked credential admits nothing.
 * - The pull request's head branch is allowed for this one admission (`gitRefAllowance`) because
 *   the binding, not a caller, named it; the admission records the allowance, and its replay and
 *   recovery need the same one. The wire `runs.admit` path is unchanged.
 *
 * Answers, mapped for the dispatcher: an accepted admission; a final refusal (`GIT_REF_MOVED` is
 * `head-moved`, a different command under the key is `retry-conflict`, a fenced key or a known
 * refusal before the key was claimed is `admission-refused`); an admission that needs
 * reconciling; or not known yet. A thrown error is final only when nothing was claimed under the
 * key, which is looked up, and its code is a known refusal; otherwise it stays not known and the
 * dispatcher asks again under the same key.
 */
import { OrreryError, type FeedbackBinding, type FeedbackDispatchIntent } from "@orrery/core";
import type { FeedbackAdmissionAnswer } from "@orrery/engine";
import type {
  DirectAdmissionCommand,
  DirectAdmissionResult,
  RetryResult,
} from "../../../core/src/model/admission-retry.js";
import { directAdmissionAuthority, type AdmissionAuthorities, type AdmissionRetryModel } from "../admission-retry.js";
import type { Authorizer } from "../auth/guard.js";
import type { CredentialStore } from "../auth/credentials.js";
import { holds } from "../auth/principal.js";
import { authForbidden, authInvalid } from "../auth/errors.js";
import { resolveTriggerPrincipal } from "./trigger-principal.js";

export interface TriggerAdmissionOptions {
  /** The daemon's workspace: the only one a trigger admits into. */
  workspaceId: string;
  credentials: Pick<CredentialStore, "current">;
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
function answerOf(response: RetryResult<unknown>): FeedbackAdmissionAnswer {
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

/** Admit a dispatch intent as its binding's trigger principal. */
export function triggerAdmission(
  options: TriggerAdmissionOptions,
): (binding: FeedbackBinding, intent: FeedbackDispatchIntent) => Promise<FeedbackAdmissionAnswer> {
  return async (binding, intent) => {
    if (
      binding.workspaceId !== options.workspaceId ||
      intent.lane.workspaceId !== options.workspaceId ||
      intent.lane.repositoryId !== binding.repositoryId ||
      intent.command.workflowId !== binding.workflowId
    )
      return { kind: "refused", reason: "admission-refused" };
    const checked = resolveTriggerPrincipal(options.credentials, binding);
    if (!checked.ok || checked.principal.id !== intent.principalId)
      return { kind: "refused", reason: "principal-revoked" };
    const actor = { principalId: intent.principalId, credentialId: binding.principal!.credentialId };
    const principal = async () => {
      const now = resolveTriggerPrincipal(options.credentials, binding);
      if (!now.ok) throw authInvalid();
      return now.principal;
    };
    const direct = {
      ...directAdmissionAuthority({
        workspaceId: options.workspaceId,
        actor,
        authorizer: options.authorizer,
        principal,
      }),
      gitRefAllowance: intent.command.gitRef,
    };
    const command: DirectAdmissionCommand = {
      workflowId: intent.command.workflowId,
      expectedWorkflowRevision: intent.command.expectedWorkflowRevision,
      gitRef: intent.command.gitRef,
      expectedGitRefObject: intent.command.expectedGitRefObject,
      vars: { ...intent.command.vars },
    };
    try {
      return answerOf(await options.admissions.admitRetry(command, { idempotencyKey: intent.idempotencyKey }, direct));
    } catch (error) {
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
      if (found.state !== "absent") return answerOf(found);
      if (code === "GIT_REF_MOVED") return { kind: "refused", reason: "head-moved" };
      if (code === "AUTH_INVALID" || code === "AUTH_FORBIDDEN" || code === "AUTH_REQUIRED")
        return { kind: "refused", reason: "principal-revoked" };
      if (code !== undefined && REFUSALS.has(code)) return { kind: "refused", reason: "admission-refused" };
      // Anything else (a store that failed, say) may pass: the same key asks again.
      return { kind: "pending" };
    }
  };
}
