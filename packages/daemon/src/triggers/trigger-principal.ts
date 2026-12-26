/**
 * The trigger principal (#449; experimental flag `feedback-triggers`, #1852): the restricted
 * identity a binding's runs are admitted as. Design: docs/feedback-triggers.md, "Enrollment".
 *
 * Enrollment issues one credential per binding, for the principal
 * `feedback-trigger.<bindingId>`, with exactly four permissions (`runs.start`, `runs.read`,
 * `artifacts.read`, `runs.control`), the binding's one workflow, and run scope `owned`. A
 * restricted scope never holds a workspace-wide permission, so it can never answer an input,
 * grant a permission, write config or touch a plan. Its token is not kept anywhere: the daemon
 * admits as it in process, by credential id, and nothing outside the daemon ever presents it.
 *
 * The same credential carries the binding's token grant (`feedbackSecrets`, #2152): one entry for
 * its source secret (`feedback-source`) and one for its publish secret (`feedback-publisher`), each
 * exactly as the secret catalog pins it at enrollment (`feedbackSecretGrantEntry`). That grant is
 * what the daemon's token reads check (`feedbackSecrets`), per read, against the catalog as it is
 * then: a secret re-pinned or moved since enrollment is refused until the binding is enrolled
 * again. A credential naming any other token use is not this grant (`principal-revoked`). A
 * credential issued before #2152 names none: it still admits, and every token read for it is
 * refused (`source-secret-unavailable`). Only a new enrollment issues a credential (disable,
 * unenroll, enroll); `orrery triggers enroll --update` re-verifies the profile and keeps the
 * credential it has, so it adds no grant.
 *
 * Every admission re-reads the binding and then the credential (`resolveCurrentTriggerPrincipal`).
 * A binding that is gone, disabled, suspended or at another revision than the batch was sealed
 * under refuses with `binding-not-current`, so unenrollment and every change to a binding end its
 * authority whatever a caller loaded earlier. A credential that is revoked, expired, unknown or
 * unreadable, or whose record no longer matches the grant issued here (a hand-edited file
 * widening it), refuses with `principal-revoked`: admission fails closed and the binding
 * suspends until a person acts. Rotating the credential (`orrery auth rotate`) revokes the one
 * the binding names, so it refuses the same way until re-enrolled.
 *
 * The binding and the credential live in two files, so no write covers both. The order of
 * writes keeps every partial state closed and recoverable:
 * - Enrollment stores the binding first, naming no principal (a durable pending state: nothing
 *   admits as a binding that names no credential), then issues the credential, then records it in
 *   the binding.
 * - Unenrollment revokes every credential issued for the binding first, then removes the binding.
 *   An exit in between leaves a binding whose credential is revoked, which admits nothing, and
 *   unenrolling again finishes.
 * - `reconcileTriggerPrincipals` revokes any live trigger credential that no binding names: one
 *   whose binding is gone (removed by an older build, or by hand) or names another credential
 *   (rotated). A credential of a binding that still names none is an enrollment in progress, or
 *   one that stopped; it admits nothing, and unenrolling that binding revokes it.
 */
import type { FeedbackBinding } from "@orrery/core";
import type { FeedbackBindingStore } from "@orrery/store";
import type { CredentialStore } from "../auth/credentials.js";
import type { FeedbackSecretGrant, Permission, Principal } from "../auth/principal.js";

/** The permissions a trigger principal holds: no more, no fewer. */
export const TRIGGER_PRINCIPAL_PERMISSIONS: readonly Permission[] = [
  "runs.start",
  "runs.read",
  "artifacts.read",
  "runs.control",
];

/** The principal name for a binding. Credential principal names allow no `:`. */
export function triggerPrincipalName(bindingId: string): string {
  return `${PRINCIPAL_PREFIX}${bindingId}`;
}

const PRINCIPAL_PREFIX = "feedback-trigger.";

/** The credentials a trigger principal needs: issue, re-check, list, revoke. */
export type TriggerCredentials = Pick<CredentialStore, "issue" | "current" | "list" | "revoke">;

/**
 * Issue the trigger principal for a binding about to be stored. The token is dropped here.
 * `tokens` is the binding's token grant: entries for its own source and publish secrets only
 * (`triggerTokenGrantWithin`), refused otherwise before anything is issued.
 */
export async function issueTriggerPrincipal(
  credentials: TriggerCredentials,
  binding: Pick<FeedbackBinding, "bindingId" | "workflowId" | "repositoryName"> &
    Partial<Pick<FeedbackBinding, "sourceSecret" | "publishSecret">>,
  tokens?: FeedbackSecretGrant,
): Promise<{ id: string; credentialId: string }> {
  if (tokens !== undefined && !triggerTokenGrantWithin(tokens, binding))
    throw new Error("a trigger principal's token grant names only its binding's source and publish secrets");
  const id = triggerPrincipalName(binding.bindingId);
  const { credential } = await credentials.issue({
    principal: id,
    label: `feedback trigger for ${binding.repositoryName}`.slice(0, 200),
    permissions: TRIGGER_PRINCIPAL_PERMISSIONS,
    scope: { workflows: [binding.workflowId], runs: "owned" },
    ...(tokens !== undefined ? { feedbackSecrets: tokens } : {}),
  });
  return { id, credentialId: credential.id };
}

/**
 * Whether a token grant stays within `binding`'s own two uses: each entry its source secret for
 * `feedback-source` or its publish secret for `feedback-publisher`, at most one of each. None at
 * all is within it (a credential from before the grant existed reads no token).
 */
export function triggerTokenGrantWithin(
  grant: FeedbackSecretGrant | undefined,
  binding: Partial<Pick<FeedbackBinding, "sourceSecret" | "publishSecret">>,
): boolean {
  if (grant === undefined) return true;
  const uses = grant.map((g) => `${g.purpose}\0${g.secret}`);
  return (
    new Set(uses).size === uses.length &&
    grant.every(
      (g) =>
        (g.purpose === "feedback-source" && g.secret === binding.sourceSecret) ||
        (g.purpose === "feedback-publisher" && g.secret === binding.publishSecret),
    )
  );
}

export type TriggerPrincipalCheck = { ok: true; principal: Principal } | { ok: false; reason: "principal-revoked" };

/**
 * The credential check alone: the principal `binding` names, re-read now. Anything but the exact
 * grant issued for this binding is `principal-revoked`, a token grant naming any use but the
 * binding's own two included. It trusts `binding` as given; admission uses
 * `resolveCurrentTriggerPrincipal`, which re-reads the binding first.
 */
export function resolveTriggerPrincipal(
  credentials: Pick<CredentialStore, "current">,
  binding: Pick<FeedbackBinding, "bindingId" | "workflowId" | "principal"> &
    Partial<Pick<FeedbackBinding, "sourceSecret" | "publishSecret">>,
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
    principal.disclosures === undefined &&
    triggerTokenGrantWithin(principal.feedbackSecrets, binding);
  return exact ? { ok: true, principal } : refused;
}

export type CurrentTriggerPrincipalCheck =
  | { ok: true; principal: Principal; binding: FeedbackBinding }
  | { ok: false; reason: "principal-revoked" | "binding-not-current" };

/**
 * The principal to admit a batch sealed under `expected` as, with the binding re-read from the
 * store now: it must still exist, be enabled and be at `expected.revision`, and the credential it
 * names must be the exact grant issued for it. A binding the store cannot read refuses (the store
 * throws, and so does this). Reads only.
 */
export async function resolveCurrentTriggerPrincipal(
  credentials: Pick<CredentialStore, "current">,
  bindings: Pick<FeedbackBindingStore, "get">,
  expected: { bindingId: string; revision: number },
): Promise<CurrentTriggerPrincipalCheck> {
  const binding = await bindings.get(expected.bindingId);
  if (!binding || binding.bindingId !== expected.bindingId || binding.revision !== expected.revision)
    return { ok: false, reason: "binding-not-current" };
  if (binding.state !== "enabled") return { ok: false, reason: "binding-not-current" };
  const check = resolveTriggerPrincipal(credentials, binding);
  return check.ok ? { ok: true, principal: check.principal, binding } : check;
}

/**
 * Revoke one credential, on a failed enrollment. Idempotent: `false` when the credential was
 * already revoked or is not in the file.
 */
export async function revokeTriggerPrincipal(
  credentials: Pick<CredentialStore, "revoke">,
  principal: { credentialId: string },
): Promise<boolean> {
  return credentials.revoke(principal.credentialId);
}

/**
 * Revoke every live credential issued for `binding`'s principal: the one it names, then any other
 * under its principal name. On unenrollment, before the binding is removed, and when an
 * enrollment stops part way (a credential may have been issued even if the answer was lost). The
 * named one is revoked by id, so a credentials file that cannot be read throws instead of
 * revoking nothing. Idempotent; returns the ids it revoked.
 */
export async function revokeTriggerPrincipalsFor(
  credentials: Pick<CredentialStore, "list" | "revoke">,
  binding: Pick<FeedbackBinding, "bindingId" | "principal">,
): Promise<string[]> {
  const revoked: string[] = [];
  if (binding.principal && (await credentials.revoke(binding.principal.credentialId)))
    revoked.push(binding.principal.credentialId);
  const name = triggerPrincipalName(binding.bindingId);
  for (const record of credentials.list())
    if (record.principal === name && !record.revokedAt && (await credentials.revoke(record.id)))
      revoked.push(record.id);
  return revoked;
}

/**
 * Revoke every live trigger credential that no binding names (see the module comment). The
 * credentials are listed before the bindings are read: a credential is issued only after its
 * binding is stored, so a binding stored concurrently is either seen or its credential is not
 * listed. Returns the ids it revoked.
 */
export async function reconcileTriggerPrincipals(
  credentials: Pick<CredentialStore, "list" | "revoke">,
  bindings: Pick<FeedbackBindingStore, "list">,
): Promise<string[]> {
  const live = credentials.list().filter((r) => r.principal.startsWith(PRINCIPAL_PREFIX) && !r.revokedAt);
  if (live.length === 0) return [];
  const byPrincipal = new Map((await bindings.list()).map((b) => [triggerPrincipalName(b.bindingId), b]));
  const revoked: string[] = [];
  for (const record of live) {
    const binding = byPrincipal.get(record.principal);
    // A binding that names no credential yet is pending: its enrollment issues and then records.
    if (binding && (binding.principal === undefined || binding.principal.credentialId === record.id)) continue;
    if (await credentials.revoke(record.id)) revoked.push(record.id);
  }
  return revoked;
}
