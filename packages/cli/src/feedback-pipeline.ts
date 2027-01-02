/**
 * Feedback triggers' stages after intake in the daemon (#2152; #1852, experimental flag
 * `feedback-triggers`): the batcher, the dispatcher, the recovery sweep and the publishing sweep,
 * as `orrery serve` runs them beside the intake poller (`feedback-intake.ts`). Off unless the flag
 * is on; idle, holding no lease, while the workspace has no enrolled repository.
 *
 * - **One writer per store.** A cycle runs only while this process holds the `feedback-dispatch`
 *   lease, and stands by while another live process polls the store (holds `feedback-intake`), so
 *   the daemon that writes the lanes is the one whose poller can move the batcher's cursor. Each
 *   holding of the lease is a tenure with its own lane fence, the next one from a durable counter
 *   (`<store>/feedback/dispatch.json`, taken under the lease): a daemon that lost the lease writes
 *   no lane its successor wrote. Every lane write runs inside the lease store's `withOwnership`.
 *   The effect outbox of each repository is fenced per tenure the same way, its writes refused
 *   once this process no longer holds the tenure.
 * - **A cycle**, every 30 seconds: for each enabled binding of the workspace, the batcher moves its
 *   new intake observations into lanes (its cursor through the poller, `advanceCursor`) and seals
 *   what is due, then the dispatcher admits sealed batches as the binding's trigger principal; then
 *   one recovery sweep and one publishing sweep over the store's lanes. A binding's failure is
 *   logged and leaves the others to run.
 * - **Tokens** are read for the binding's trigger principal through `feedbackSecrets` (the catalog
 *   and the principal's token grant, checked at each read), per request, the source token for
 *   reads and the publish token for the summary comment, each with the transport scoped to the
 *   binding's repository. Git gets the publish token only through `feedbackPublisherToken`: when
 *   the publisher asks for it (right before a push that passed every gate, or to read an open
 *   push's remote), for exactly the git remote the token's pinned endpoint serves for the
 *   binding's repository (`feedbackGitRemote`: `https://github.com/<owner>/<name>.git` for
 *   `https://api.github.com`, no other); the publisher hands it to that one git process's
 *   credential helper on a pipe. Not granted, not readable or another remote: none, and the push
 *   is held with `publisher-secret-unavailable`, nothing sent.
 * - **Sealed verify** (`feedbackTriggers.verifyIsolation`, `feedback-sealed-verify.ts`): absent,
 *   or set where the host does not offer it, the stages give verify no `verifyIsolation`, every
 *   candidate is provisional, and publication holds it with `verify-provisional`. Available, its
 *   candidates can be input-bound and pass every gate, and are pushed when the publish token is
 *   granted and readable.
 * - **Publication** is `FeedbackPublication`, unchanged.
 * - **A person's stop** (`settleEffect`, `triggers.settleEffect`) takes its turn with the cycles in this
 *   process, under the same tenure, so an effect is never stopped while a sweep may be sending it. The
 *   caller's right to stop it is asked again once its turn comes, and again as the stop is written.
 * - **Storage:** lanes, batches, dispatch intents and the lane fence counter under `<store>/feedback`,
 *   the effect outboxes under `<store>/effects`, the comment tag key in the auth directory
 *   (`feedbackEffectKey`), and
 *   publication's scratch repositories under `<store>/private-execution/feedback-scratch`. The same
 *   files on every store backend.
 *
 * Experimental, not a certified guard.
 */
import { execFile } from "node:child_process";
import { isAbsolute, join, resolve } from "node:path";
import { promisify } from "node:util";
import {
  featureEnabled,
  OrreryError,
  systemClock,
  type Clock,
  type FeedbackBatch,
  type FeedbackBinding,
  type FeedbackEvent,
  type FeedbackLaneKey,
  type FeedbackReasonCode,
  type HostSpec,
  type Logger,
  type SecretsConfig,
} from "@orrery/core";
import { readLocalSecret } from "@orrery/agents";
import {
  bindAddressFeedback,
  bindAddressFeedbackCandidate,
  FeedbackBatcher,
  FeedbackDispatcher,
  FeedbackPublication,
  FeedbackPublishingSweep,
  FeedbackRecoverySweep,
  effectMoved,
  feedbackEffectIds,
  feedbackPullRequestIneligibility,
  workflowRevision,
  type AddressFeedbackItem,
  type AddressFeedbackSource,
  type FeedbackCommentPort,
  type FeedbackDispatchOutcome,
  type FeedbackPublishingOutcome,
  type FeedbackRecoveryOutcome,
  type FeedbackSealOutcome,
  type FeedbackSettled,
  type FeedbackSettleRequest,
  type FeedbackPullRequestFacts,
  type FeedbackRunEndState,
  type Orchestrator,
} from "@orrery/engine";
import {
  EFFECT_OUTBOX_DIR,
  EffectOutbox,
  FeedbackEffectRecordSchema,
  FileFeedbackBindingStore,
  jsonlIntakeJournal,
  ProtectedIntakePayloadStore,
  FeedbackLaneStore,
  feedbackOutboxId,
  JsonFileDocumentStore,
  JsonlDurableInbox,
  keepLease,
  lapsed,
  ownsLease,
  StoredFeedbackBatchSchema,
  StoredFeedbackIntentSchema,
  StoredFeedbackLaneSchema,
  feedbackEffectKey,
  nextFeedbackFence,
  StoredFeedbackFenceSchema,
  type FeedbackBindingStore,
  type FeedbackEffectOutbox,
  type FeedbackLaneWriter,
  type HeldLease,
  type InboxFence,
  type IntakeJournal,
  type IntakePayloadStore,
  type LeaseStore,
} from "@orrery/store";
import {
  feedbackSecrets,
  feedbackSecretToken,
  FeedbackSecretRefused,
  resolveTriggerPrincipal,
  triggerLookup,
  triggerPublicationRuns,
  triggerRecovery,
  triggerAdmission,
  type AdmissionRetryModel,
  type Authorizer,
  type CredentialStore,
  type FeedbackSecretPurpose,
  type FeedbackSecrets,
  type TriggerChange,
} from "@orrery/daemon";
import {
  FEEDBACK_INTAKE_LEASE,
  GITHUB_API_URL,
  GitHubCommentWriter,
  GitHubReadClient,
  feedbackCommentPort,
  type FeedbackIntakePoller,
} from "@orrery/integrations/github";
import { createFeedbackIntake, type FeedbackIntakeWiring } from "./feedback-intake.js";
import type { FeedbackControl } from "./feedback-control.js";
import type { FeedbackReads } from "./feedback-reads.js";
import {
  feedbackSealedVerify,
  type FeedbackSealedVerify,
  type FeedbackSealedVerifyHost,
} from "./feedback-sealed-verify.js";

/** The lease the daemon that writes the lanes holds. */
export const FEEDBACK_DISPATCH_LEASE = "feedback-dispatch";
/** How often the stages run. */
export const FEEDBACK_PIPELINE_INTERVAL_MS = 30_000;
const LEASE_TTL_MS = 60_000;

/** Where the lanes, batches, intents and the lane fence counter live under a store. */
export function feedbackLaneFiles(storeDir: string) {
  const dir = join(storeDir, "feedback");
  return {
    lanes: join(dir, "lanes.json"),
    batches: join(dir, "batches.json"),
    intents: join(dir, "intents.json"),
    fence: join(dir, "dispatch.json"),
  };
}

/** The lane store over a store directory: the files the pipeline writes and the reads read. */
export function feedbackLaneStore(storeDir: string): FeedbackLaneStore {
  const files = feedbackLaneFiles(storeDir);
  return new FeedbackLaneStore(
    new JsonFileDocumentStore(files.lanes, StoredFeedbackLaneSchema),
    new JsonFileDocumentStore(files.batches, StoredFeedbackBatchSchema),
    new JsonFileDocumentStore(files.intents, StoredFeedbackIntentSchema),
  );
}

/** The effect outbox inbox over a store directory. */
export function feedbackOutboxInbox(storeDir: string) {
  return new JsonlDurableInbox(join(storeDir, EFFECT_OUTBOX_DIR), FeedbackEffectRecordSchema);
}

export interface FeedbackPipelineWiring {
  storeDir: string;
  workspaceId: string;
  orchestrator: Orchestrator;
  /** The daemon's admission model (`runs.admit`'s), which attaches each admitted run's execution. */
  admissions: AdmissionRetryModel;
  authorizer: Authorizer;
  credentials: Pick<CredentialStore, "current">;
  bindings: FeedbackBindingStore;
  /** The intake poller of this process: the batcher's cursor moves through it. */
  intake: Pick<FeedbackIntakePoller, "advanceCursor">;
  journal: IntakeJournal;
  payloads: IntakePayloadStore;
  /** The token service, the intake poller's own. */
  secrets: FeedbackSecrets;
  /** The secret catalog now, for the secret-value gate. */
  catalog: () => { secrets?: SecretsConfig | undefined; hosts: readonly HostSpec[] };
  /** The binding's execution profile digest as the daemon would run it now; undefined when unsupported. */
  profileDigest(binding: FeedbackBinding): Promise<string | undefined>;
  /** The auth directory: the comment tag key lives there. */
  authDir: string;
  /** The workspace's repository (`workspace.repo`) now: the run's commits are in its object directory. */
  workspaceRepo: () => string | undefined;
  leases: LeaseStore;
  holder: string;
  logger: Logger;
  /** Defaults to the `feedback-triggers` flag. */
  enabled?: () => boolean;
  /** Told, after a cycle, of each lane a stage moved (`triggers.changed`); ids only. */
  changed?: (change: TriggerChange) => void;
  /** The provider's API. Defaults to GitHub's. */
  baseUrl?: string;
  /** The push remote of a binding's repository: GitHub's for its name by default. */
  pushRemote?: (binding: FeedbackBinding) => Promise<string>;
  /** Reads a secret's value; the local host's reader by default (tests inject one). */
  readSecret?: (
    id: string,
    source: { provider: "env"; name: string } | { provider: "file"; path: string },
    hostId: string,
  ) => Promise<string>;
  /** Tests: the stores, clock and seams to observe; a fixed lane fence instead of the next durable one. */
  clock?: Clock;
  lanes?: FeedbackLaneStore;
  outbox?: FeedbackEffectOutbox;
  fence?: number;
  /** Tests: how a batch's run ended and what it recorded (`triggerPublicationRuns` by default). */
  runs?: ReturnType<typeof triggerPublicationRuns>;
  /**
   * What binds the verify step's inputs on this host (`systemFeedbackVerifyIsolation`). `serve`
   * gives it only where `feedbackTriggers.verifyIsolation` is set and the host offers it; without
   * it, candidates are provisional and every push is held (`verify-provisional`).
   */
  verifyIsolation?: AddressFeedbackSource["verifyIsolation"];
  /** Tests: the comment port as built, to observe its calls. */
  comments?: (port: FeedbackCommentPort) => FeedbackCommentPort;
  git?: ConstructorParameters<typeof FeedbackPublication>[0]["git"];
}

export type FeedbackPipelineCycle =
  | {
      status: "ran";
      sealed: FeedbackSealOutcome[];
      dispatched: FeedbackDispatchOutcome[];
      recovered: FeedbackRecoveryOutcome[];
      published: FeedbackPublishingOutcome[];
    }
  /** No binding in this workspace: no lease is held. */
  | { status: "idle" }
  /** Another process holds the dispatch lease, or polls the store. */
  | { status: "standby" }
  | { status: "closed" };

export interface FeedbackPipeline {
  /** Take or keep the dispatch lease; false while another process holds it or polls the store. */
  hold(): Promise<boolean>;
  /** One cycle. `start()` runs them; tests call this directly. */
  cycle(): Promise<FeedbackPipelineCycle>;
  /**
   * Stop one open effect of this workspace's repository, after a cycle in progress (`FeedbackPublishingSweep.settle`).
   * Refused while another process runs the stages.
   */
  settleEffect: (repositoryId: number, request: Omit<FeedbackSettleRequest, "key">) => Promise<FeedbackSettled>;
  start(): void;
  close(): Promise<void>;
  /** The current tenure's stages, after `hold()`; tests drive them one at a time. */
  stages(): Stages;
  /** The source the run's trusted nodes read (bound into the orchestrator's executors). */
  readonly nodeSource: AddressFeedbackSource;
  readonly lanes: FeedbackLaneStore;
  readonly outbox: FeedbackEffectOutbox;
}

interface Stages {
  batcher: FeedbackBatcher;
  dispatcher: FeedbackDispatcher;
  recovery: FeedbackRecoverySweep;
  publishing: FeedbackPublishingSweep;
  writer: FeedbackLaneWriter;
}

interface Tenure {
  held: HeldLease;
  fence: number;
  /** Effect outbox fences taken in this tenure, by outbox id: one acquisition each, shared. */
  outboxFences: Map<string, Promise<InboxFence>>;
  stages: Stages;
}

/**
 * The git remote the provider API at `endpoint` serves for the repository `repositoryName`
 * (`owner/name`), or `undefined` when none is known: only GitHub's, `https://github.com/…`, for
 * `https://api.github.com`.
 */
export function feedbackGitRemote(endpoint: string, repositoryName: string): string | undefined {
  if (endpoint !== GITHUB_API_URL || !/^[\w.-]+\/[\w.-]+$/.test(repositoryName)) return undefined;
  return `https://github.com/${repositoryName}.git`;
}

/**
 * The publish token git may send to `remoteUrl` for `binding`, read now: the binding's
 * `feedback-publisher` secret, for its trigger principal, through `feedbackSecrets`, so the
 * principal's grant and the catalog are checked again and the secret must be pinned to
 * `endpoint`; and only when `remoteUrl` is exactly the git remote that endpoint serves for the
 * binding's repository (`feedbackGitRemote`). `undefined` for any other remote, a binding with no
 * principal, or a read refused (not granted, not pinned there, not set): the publisher then holds
 * the push. Any other failure is thrown, by reason only.
 */
export async function feedbackPublisherToken(
  secrets: FeedbackSecrets,
  endpoint: string,
  binding: FeedbackBinding,
  remoteUrl: string,
): Promise<string | undefined> {
  if (!binding.principal || remoteUrl !== feedbackGitRemote(endpoint, binding.repositoryName)) return undefined;
  try {
    return await secrets.read({
      principalId: binding.principal.id,
      secret: binding.publishSecret,
      purpose: "feedback-publisher",
      destination: endpoint,
    });
  } catch (error) {
    if (error instanceof FeedbackSecretRefused) return undefined;
    throw error;
  }
}

/** The stages after intake, or undefined while the flag is off. Not started. */
export function createFeedbackPipeline(wiring: FeedbackPipelineWiring): FeedbackPipeline | undefined {
  if (!(wiring.enabled ?? (() => featureEnabled("feedback-triggers")))()) return undefined;
  const { bindings, journal, payloads, secrets, leases, holder, workspaceId } = wiring;
  const clock = wiring.clock ?? systemClock;
  const baseUrl = wiring.baseUrl ?? GITHUB_API_URL;
  const logger = wiring.logger.child({ component: "feedback-pipeline" });
  const lanes = wiring.lanes ?? feedbackLaneStore(wiring.storeDir);
  const inbox = feedbackOutboxInbox(wiring.storeDir);
  const outbox = wiring.outbox ?? new EffectOutbox(inbox);
  const fences = new JsonFileDocumentStore(feedbackLaneFiles(wiring.storeDir).fence, StoredFeedbackFenceSchema);
  const runs = wiring.runs ?? triggerPublicationRuns(wiring.orchestrator);
  const readSecret = wiring.readSecret ?? readLocalSecret;
  const scratchRoot = join(wiring.storeDir, "private-execution", "feedback-scratch");

  // The binding of one repository in this workspace, as stored now.
  const bindingOf = async (repositoryId: number) =>
    (await bindings.list()).find(
      (b) => b.workspaceId === workspaceId && b.provider === "github" && b.repositoryId === repositoryId,
    );
  // A reader for a binding's repository with its token for `purpose`, read per request.
  const token = (binding: FeedbackBinding, purpose: FeedbackSecretPurpose) => {
    if (!binding.principal) throw new OrreryError("REVISION_STALE", "the binding names no trigger principal");
    return feedbackSecretToken(secrets, {
      principalId: binding.principal.id,
      secret: purpose === "feedback-source" ? binding.sourceSecret : binding.publishSecret,
      purpose,
    });
  };
  const reader = (binding: FeedbackBinding, purpose: FeedbackSecretPurpose = "feedback-source") =>
    new GitHubReadClient({ baseUrl, token: token(binding, purpose), scope: { repositoryId: binding.repositoryId } });
  const facts = async (binding: FeedbackBinding, prNumber: number): Promise<FeedbackPullRequestFacts> => {
    const read = reader(binding);
    const [pr, repository] = await Promise.all([
      read.pullRequest(binding.repositoryId, prNumber),
      read.repository(binding.repositoryId),
    ]);
    return {
      repositoryId: pr.base.repositoryId,
      prNumber: pr.number,
      prNodeId: pr.nodeId,
      state: pr.state,
      draft: pr.draft,
      headRepositoryId: pr.head.repositoryId,
      headBranch: pr.head.ref,
      defaultBranch: repository.defaultBranch,
      labelIds: pr.labels.map((label) => label.id),
    };
  };
  const eventsOf = async (batch: FeedbackBatch): Promise<FeedbackEvent[]> => {
    const byId = new Map((await journal.events(batch.lane.repositoryId)).map((e) => [e.event.eventId, e.event]));
    return batch.events.map((e) => {
      const event = byId.get(e.eventId);
      if (!event) throw new OrreryError("INBOX_INVALID", `batch ${batch.batchId} names an event the journal lacks`);
      return event;
    });
  };
  const profileCurrent = async (binding: FeedbackBinding) =>
    (await wiring.profileDigest(binding)) === binding.profileDigest;
  const suspend = async (binding: FeedbackBinding, reason: FeedbackReasonCode) => {
    await bindings.update(binding.bindingId, binding.revision, (b) => ({ ...b, state: "suspended", reason }));
  };
  const admissionOptions = {
    workspaceId,
    credentials: wiring.credentials,
    bindings,
    authorizer: wiring.authorizer,
    admissions: wiring.admissions,
  };

  // Values of the secrets the daemon can read now, for the secret-value gate. A secret this
  // daemon cannot read (not set, or on another host) could not have reached a run it drives.
  const secretValues = async () => {
    const { secrets: catalog = {}, hosts } = wiring.catalog();
    const values: string[] = [];
    for (const [id, def] of Object.entries(catalog)) {
      if (hosts.find((h) => h.id === def.host)?.type !== "local") continue;
      const source =
        def.provider === "env"
          ? { provider: "env" as const, name: def.name }
          : { provider: "file" as const, path: def.path };
      try {
        values.push(await readSecret(id, source, def.host));
      } catch (error) {
        if (!(error instanceof OrreryError && error.details?.["reason"] === "missing")) throw error;
      }
    }
    return values;
  };
  const pushRemote =
    wiring.pushRemote ??
    (async (binding: FeedbackBinding) => {
      const remote = feedbackGitRemote(baseUrl, binding.repositoryName);
      if (remote === undefined)
        throw new OrreryError("CONFIG_INVALID", "no push remote is known for this provider endpoint");
      return remote;
    });
  const objectsDir = async () => {
    const repo = wiring.workspaceRepo();
    if (repo === undefined) throw new OrreryError("CONFIG_INVALID", "the workspace has no git repository");
    const { stdout } = await promisify(execFile)("git", ["rev-parse", "--path-format=absolute", "--git-common-dir"], {
      cwd: repo,
      encoding: "utf8",
    });
    const common = stdout.trim();
    return join(isAbsolute(common) ? common : resolve(repo, common), "objects");
  };
  const publicationOf = (repositoryId: number, writeFence: InboxFence, tenure: () => boolean) => {
    const binding = () => bindingOf(repositoryId);
    const current = async () => {
      const now = await binding();
      if (!now)
        throw new OrreryError("REVISION_STALE", "no binding names this repository", { reason: "binding-not-current" });
      return now;
    };
    const lazy = (purpose: FeedbackSecretPurpose) => async (handoff: Parameters<ReturnType<typeof token>>[0]) =>
      token(await current(), purpose)(handoff);
    const port = feedbackCommentPort(
      new GitHubReadClient({ baseUrl, token: lazy("feedback-publisher"), scope: { repositoryId } }),
      new GitHubCommentWriter({ baseUrl, token: lazy("feedback-publisher"), scope: { repositoryId } }),
    );
    return (effectKey: Uint8Array) =>
      new FeedbackPublication({
        outbox,
        outboxId: feedbackOutboxId(repositoryId),
        clock,
        effectKey,
        scratchRoot,
        ...(wiring.git ? { git: wiring.git } : {}),
        writeOptions: () => ({
          fence: writeFence,
          guard: () => {
            if (!tenure())
              throw new OrreryError("REVISION_STALE", "the feedback dispatch tenure ended", { reason: "fenced" });
          },
        }),
        comments: wiring.comments ? wiring.comments(port) : port,
        source: {
          binding: (id) => bindings.get(id),
          profileDigest: async (b) => (await wiring.profileDigest(b)) ?? "",
          evidence: (runId, batch) => runs.evidence(runId, batch),
          pullRequest: async (_repositoryId, prNumber) => facts(await current(), prNumber),
          reviewers: async (batch) => {
            const seen = new Map<number, string>();
            for (const event of await eventsOf(batch)) seen.set(event.actor.id, event.actor.login);
            return [...seen].map(([id, login]) => ({ id, login }));
          },
          secretValues,
          publisherToken: (b, remoteUrl) => feedbackPublisherToken(secrets, baseUrl, b, remoteUrl),
          publisherAccountId: async (b) => (await reader(b, "feedback-publisher").authenticatedUser()).id,
          pushTarget: async (b) => ({ remoteUrl: await pushRemote(b), objectsDir: await objectsDir() }),
        },
      });
  };

  // The run's trusted nodes: the sealed batch and its protected payloads, for its own principal.
  const nodeSource: AddressFeedbackSource = {
    triggerBinding: async (actor) => {
      const binding = (await bindings.list()).find(
        (b) => b.workspaceId === workspaceId && b.principal?.id === actor.principalId,
      );
      if (!binding?.principal || binding.principal.credentialId !== actor.credentialId) return undefined;
      return resolveTriggerPrincipal(wiring.credentials, binding).ok ? binding : undefined;
    },
    batch: async (bindingId, batchId) => {
      const batch = await lanes.getBatch(batchId);
      if (!batch || batch.bindingId !== bindingId) return undefined;
      const items: AddressFeedbackItem[] = [];
      for (const event of await eventsOf(batch)) {
        const payload = await payloads.get(event);
        if (!payload) return undefined;
        items.push({ eventId: event.eventId, reviewerLogin: event.actor.login, payload });
      }
      return { batch, items };
    },
    currentProfileDigest: (binding) => wiring.profileDigest(binding),
    ...(wiring.verifyIsolation ? { verifyIsolation: wiring.verifyIsolation } : {}),
  };
  bindAddressFeedback(wiring.orchestrator.executors, nodeSource);
  bindAddressFeedbackCandidate(wiring.orchestrator.executors, nodeSource);

  const build = (tenure: () => Tenure | undefined, fence: number): Stages => {
    const ended = () => new OrreryError("REVISION_STALE", "the feedback dispatch tenure ended", { reason: "fenced" });
    const writer: FeedbackLaneWriter = {
      fence,
      guard: (write) => {
        const now = tenure();
        if (!now?.held.held) throw ended();
        return leases.withOwnership(now.held.lease, write);
      },
    };
    const outboxFence = (outboxId: string) => {
      const now = tenure();
      if (!now?.held.held) return Promise.reject(ended());
      const known = now.outboxFences.get(outboxId);
      if (known) return known;
      const taken = leases.withOwnership(now.held.lease, () =>
        inbox.acquireFence(outboxId, holder, {
          guard: () => {
            if (tenure() !== now || !now.held.held) throw ended();
          },
        }),
      );
      now.outboxFences.set(outboxId, taken);
      taken.catch(() => {
        if (now.outboxFences.get(outboxId) === taken) now.outboxFences.delete(outboxId);
      });
      return taken;
    };
    const live = (t: Tenure | undefined) => () => tenure() === t && t?.held.held === true;
    return {
      writer,
      batcher: new FeedbackBatcher({
        lanes,
        intake: {
          pending: (id, consumer) => journal.pending(id, consumer),
          advance: (id, consumer, seq) => wiring.intake.advanceCursor(id, consumer, seq),
        },
        bindings,
        clock,
        writer,
        profileCurrent,
        suspend,
        revalidate: async (binding, key, pending) => {
          const pr = await facts(binding, key.prNumber);
          const reason = feedbackPullRequestIneligibility(binding, pr);
          if (reason) return { eligible: false, reason };
          const read = reader(binding);
          const reviews = await read.reviews(binding.repositoryId, key.prNumber);
          // Not read in full: nothing can be said about what is gone, so nothing seals.
          if (!reviews.complete) throw new OrreryError("REVISION_STALE", "the reviews were not read in full");
          const live = new Set(reviews.items.filter((r) => r.state !== "DISMISSED").map((r) => r.id));
          const all = new Map((await journal.events(binding.repositoryId)).map((e) => [e.event.eventId, e.event]));
          const current = new Map<string, FeedbackEvent>();
          for (const id of pending) {
            const event = all.get(id);
            if (!event || event.state !== "accepted") continue;
            if (event.kind === "review" && !live.has(event.nativeId)) continue;
            current.set(`${event.kind}:${event.nativeId}`, event);
          }
          const head = (await read.pullRequest(binding.repositoryId, key.prNumber)).head.sha;
          return {
            eligible: true,
            headSha: head,
            events: [...current.values()].map((e) => ({
              eventId: e.eventId,
              kind: e.kind,
              nativeId: e.nativeId,
              contentDigest: e.contentDigest,
            })),
          };
        },
      }),
      dispatcher: new FeedbackDispatcher({
        lanes,
        clock,
        writer,
        bindings,
        profileCurrent,
        suspend,
        pullRequest: async (binding, key) => {
          const pr = await facts(binding, key.prNumber);
          const reason = feedbackPullRequestIneligibility(binding, pr);
          if (reason) return { eligible: false, reason };
          const head = (await reader(binding).pullRequest(binding.repositoryId, key.prNumber)).head.sha;
          return { eligible: true, headSha: head, headBranch: pr.headBranch };
        },
        principalCurrent: async (binding) => resolveTriggerPrincipal(wiring.credentials, binding).ok,
        workflowRevision: async (binding) => {
          const definition = wiring.orchestrator.workflows.list().find((w) => w.id === binding.workflowId);
          return definition ? workflowRevision(definition) : undefined;
        },
        lookup: triggerLookup(admissionOptions),
        admit: triggerAdmission(admissionOptions),
      }),
      recovery: new FeedbackRecoverySweep({
        lanes,
        clock,
        writer,
        binding: async (key: FeedbackLaneKey) =>
          key.workspaceId === workspaceId ? bindingOf(key.repositoryId) : undefined,
        ...triggerRecovery({ ...admissionOptions, orchestrator: wiring.orchestrator }),
      }),
      publishing: new FeedbackPublishingSweep({
        lanes,
        clock,
        writer,
        runEnd: (intent): Promise<FeedbackRunEndState> => runs.runEnd(intent),
        publication: {
          publish: async (end) => {
            const outboxId = feedbackOutboxId(end.batch.lane.repositoryId);
            const writeFence = await outboxFence(outboxId);
            const key = await feedbackEffectKey(wiring.authDir);
            return publicationOf(end.batch.lane.repositoryId, writeFence, live(tenure()))(key).publish(end);
          },
          settleOpen: async (request) => {
            const { repositoryId } = request.batch.lane;
            const writeFence = await outboxFence(feedbackOutboxId(repositoryId));
            const key = await feedbackEffectKey(wiring.authDir);
            return publicationOf(repositoryId, writeFence, live(tenure()))(key).settleOpen(request);
          },
        },
      }),
    };
  };

  let tenure: Tenure | undefined;
  let closed = false;
  let timer: ReturnType<typeof setTimeout> | undefined;
  let running: Promise<unknown> | undefined;

  const drop = async () => {
    const t = tenure;
    tenure = undefined;
    if (t) await t.held.release().catch(() => undefined);
  };
  /** Whether another live process polls this store: it, not this one, can move the batcher's cursor. */
  const pollsElsewhere = async () => {
    const polling = await leases.get(FEEDBACK_INTAKE_LEASE);
    return polling !== undefined && polling.holder !== holder && !lapsed(polling, clock.now());
  };
  const nextFence = (held: HeldLease) =>
    leases.withOwnership(held.lease, async () => {
      if (wiring.fence !== undefined) return wiring.fence;
      return nextFeedbackFence(fences);
    });

  const hold = async (): Promise<boolean> => {
    if (closed) return false;
    if (await pollsElsewhere()) {
      await drop();
      return false;
    }
    if (tenure?.held.held) return true;
    await drop();
    const lease = await leases.acquire({
      resource: FEEDBACK_DISPATCH_LEASE,
      holder,
      ttlMs: LEASE_TTL_MS,
      note: "feedback dispatch",
    });
    if (!ownsLease(lease, holder)) return false;
    const held = keepLease(leases, lease);
    let fence: number;
    try {
      fence = await nextFence(held);
    } catch (error) {
      await held.release().catch(() => undefined);
      throw error;
    }
    // The stages read the tenure back at each write, so a later tenure's lease never covers them.
    const next: Tenure = {
      held,
      fence,
      outboxFences: new Map(),
      stages: build(() => (tenure === next ? next : undefined), fence),
    };
    tenure = next;
    return true;
  };

  const settle = async <T>(what: string, binding: FeedbackBinding | undefined, step: () => Promise<T[]>) => {
    try {
      return await step();
    } catch (error) {
      logger.warn(`feedback ${what} failed`, {
        ...(binding ? { bindingId: binding.bindingId, repositoryId: binding.repositoryId } : {}),
        error: error instanceof Error ? error.message : String(error),
      });
      return [];
    }
  };

  // What a cycle changed, for `triggers.changed`: a lane a stage wrote, by binding and pull request.
  const announce = (
    changed: (change: TriggerChange) => void,
    listed: readonly FeedbackBinding[],
    moved: ReadonlySet<string>,
    recovered: readonly FeedbackRecoveryOutcome[],
    published: readonly FeedbackPublishingOutcome[],
  ) => {
    const at = clock.isoNow();
    for (const bindingId of moved) changed({ bindingId, kind: "lane", at });
    const unmoved = new Set(["unchanged", "skipped", "pending", "error"]);
    for (const outcome of [...recovered, ...published]) {
      if (unmoved.has(outcome.kind) && !("marked" in outcome && outcome.marked)) continue;
      const binding = listed.find((b) => b.repositoryId === outcome.key.repositoryId);
      if (binding) changed({ bindingId: binding.bindingId, kind: "lane", prNumber: outcome.key.prNumber, at });
    }
  };

  // Cycles and a person's settlements, one at a time in this process.
  let turn: Promise<unknown> = Promise.resolve();
  const inTurn = <T>(step: () => Promise<T>): Promise<T> => {
    const next = turn.then(step);
    turn = next.catch(() => undefined);
    return next;
  };

  const settleEffect = async (
    repositoryId: number,
    request: Omit<FeedbackSettleRequest, "key">,
  ): Promise<FeedbackSettled> => {
    const { effectId } = request;
    // The turn may have come long after the call: nothing is taken or read for a caller who lost the right to it.
    request.authorize();
    if (closed || !(await hold()))
      throw new OrreryError("NOT_SUPPORTED", "another process is running this workspace's feedback triggers", {
        effectId,
      });
    const lane = (await lanes.list({ workspaceId, repositoryId })).find(({ activeBatchId }) => {
      if (activeBatchId === undefined) return false;
      const ids = feedbackEffectIds(activeBatchId);
      return effectId === ids.push || effectId === ids.comment;
    });
    if (!lane) throw effectMoved(effectId);
    const settled = await tenure!.stages.publishing.settle({ ...request, key: lane.key });
    const binding = await bindingOf(repositoryId);
    if (binding)
      wiring.changed?.({
        bindingId: binding.bindingId,
        kind: "lane",
        prNumber: lane.key.prNumber,
        at: clock.isoNow(),
      });
    return settled;
  };

  const runCycle = async (): Promise<FeedbackPipelineCycle> => {
    if (closed) return { status: "closed" };
    const listed = (await bindings.list()).filter((b) => b.workspaceId === workspaceId && b.provider === "github");
    if (listed.length === 0) {
      await drop();
      return { status: "idle" };
    }
    if (!(await hold())) return { status: "standby" };
    const { batcher, dispatcher, recovery, publishing } = tenure!.stages;
    const sealed: FeedbackSealOutcome[] = [];
    const dispatched: FeedbackDispatchOutcome[] = [];
    // The bindings whose seal or dispatch pass moved a lane.
    const moved = new Set<string>();
    for (const binding of listed) {
      if (binding.state !== "enabled") continue;
      await settle("intake", binding, async () => [await batcher.intake(binding)]);
      const now = await bindings.get(binding.bindingId);
      if (now?.state !== "enabled") continue;
      const seals = await settle("sealing", now, () => batcher.pass(now));
      const then = await bindings.get(binding.bindingId);
      const dispatches = then?.state === "enabled" ? await settle("dispatch", then, () => dispatcher.pass(then)) : [];
      sealed.push(...seals);
      dispatched.push(...dispatches);
      if ([...seals, ...dispatches].some((o) => o.kind !== "waiting" && o.kind !== "pending"))
        moved.add(binding.bindingId);
    }
    const recovered = await settle("recovery", undefined, () => recovery.sweep());
    const published = await settle("publishing", undefined, () => publishing.sweep());
    if (wiring.changed) announce(wiring.changed, listed, moved, recovered, published);
    return { status: "ran", sealed, dispatched, recovered, published };
  };

  const cycle = () => inTurn(runCycle);

  const schedule = (delay: number) => {
    timer = setTimeout(() => {
      running = cycle()
        .catch((error: unknown) =>
          logger.warn("feedback pipeline cycle failed", {
            error: error instanceof Error ? error.message : String(error),
          }),
        )
        .finally(() => {
          running = undefined;
          if (!closed) schedule(FEEDBACK_PIPELINE_INTERVAL_MS);
        });
    }, delay);
    timer.unref?.();
  };

  return {
    hold,
    cycle,
    settleEffect: (repositoryId, request) => inTurn(() => settleEffect(repositoryId, request)),
    start: () => {
      if (!timer && !closed) schedule(0);
    },
    close: async () => {
      closed = true;
      if (timer) clearTimeout(timer);
      timer = undefined;
      await running?.catch(() => undefined);
      await turn;
      await drop();
    },
    stages: () => {
      if (!tenure) throw new OrreryError("REVISION_STALE", "no feedback dispatch tenure is held", { reason: "fenced" });
      return tenure.stages;
    },
    nodeSource,
    lanes,
    outbox,
  };
}

export interface FeedbackTriggersWiring extends Omit<
  FeedbackIntakeWiring,
  "store" | "secrets" | "journal" | "payloads" | "enabled" | "now" | "baseUrl"
> {
  credentials: Pick<CredentialStore, "current" | "currentForPrincipal">;
  orchestrator: Orchestrator;
  /** The daemon's admission model; without one only intake runs. */
  admissions: AdmissionRetryModel | undefined;
  authorizer: Authorizer;
  profileDigest(binding: FeedbackBinding): Promise<string | undefined>;
  /** Given the pipeline's settlement once it exists (`feedbackControl`). */
  control?: Pick<FeedbackControl, "attachSettle">;
  /** The trigger reads `serve` answers (`feedbackReads`): given the poller's health and the pipeline's changes. */
  reads?: FeedbackReads;
  /** Tests: the host asked for sealed verify (`feedbackSealedVerify`); this system's by default. */
  sealedVerifyHost?: FeedbackSealedVerifyHost;
}

/** What `startFeedbackTriggers` started. */
export interface FeedbackTriggers {
  close(): Promise<void>;
  /** Whether this host binds verify inputs, decided once at the start; absent without the pipeline. */
  sealedVerify?: FeedbackSealedVerify;
  /** The stages after intake (tests read the source they give the run's nodes). */
  pipeline?: FeedbackPipeline;
}

/**
 * What `orrery serve` starts with the flag on (#1852, #2152): the intake poller and, beside it on the
 * same token service, journal and binding store, the stages after intake. Undefined with the flag off.
 *
 * With `feedbackTriggers.verifyIsolation` set, the host is asked once, here, for sealed verify
 * (`feedbackSealedVerify`): available, the stages give it to verify as `verifyIsolation`;
 * unavailable, they run without it, as with the setting absent, and the reason is logged.
 */
export async function startFeedbackTriggers(wiring: FeedbackTriggersWiring): Promise<FeedbackTriggers | undefined> {
  if (!featureEnabled("feedback-triggers")) return undefined;
  const store = FileFeedbackBindingStore.forConfigDir(wiring.configDir);
  const journal = jsonlIntakeJournal(wiring.storeDir, { logger: wiring.logger });
  const payloads = new ProtectedIntakePayloadStore(wiring.storeDir);
  const secrets = feedbackSecrets({
    secrets: () => wiring.config().secrets,
    host: (id) => wiring.config().hosts.find((h) => h.id === id),
    principals: (id) => wiring.credentials.currentForPrincipal(id),
    audit: wiring.audit,
  });
  const intake = createFeedbackIntake({ ...wiring, store, secrets, journal, payloads });
  if (!intake) return undefined;
  const sealed = wiring.admissions
    ? await feedbackSealedVerify(wiring.config().feedbackTriggers, wiring.sealedVerifyHost)
    : undefined;
  if (sealed?.status.state === "available")
    wiring.logger.info("feedback triggers: sealed verify is available; verify inputs are bound on this host", {
      bubblewrap: sealed.status.bubblewrap,
      version: sealed.status.version,
      toolchain: sealed.status.toolchain,
      ...(sealed.status.scratch ? { scratch: sealed.status.scratch } : {}),
    });
  else if (sealed?.status.state === "unavailable")
    wiring.logger.warn(
      "feedback triggers: sealed verify is set but this host does not offer it; verify evidence stays provisional and every push is held (verify-provisional)",
      { reason: sealed.status.reason, toolchain: sealed.status.toolchain },
    );
  const pipeline = wiring.admissions
    ? createFeedbackPipeline({
        storeDir: wiring.storeDir,
        workspaceId: wiring.workspaceId,
        orchestrator: wiring.orchestrator,
        admissions: wiring.admissions,
        authorizer: wiring.authorizer,
        credentials: wiring.credentials,
        bindings: store,
        intake,
        journal,
        payloads,
        secrets,
        catalog: () => wiring.config(),
        profileDigest: (binding) => wiring.profileDigest(binding),
        authDir: join(wiring.configDir, "auth"),
        workspaceRepo: () => {
          const workspace = wiring.config().workspace;
          return workspace.provider === "git-worktree" ? resolve(wiring.configDir, workspace.repo) : undefined;
        },
        leases: wiring.leases,
        holder: wiring.holder,
        logger: wiring.logger,
        ...(wiring.reads ? { changed: wiring.reads.changed } : {}),
        ...(sealed?.isolation ? { verifyIsolation: sealed.isolation } : {}),
      })
    : undefined;
  wiring.reads?.attachHealth(() => intake.health());
  if (pipeline) wiring.control?.attachSettle(pipeline.settleEffect);
  intake.start();
  pipeline?.start();
  return {
    close: async () => {
      await pipeline?.close();
      await intake.close();
    },
    ...(sealed ? { sealedVerify: sealed.status } : {}),
    ...(pipeline ? { pipeline } : {}),
  };
}
