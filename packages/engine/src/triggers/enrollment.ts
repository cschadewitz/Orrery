/**
 * Repository enrollment for feedback triggers (#449; incubating flag `feedback-triggers`,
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
 * binding. The new binding is `enrolling`. It is enabled only once the daemon has taken its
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
 * see `issueTriggerPrincipal` in @orrery/daemon).
 */
export interface FeedbackTriggerPrincipals {
  issue(binding: Pick<FeedbackBinding, "bindingId" | "workflowId" | "repositoryName">): Promise<{
    id: string;
    credentialId: string;
  }>;
  revoke(principal: { credentialId: string }): Promise<unknown>;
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
  // Refuse a malformed binding before a credential exists for it.
  FeedbackBindingSchema.parse(draft);
  // The principal exists before the binding names it; a binding that could not be stored takes
  // its principal with it, so no credential outlives a failed enrollment.
  const principal = await deps.principals.issue({
    bindingId,
    workflowId: request.workflowId,
    repositoryName: repository.fullName,
  });
  try {
    return await deps.store.create(FeedbackBindingSchema.parse({ ...draft, principal }));
  } catch (error) {
    await deps.principals.revoke(principal);
    throw error;
  }
}

/** Suspension reasons only a re-verified profile clears (`orrery triggers enroll --update`). */
const PROFILE_REASONS: ReadonlySet<FeedbackReasonCode> = new Set(["profile-changed", "profile-unsupported"]);

/**
 * Turn a binding off or back on, as a person. Disabling stops intake and new admissions and
 * leaves running work alone. Enabling needs a complete baseline, and a binding suspended over
 * its profile needs the profile re-verified instead.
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
  if (enabled && current.state === "suspended" && current.reason && PROFILE_REASONS.has(current.reason))
    throw refuse(
      `${bindingId} is suspended (${current.reason}); re-verify it with orrery triggers enroll --update ${bindingId}`,
    );
  return store.update(bindingId, current.revision, (binding) => {
    const { reason: _reason, ...rest } = binding;
    return { ...rest, state: target };
  });
}

/**
 * Remove a binding, then revoke its trigger principal. An enabled binding must be disabled
 * first, so nothing is removed mid-dispatch. The binding goes first: once it is gone nothing
 * admits as its principal, whether or not the revocation that follows succeeds.
 */
export async function unenrollFeedbackBinding(
  store: FeedbackBindingStore,
  principals: Pick<FeedbackTriggerPrincipals, "revoke">,
  bindingId: string,
): Promise<FeedbackBinding> {
  const current = await store.get(bindingId);
  if (!current) throw refuse(`no feedback binding ${bindingId}`);
  if (current.state === "enabled")
    throw refuse(`${bindingId} is enabled; disable it first (orrery triggers disable ${bindingId})`);
  await store.remove(bindingId, current.revision);
  if (current.principal) await principals.revoke(current.principal);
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
