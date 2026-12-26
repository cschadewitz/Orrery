/**
 * Feedback triggers' intake in the daemon (#451; #1852, experimental flag `feedback-triggers`):
 * `orrery serve` starts the poller (`@orrery/integrations/github`) only with the flag on, only
 * when it may write its store and has an auth directory, and closes it on shutdown.
 *
 * - **Sources** are the workspace's GitHub bindings in the binding store (`auth/feedback-bindings.json`,
 *   written by `orrery triggers`). The poller reads them each cycle. It enables an enrolling binding
 *   once its baseline is complete and suspends one with a reason. Both writes name the revision it
 *   read, so a change a person made in between wins (`REVISION_STALE`).
 * - **The token** is the binding's source secret, read for the binding's own trigger principal with
 *   purpose `feedback-source` (`feedbackSecretToken`): per request, with the transport's canonical
 *   endpoint as the destination, and the transport scoped to the binding's repository. A binding
 *   without a principal, or a principal without the grant, is blocked with
 *   `source-secret-unavailable` before any request.
 * - **Routing** before anything is journaled `accepted`: the engine's `routeFeedbackEvent` on the
 *   binding as it is now, the pull request's facts from the same scan, and Orrery's own effects.
 *   Until the effect outbox is wired here (`ownEffects`), no comment id is known to be Orrery's;
 *   that is safe in v1 only because conversation comments, the one kind Orrery posts, are not read
 *   (`issueComments` off) and the router never accepts them. A binding the store no longer has,
 *   or at another revision, suppresses (`binding-disabled`).
 * - **Storage:** the intake journal under `<store>/intake` and payloads under
 *   `<store>/intake-payloads`, the same on every store backend.
 */
import { featureEnabled, type FeedbackBinding, type Logger, type OrreryConfig } from "@orrery/core";
import { routeFeedbackEvent, type FeedbackOwnEffects } from "@orrery/engine";
import {
  FileFeedbackBindingStore,
  jsonlIntakeJournal,
  ProtectedIntakePayloadStore,
  type FeedbackBindingStore,
  type IntakeJournal,
  type IntakePayloadStore,
  type LeaseStore,
} from "@orrery/store";
import {
  feedbackSecrets,
  feedbackSecretToken,
  type AuditSink,
  type CredentialStore,
  type FeedbackSecrets,
} from "@orrery/daemon";
import {
  FeedbackIntakePoller,
  GITHUB_API_URL,
  GitHubReadClient,
  type IntakeRouter,
  type IntakeSource,
  type IntakeSources,
} from "@orrery/integrations/github";
import { intakeEventId } from "@orrery/store";

export interface FeedbackIntakeWiring {
  configDir: string;
  storeDir: string;
  workspaceId: string;
  /** The configuration in effect now (secrets and hosts). */
  config: () => OrreryConfig;
  credentials: Pick<CredentialStore, "currentForPrincipal">;
  audit?: AuditSink | undefined;
  leases: LeaseStore;
  holder: string;
  logger: Logger;
  /** Defaults to the `feedback-triggers` flag. */
  enabled?: () => boolean;
  /** Tests: another binding store, token service or API URL. */
  store?: FeedbackBindingStore;
  secrets?: FeedbackSecrets;
  baseUrl?: string;
  /** Orrery's own effects on a repository (the effect outbox). None known when absent; see above. */
  ownEffects?: (repositoryId: number) => Promise<FeedbackOwnEffects>;
  /** Tests: the poller's clock, for when a source is due. */
  now?: () => number;
  /** Tests: the journal and payload store over `storeDir` (to stop a process between their writes). */
  journal?: IntakeJournal;
  payloads?: IntakePayloadStore;
}

/** Start the intake poller, or return undefined when the flag is off. */
export function startFeedbackIntake(wiring: FeedbackIntakeWiring): FeedbackIntakePoller | undefined {
  const poller = createFeedbackIntake(wiring);
  poller?.start();
  return poller;
}

/**
 * The intake poller `startFeedbackIntake` starts, built and not started (the acceptance tests
 * drive its cycles with `tick`); undefined when the flag is off.
 */
export function createFeedbackIntake(wiring: FeedbackIntakeWiring): FeedbackIntakePoller | undefined {
  if (!(wiring.enabled ?? (() => featureEnabled("feedback-triggers")))()) return undefined;
  const store = wiring.store ?? FileFeedbackBindingStore.forConfigDir(wiring.configDir);
  const baseUrl = wiring.baseUrl ?? GITHUB_API_URL;
  const secrets =
    wiring.secrets ??
    feedbackSecrets({
      secrets: () => wiring.config().secrets,
      host: (id) => wiring.config().hosts.find((h) => h.id === id),
      principals: (id) => wiring.credentials.currentForPrincipal(id),
      audit: wiring.audit,
    });
  return new FeedbackIntakePoller({
    sources: bindingSources(store, wiring.workspaceId),
    journal: wiring.journal ?? jsonlIntakeJournal(wiring.storeDir, { logger: wiring.logger }),
    payloads: wiring.payloads ?? new ProtectedIntakePayloadStore(wiring.storeDir),
    token: async (source) => {
      // The binding as it is now: its principal and source secret, at the revision listed.
      const binding = await store.get(source.bindingId);
      if (!binding?.principal || binding.revision !== source.revision)
        throw new Error("no trigger principal for this binding revision");
      return feedbackSecretToken(secrets, {
        principalId: binding.principal.id,
        secret: binding.sourceSecret,
        purpose: "feedback-source",
      });
    },
    reader: (source, token, etags) =>
      new GitHubReadClient({ baseUrl, token, etags, scope: { repositoryId: source.repositoryId } }),
    route: (source) => bindingRouter(store, source, wiring.ownEffects),
    leases: wiring.leases,
    holder: wiring.holder,
    logger: wiring.logger.child({ component: "feedback-intake" }),
    ...(wiring.now ? { now: wiring.now } : {}),
  });
}

/**
 * The engine's router for one source, on the binding as the store has it now and the pull
 * request's facts from the scan. Fails closed: a binding gone or at another revision suppresses.
 */
export function bindingRouter(
  store: FeedbackBindingStore,
  source: IntakeSource,
  ownEffects?: (repositoryId: number) => Promise<FeedbackOwnEffects>,
): IntakeRouter {
  return async ({ observation, repository, pr, parentReviewState }) => {
    const binding = await store.get(source.bindingId);
    if (!binding || binding.revision !== source.revision) return { decision: "suppress", reason: "binding-disabled" };
    const effects = ownEffects ? await ownEffects(source.repositoryId) : { commentIds: new Set<number>() };
    const contentDigest = `sha256:${"0".repeat(64)}` as const; // not a decision input
    const route = routeFeedbackEvent({
      event: {
        ...observation,
        // What the record will say until routed: it is about to be accepted, or not written.
        state: "accepted",
        payloadRef: "pending",
        contentDigest,
        eventId: intakeEventId({ ...observation, ...observation.source, contentDigest }),
        observationSeq: 0,
        observedAt: new Date(0).toISOString(),
      },
      binding,
      pr: {
        repositoryId: pr.base.repositoryId,
        prNumber: pr.number,
        prNodeId: pr.nodeId,
        state: pr.state,
        draft: pr.draft,
        headRepositoryId: pr.head.repositoryId,
        headBranch: pr.head.ref,
        defaultBranch: repository.defaultBranch,
        labelIds: pr.labels.map((label) => label.id),
      },
      // An inline comment's review, as this scan read it: the reconciler found it by the comment's
      // own `reviewId` among this pull request's reviews, so it is that review on this pull request.
      // Without it the router refuses the comment.
      ...(observation.kind === "review_comment" && observation.reviewId !== undefined && parentReviewState !== undefined
        ? {
            parentReview: {
              repositoryId: pr.base.repositoryId,
              prNumber: pr.number,
              prNodeId: pr.nodeId,
              reviewId: observation.reviewId,
              state: parentReviewState,
            },
          }
        : {}),
      ownEffects: effects,
    });
    return route.decision === "accept" ? { decision: "accept" } : { decision: route.decision, reason: route.reason };
  };
}

/** The workspace's GitHub bindings as intake sources. */
export function bindingSources(store: FeedbackBindingStore, workspaceId: string): IntakeSources {
  const source = (b: FeedbackBinding): IntakeSource => ({
    bindingId: b.bindingId,
    revision: b.revision,
    repositoryId: b.repositoryId,
    repositoryName: b.repositoryName,
    state: b.state,
    reviewerIds: b.reviewers.map((r) => r.id),
  });
  return {
    list: async () =>
      (await store.list()).filter((b) => b.workspaceId === workspaceId && b.provider === "github").map(source),
    enable: async (s, baseline) => {
      await store.update(s.bindingId, s.revision, (b) => {
        if (b.state !== "enrolling") throw new Error(`binding ${b.bindingId} is no longer enrolling`);
        return {
          ...b,
          state: "enabled",
          baseline: { maxPrNumber: baseline.maxPrNumber, completedAt: baseline.completedAt },
        };
      });
    },
    suspend: async (s, reason) => {
      await store.update(s.bindingId, s.revision, (b) => ({ ...b, state: "suspended", reason }));
    },
  };
}
