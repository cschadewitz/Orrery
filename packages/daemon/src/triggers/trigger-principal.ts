/**
 * The trigger principal (#449; incubating flag `feedback-triggers`, #1852): the restricted
 * identity a binding's runs are admitted as. Design: docs/feedback-triggers.md, "Enrollment".
 *
 * Enrollment issues one credential per binding, for the principal
 * `feedback-trigger.<bindingId>`, with exactly four permissions (`runs.start`, `runs.read`,
 * `artifacts.read`, `runs.control`), the binding's one workflow, and run scope `owned`. A
 * restricted scope never holds a workspace-wide permission, so it can never answer an input,
 * grant a permission, write config or touch a plan. Its token is not kept anywhere: the daemon
 * admits as it in process, by credential id, and nothing outside the daemon ever presents it.
 *
 * Every admission re-reads the credential (`resolveTriggerPrincipal`). A credential that is
 * revoked, expired, unknown or unreadable, or whose record no longer matches the grant issued
 * here (a hand-edited file widening it), refuses with `principal-revoked`: admission fails
 * closed and the binding suspends until a person acts. Rotating the credential (`orrery auth
 * rotate`) revokes the one the binding names, so it refuses the same way until re-enrolled.
 */
import type { FeedbackBinding } from "@orrery/core";
import type { CredentialStore } from "../auth/credentials.js";
import type { Permission, Principal } from "../auth/principal.js";

/** The permissions a trigger principal holds: no more, no fewer. */
export const TRIGGER_PRINCIPAL_PERMISSIONS: readonly Permission[] = [
  "runs.start",
  "runs.read",
  "artifacts.read",
  "runs.control",
];

/** The principal name for a binding. Credential principal names allow no `:`. */
export function triggerPrincipalName(bindingId: string): string {
  return `feedback-trigger.${bindingId}`;
}

/** The credentials a trigger principal needs: issue, re-check, revoke. */
export type TriggerCredentials = Pick<CredentialStore, "issue" | "current" | "revoke">;

/** Issue the trigger principal for a binding about to be stored. The token is dropped here. */
export async function issueTriggerPrincipal(
  credentials: TriggerCredentials,
  binding: Pick<FeedbackBinding, "bindingId" | "workflowId" | "repositoryName">,
): Promise<{ id: string; credentialId: string }> {
  const id = triggerPrincipalName(binding.bindingId);
  const { credential } = await credentials.issue({
    principal: id,
    label: `feedback trigger for ${binding.repositoryName}`.slice(0, 200),
    permissions: TRIGGER_PRINCIPAL_PERMISSIONS,
    scope: { workflows: [binding.workflowId], runs: "owned" },
  });
  return { id, credentialId: credential.id };
}

export type TriggerPrincipalCheck = { ok: true; principal: Principal } | { ok: false; reason: "principal-revoked" };

/**
 * The principal to admit `binding`'s next batch as, re-read now. Anything but the exact grant
 * issued for this binding is `principal-revoked`.
 */
export function resolveTriggerPrincipal(
  credentials: Pick<CredentialStore, "current">,
  binding: Pick<FeedbackBinding, "bindingId" | "workflowId" | "principal">,
): TriggerPrincipalCheck {
  const refused = { ok: false, reason: "principal-revoked" } as const;
  if (!binding.principal || binding.principal.id !== triggerPrincipalName(binding.bindingId)) return refused;
  const check = credentials.current(binding.principal.credentialId);
  if (!check.ok) return refused;
  const { principal } = check;
  const scope = principal.scope;
  const exact =
    principal.id === binding.principal.id &&
    principal.permissions.size === TRIGGER_PRINCIPAL_PERMISSIONS.length &&
    TRIGGER_PRINCIPAL_PERMISSIONS.every((p) => principal.permissions.has(p)) &&
    scope.runs === "owned" &&
    Array.isArray(scope.workflows) &&
    scope.workflows.length === 1 &&
    scope.workflows[0] === binding.workflowId &&
    scope.plans === undefined &&
    principal.secrets === undefined &&
    principal.capabilities === undefined &&
    principal.disclosures === undefined;
  return exact ? { ok: true, principal } : refused;
}

/**
 * Revoke a binding's principal, on unenrollment or a failed enrollment. Idempotent: `false` when
 * the credential was already revoked or is not in the file.
 */
export async function revokeTriggerPrincipal(
  credentials: Pick<CredentialStore, "revoke">,
  principal: { credentialId: string },
): Promise<boolean> {
  return credentials.revoke(principal.credentialId);
}
