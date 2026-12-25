/**
 * Repository enrollment for feedback triggers (#449; experimental flag `feedback-triggers`,
 * #1852): the one deliberate step after which the daemon may act on a repository's reviews
 * unattended. Design: docs/feedback-triggers.md, "Enrollment".
 *
 * Enrollment resolves every name the owner typed (the repository, each reviewer, the opt-out
 * label) and the source token's own account to the provider's numeric ids, once, online, and
 * stores the ids. Names are kept for display only; nothing later compares them. A name the
 * provider answers for under a different spelling than the one typed (a renamed repository or
 * user the provider redirects to) is refused, so the owner enrolls what they meant.
 *
 * Enrollment also issues the binding's restricted trigger principal and records it in the
 * binding (stored first naming none, so an enrollment that stops part way admits nothing). The new binding is `enrolling`. It is enabled only once the daemon has taken its
 * baseline, so nothing that exists at enrollment is ever dispatched.
 *
 * The provider is reached through `FeedbackProviderDirectory`, so this module needs no client of
 * its own and tests run without a network.
 */
import {
  FEEDBACK_RECORD_VERSION,
  FeedbackBindingSchema,
  OrreryError,
  type FeedbackArgv,
  type FeedbackBinding,
  type FeedbackBindingState,
  type FeedbackReasonCode,
  type GitHubNumericId,
} from "@orrery/core";
import { newFeedbackBindingId, type FeedbackBindingStore } from "@orrery/store";

/** The provider's answers enrollment needs, each by name and resolved to an id. */
export interface FeedbackProviderDirectory {
  /** The repository `owner/name`, as the provider names it now. */
  repository(fullName: string): Promise<{ id: GitHubNumericId; fullName: string }>;
  user(login: string): Promise<{ id: GitHubNumericId; login: string }>;
  /** The account the source token authenticates as. */
  tokenAccount(): Promise<{ id: GitHubNumericId; login: string }>;
  label(repositoryId: GitHubNumericId, name: string): Promise<{ id: GitHubNumericId; name: string }>;
}

/** What enrollment records about the execution profile (verified by the profile check). */
export interface FeedbackProfileCheck {
  (input: {
    workflowId: string;
    agentId: string;
    prepare?: FeedbackArgv;
    verify: readonly FeedbackArgv[];
  }): Promise<{ profileDigest: string }>;
}

export interface FeedbackEnrollmentRequest {
  workspaceId: string;
  /** `owner/name`, as typed. */
  repository: string;
  reviewers: readonly string[];
  sourceSecret: string;
  publishSecret: string;
  workflowId: string;
  agentId: string;
  prepare?: FeedbackArgv;
  verify: readonly FeedbackArgv[];
  protectedBranches?: readonly string[];
  protectedPaths?: readonly string[];
  optOutLabel?: string;
}

/**
 * Issues and revokes a binding's restricted trigger principal (the daemon's credential store;
 * see `issueTriggerPrincipal` and `revokeTriggerPrincipalsFor` in @orrery/daemon).
 */
export interface FeedbackTriggerPrincipals {
  /** Issues the principal with the token grant for the binding's own source and publish secrets. */
  issue(
    binding: Pick<FeedbackBinding, "bindingId" | "workflowId" | "repositoryName" | "sourceSecret" | "publishSecret">,
  ): Promise<{
    id: string;
    credentialId: string;
  }>;
  /**
   * Revoke every credential issued for the binding's principal, the one it names and any other,
   * whether or not an earlier issue was acknowledged. Throws when that cannot be done.
   */
  revokeForBinding(binding: Pick<FeedbackBinding, "bindingId" | "principal">): Promise<unknown>;
}

export interface FeedbackEnrollmentDeps {
  store: FeedbackBindingStore;
  directory: FeedbackProviderDirectory;
  checkProfile: FeedbackProfileCheck;
  principals: FeedbackTriggerPrincipals;
  /** A new binding id; `newFeedbackBindingId` by default. */
  newId?: () => string;
}

const REPOSITORY = /^[A-Za-z0-9_.-]+\/[A-Za-z0-9_.-]+$/;
const LOGIN = /^[A-Za-z0-9](?:[A-Za-z0-9-]{0,38})$/;
/** GitHub compares repository names and logins without regard to case. */
const sameName = (a: string, b: string) => a.toLowerCase() === b.toLowerCase();

function refuse(message: string): OrreryError {
  return new OrreryError("CONFIG_INVALID", message);
}

/** Enroll `request.repository`: resolve ids, check the profile, and store an `enrolling` binding. */
export async function enrollFeedbackRepository(
  request: FeedbackEnrollmentRequest,
  deps: FeedbackEnrollmentDeps,
): Promise<FeedbackBinding> {
  if (!REPOSITORY.test(request.repository)) throw refuse("the repository is owner/name");
  if (request.reviewers.length === 0) throw refuse("name at least one --reviewer");
  for (const login of request.reviewers) if (!LOGIN.test(login)) throw refuse(`'${login}' is not a GitHub login`);
  if (new Set(request.reviewers.map((l) => l.toLowerCase())).size !== request.reviewers.length)
    throw refuse("a reviewer is named twice");

  const repository = await deps.directory.repository(request.repository);
  if (!sameName(repository.fullName, request.repository))
    throw refuse(
      `the provider answers for ${request.repository} as ${repository.fullName}; enroll it by its current name`,
    );
  const existing = await deps.store.forRepository(request.workspaceId, repository.id);
  if (existing)
    throw refuse(`${repository.fullName} is already enrolled as ${existing.bindingId}; one binding per repository`);

  const reviewers: { id: GitHubNumericId; login: string }[] = [];
  for (const login of request.reviewers) {
    const user = await deps.directory.user(login);
    if (!sameName(user.login, login))
      throw refuse(`the provider answers for ${login} as ${user.login}; enroll the reviewer by their current login`);
    reviewers.push({ id: user.id, login: user.login });
  }
  if (new Set(reviewers.map((r) => r.id)).size !== reviewers.length) throw refuse("two reviewers are one account");
  const account = await deps.directory.tokenAccount();
  let optOutLabelId: GitHubNumericId | undefined;
  if (request.optOutLabel !== undefined) {
    const label = await deps.directory.label(repository.id, request.optOutLabel);
    if (label.name !== request.optOutLabel)
      throw refuse(`the provider answers for label '${request.optOutLabel}' as '${label.name}'`);
    optOutLabelId = label.id;
  }

  const { profileDigest } = await deps.checkProfile({
    workflowId: request.workflowId,
    agentId: request.agentId,
    ...(request.prepare ? { prepare: request.prepare } : {}),
    verify: request.verify,
  });

  const bindingId = (deps.newId ?? newFeedbackBindingId)();
  const draft = {
    v: FEEDBACK_RECORD_VERSION,
    bindingId,
    revision: 1,
    provider: "github",
    repositoryId: repository.id,
    repositoryName: repository.fullName,
    workspaceId: request.workspaceId,
    state: "enrolling",
    reviewers,
    tokenAccountId: account.id,
    sourceSecret: request.sourceSecret,
    publishSecret: request.publishSecret,
    workflowId: request.workflowId,
    agentId: request.agentId,
    ...(request.prepare ? { prepare: request.prepare } : {}),
    verify: request.verify,
    profileDigest,
    ...(request.protectedBranches?.length ? { protectedBranches: request.protectedBranches } : {}),
    ...(request.protectedPaths?.length ? { protectedPaths: request.protectedPaths } : {}),
    ...(optOutLabelId !== undefined ? { optOutLabelId } : {}),
  };
  // The binding and its credential are in two files, so the writes are ordered to keep every
  // partial state closed. The binding is stored first, naming no principal: a durable pending
  // state in which nothing is admitted. Then the credential is issued, then recorded in the
  // binding. If any step fails, or its answer is lost, every credential for the binding is
  // revoked and the binding, if it was stored, removed; an exit before that leaves a pending binding, which
  // admits nothing and which unenrolling clears (`reconcileTriggerPrincipals` in @orrery/daemon).
  const stored = FeedbackBindingSchema.parse(draft);
  try {
    const pending = await deps.store.create(stored);
    const principal = await deps.principals.issue({
      bindingId,
      workflowId: request.workflowId,
      repositoryName: repository.fullName,
      sourceSecret: request.sourceSecret,
      publishSecret: request.publishSecret,
    });
    return await deps.store.update(bindingId, pending.revision, (binding) => ({ ...binding, principal }));
  } catch (error) {
    await abandonEnrollment(deps, bindingId).catch(() => {
      // The binding stays pending or names a revoked credential; either admits nothing, and
      // `orrery triggers unenroll` finishes the cleanup. The first error is the one to report.
    });
    throw error;
  }
}

/** Undo an enrollment that stopped part way: revoke first, then remove what is stored now. */
async function abandonEnrollment(deps: FeedbackEnrollmentDeps, bindingId: string): Promise<void> {
  const stored = await deps.store.get(bindingId);
  await deps.principals.revokeForBinding({ bindingId, ...(stored?.principal ? { principal: stored.principal } : {}) });
  if (stored) await deps.store.remove(bindingId, stored.revision);
}

/** Suspension reasons only a re-verified profile clears (`orrery triggers enroll --update`). */
const PROFILE_REASONS: ReadonlySet<FeedbackReasonCode> = new Set(["profile-changed", "profile-unsupported"]);

/**
 * Turn a binding off or back on, as a person. Disabling stops intake and new admissions; a run
 * already admitted is not stopped, but its trusted commands are refused from then on, since the
 * binding is no longer at the revision it was admitted under (`feedbackTrustedCommand`). Enabling needs a complete baseline, and a binding suspended over
 * its profile needs the profile re-verified instead.
 *
 * A suspension is Orrery's, not the operator's preference, and its reason is the remediation, so
 * no transition here erases it unresolved: a suspended binding is not disabled (it is already
 * stopped; unenroll it to remove it), and one suspended over its profile is not enabled. Only a
 * suspension whose cause a person fixes outside Orrery (a secret, a principal) clears on enable.
 */
export async function setFeedbackBindingEnabled(
  store: FeedbackBindingStore,
  bindingId: string,
  enabled: boolean,
): Promise<FeedbackBinding> {
  const current = await store.get(bindingId);
  if (!current) throw refuse(`no feedback binding ${bindingId}`);
  const target: FeedbackBindingState = enabled ? "enabled" : "disabled";
  if (current.state === target) return current;
  if (current.state === "enrolling")
    throw refuse(
      `${bindingId} is still enrolling (its baseline is not complete); ${enabled ? "it is enabled once the baseline is taken" : "unenroll it instead"}`,
    );
  if (current.state === "suspended" && !enabled)
    throw refuse(
      `${bindingId} is suspended (${current.reason}) and already stopped; disabling it would drop the reason. Resolve the suspension, or unenroll it`,
    );
  if (enabled && current.state === "suspended" && (!current.reason || PROFILE_REASONS.has(current.reason)))
    throw refuse(
      `${bindingId} is suspended (${current.reason}); re-verify it with orrery triggers enroll --update ${bindingId}`,
    );
  // The write names the revision read above, so a suspension written in between refuses it
  // (REVISION_STALE) rather than being overwritten.
  return store.update(bindingId, current.revision, (binding) => {
    const { reason: _reason, ...rest } = binding;
    return { ...rest, state: target };
  });
}

/**
 * Revoke a binding's trigger principal, then remove the binding. An enabled binding must be
 * disabled first, so nothing is removed mid-dispatch. The credentials go first: an exit before
 * the removal leaves a binding whose credentials are revoked, which admits nothing, and
 * unenrolling again finishes. It also revokes a credential left by an enrollment that stopped
 * before recording it.
 */
export async function unenrollFeedbackBinding(
  store: FeedbackBindingStore,
  principals: Pick<FeedbackTriggerPrincipals, "revokeForBinding">,
  bindingId: string,
): Promise<FeedbackBinding> {
  const current = await store.get(bindingId);
  if (!current) throw refuse(`no feedback binding ${bindingId}`);
  if (current.state === "enabled")
    throw refuse(`${bindingId} is enabled; disable it first (orrery triggers disable ${bindingId})`);
  await principals.revokeForBinding(current);
  await store.remove(bindingId, current.revision);
  return current;
}

/**
 * `orrery triggers enroll --update`: re-verify a binding's execution profile and accept its
 * digest as it is now. A binding suspended over its profile is enabled again; any other state
 * is kept. Nothing else about the binding changes; names are not resolved again.
 */
export async function updateFeedbackProfile(
  store: FeedbackBindingStore,
  checkProfile: FeedbackProfileCheck,
  bindingId: string,
): Promise<FeedbackBinding> {
  const current = await store.get(bindingId);
  if (!current) throw refuse(`no feedback binding ${bindingId}`);
  const { profileDigest } = await checkProfile({
    workflowId: current.workflowId,
    agentId: current.agentId,
    ...(current.prepare ? { prepare: current.prepare } : {}),
    verify: current.verify,
  });
  return store.update(bindingId, current.revision, (binding) => {
    if (binding.state === "suspended" && binding.reason && PROFILE_REASONS.has(binding.reason)) {
      const { reason: _reason, ...rest } = binding;
      return { ...rest, state: "enabled", profileDigest };
    }
    return { ...binding, profileDigest };
  });
}
