/**
 * The feedback-triggers pipeline for the acceptance tests (#1852, C10): a fake GitHub, a bare git
 * remote and a workspace clone (`createFeedbackWorld`), and one "daemon" composed over a store
 * directory from the production components (`openFeedbackDaemon`). Nothing here decides anything a
 * component decides: each stage is the shipped code, and this file only connects them the way a
 * daemon would. `orrery serve` composes intake only (`createFeedbackIntake`); the stages after it
 * are composed here, which is the composition the acceptance proves, not one `serve` starts yet.
 *
 * - Intake: `createFeedbackIntake` (the poller `serve` starts, with the source secret read for the
 *   binding's trigger principal and the engine's router), driven with `tick`. The token read is
 *   the production `feedbackSecrets`: the secret catalog (pinned to the fake GitHub) and the token
 *   grant enrollment issues on the trigger principal, checked at every read. Only the value reader
 *   is a stand-in, so nothing reads the environment.
 * - Batcher, dispatcher, recovery sweep and publishing sweep (`@orrery/engine`) over file-backed
 *   lanes, under one `feedback-dispatch` lease whose fence token the caller gives (a restarted
 *   daemon gives a higher one). The batcher's journal cursor moves through the poller
 *   (`advanceCursor`), under its tenure and journal fence.
 * - Admission: `triggerAdmission`, `triggerLookup` and `triggerRecovery` (`@orrery/daemon`) on the
 *   production `AdmissionRetryModel` from `bootstrap`, with `daemonExecutionRuntime` as `serve`
 *   wires it, as the binding's trigger principal.
 * - The run: the shipped `address-feedback` workflow and templates, an owned root worktree
 *   (`isolateRoots`) of the workspace clone, and the trusted nodes bound to a source that reads the
 *   sealed batch and its protected payloads. The agent is scripted in process, as the Codex
 *   app-server driver's stand-in (`runCommand` honours only a step's per-run grant).
 * - Publication: `FeedbackPublication` with the run's evidence read by `triggerPublicationRuns`
 *   (always provisional, so the push is held). Only with `inputBound` does this file mark the
 *   evidence input-bound, as the C6b cross-check does: a test-only stand-in for verify inputs
 *   bound independently, which no production path can produce.
 *
 * Every store lives under the daemon's directory, so a second `openFeedbackDaemon` over it (in this
 * process or in a child, `feedback-pipeline-child.ts`) is the same daemon restarted.
 */
import { execFileSync } from "node:child_process";
import { cp, mkdir, mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import type { AgentSession } from "@orrery/agents";
import {
  FeedbackBindingSchema,
  parseDeliverablesBlock,
  parseOrreryConfig,
  silentLogger,
  type Clock,
  type FeedbackBatch,
  type FeedbackBinding,
  type FeedbackEvent,
  type FeedbackLaneKey,
  type FeedbackReasonCode,
  type HostSpec,
  type SecretsConfig,
} from "@orrery/core";
import {
  bindAddressFeedback,
  bindAddressFeedbackCandidate,
  feedbackCandidateExecutor,
  FEEDBACK_PUBLISHABLE_VERIFY_ASSURANCE,
  FeedbackBatcher,
  FeedbackDispatcher,
  FeedbackPublication,
  FeedbackPublishingSweep,
  FeedbackRecoverySweep,
  feedbackPullRequestIneligibility,
  workflowRevision,
  type AddressFeedbackItem,
  type FeedbackPullRequestFacts,
  type FeedbackRunEvidence,
} from "@orrery/engine";
import {
  AdmissionRetryModel,
  Authorizer,
  daemonExecutionRuntime,
  feedbackSecretGrantEntry,
  feedbackSecrets,
  issueTriggerPrincipal,
  openAuthDirectory,
  orchestratorResolver,
  resolveTriggerPrincipal,
  triggerAdmission,
  triggerLookup,
  triggerPublicationRuns,
  triggerRecovery,
} from "@orrery/daemon";
import { GitHubCommentWriter, GitHubReadClient, feedbackCommentPort } from "@orrery/integrations/github";
import {
  EFFECT_OUTBOX_DIR,
  EffectOutbox,
  FeedbackEffectRecordSchema,
  FeedbackLaneStore,
  FileFeedbackBindingStore,
  JsonFileDocumentStore,
  JsonlDurableInbox,
  jsonlIntakeJournal,
  ProtectedIntakePayloadStore,
  StoredFeedbackBatchSchema,
  StoredFeedbackIntentSchema,
  StoredFeedbackLaneSchema,
  feedbackOutboxId,
  type FeedbackLaneWriter,
} from "@orrery/store";
import { createBareRemote, openPullRequestOnRemote, type BareRemote } from "@orrery/testing/bare-remote";
import { startFakeGitHub, type FakeGitHub } from "@orrery/testing/fake-github";
// The publisher's own git runner, which the engine keeps out of its exports; wrapped only to name kill points.
import { spawnGit } from "../../engine/src/triggers/publish/git-publisher.js";
import { bootstrap } from "../src/bootstrap.js";
import { createFeedbackIntake } from "../src/feedback-intake.js";

const ROOT = resolve(dirname(fileURLToPath(import.meta.url)), "../../..");
export const WORKSPACE_ID = "ws_feedback";
export const BINDING_ID = "fb-acceptance-0001";
export const BRANCH = "feature/login";
const SOURCE_TOKEN = "t-source";
const PUBLISH_TOKEN = "t-publish";
const LOCAL_HOST: HostSpec = { id: "local", type: "local" };

/** The daemon's secret catalog: the binding's two tokens, pinned to the fake GitHub for their purposes. */
function feedbackCatalog(githubUrl: string): SecretsConfig {
  return {
    "gh-read": {
      host: "local",
      provider: "env",
      name: "ORRERY_TEST_FEEDBACK_READ",
      destination: githubUrl,
      purpose: "feedback-source",
    },
    "gh-write": {
      host: "local",
      provider: "env",
      name: "ORRERY_TEST_FEEDBACK_WRITE",
      destination: githubUrl,
      purpose: "feedback-publisher",
    },
  };
}
/** The verify vector: passes once the agent has addressed something in `src.txt`. */
export const VERIFY = [
  process.execPath,
  "-e",
  "process.exit(require('fs').readFileSync('src.txt','utf8').includes('addressed')?0:3)",
];

/** What the tests' world is, as plain data a child process can read back. */
export interface FeedbackWorldFacts {
  root: string;
  configDir: string;
  repo: string;
  githubUrl: string;
  remoteUrl: string;
  repositoryId: number;
  prNumber: number;
  /** The enrolled reviewer, the publisher's (and source token's) account, and a stranger. */
  reviewerId: number;
  publisherId: number;
  strangerId: number;
  profileDigest: string;
}

export interface FeedbackWorld extends FeedbackWorldFacts {
  github: FakeGitHub;
  remote: BareRemote;
  close(): Promise<void>;
}

const git = (cwd: string, ...args: string[]) =>
  execFileSync("git", ["-c", "user.name=test", "-c", "user.email=test@example.invalid", ...args], {
    cwd,
    encoding: "utf8",
    stdio: ["ignore", "pipe", "pipe"],
  }).trim();

/**
 * A repository on the fake GitHub with one open pull request whose branch is on the bare remote,
 * a workspace clone of the remote, the daemon's config, and a binding in `enrolling` state with
 * its trigger principal issued (what `orrery triggers enroll` leaves). The poller baselines and
 * enables it on its first cycle.
 */
export async function createFeedbackWorld(
  options: { binding?: Partial<FeedbackBinding> } = {},
): Promise<FeedbackWorld> {
  const root = await mkdtemp(join(tmpdir(), "orrery-feedback-acceptance-"));
  const github = await startFakeGitHub();
  const remote = await createBareRemote({ files: { "src.txt": "helper()\n" } });
  // Every update of the remote's refs is logged, so a test can count pushes, never infer them.
  execFileSync("git", ["config", "core.logAllRefUpdates", "always"], { cwd: remote.dir, env: remote.env });
  const owner = github.addUser("octo");
  const reviewer = github.addUser("cal");
  const stranger = github.addUser("mallory");
  const repositoryId = github.addRepository("octo", "widgets").id;
  github.addToken(SOURCE_TOKEN, owner.id, { write: false });
  github.addToken(PUBLISH_TOKEN, owner.id);
  const pr = await openPullRequestOnRemote(github, remote, repositoryId, {
    branch: BRANCH,
    files: { "README.md": "login\n" },
  });

  const repo = join(root, "repo");
  git(root, "clone", "-q", remote.url, repo);
  const configDir = join(root, "daemon");
  await mkdir(join(configDir, "workflows"), { recursive: true });
  await cp(join(ROOT, "workflows/address-feedback.yaml"), join(configDir, "workflows/address-feedback.yaml"));
  await cp(join(ROOT, "templates/feedback"), join(configDir, "templates/feedback"), { recursive: true });

  const profileDigest = `sha256:${"d".repeat(64)}`;
  const auth = openAuthDirectory(join(configDir, "auth"));
  // As `orrery triggers enroll` issues it: with the token grant for the binding's two secrets.
  const catalog = feedbackCatalog(github.url);
  const principal = await issueTriggerPrincipal(
    auth.credentials,
    {
      bindingId: BINDING_ID,
      workflowId: "address-feedback",
      repositoryName: "octo/widgets",
      sourceSecret: "gh-read",
      publishSecret: "gh-write",
    },
    ["gh-read", "gh-write"].map((id) => feedbackSecretGrantEntry(catalog, () => LOCAL_HOST, id)),
  );
  await FileFeedbackBindingStore.forConfigDir(configDir).create(
    FeedbackBindingSchema.parse({
      v: 1,
      bindingId: BINDING_ID,
      revision: 1,
      provider: "github",
      repositoryId,
      repositoryName: "octo/widgets",
      workspaceId: WORKSPACE_ID,
      state: "enrolling",
      reviewers: [{ id: reviewer.id, login: "cal" }],
      tokenAccountId: owner.id,
      sourceSecret: "gh-read",
      publishSecret: "gh-write",
      workflowId: "address-feedback",
      agentId: "codex",
      verify: [VERIFY],
      profileDigest,
      principal,
      ...options.binding,
    }),
  );
  const facts: FeedbackWorldFacts = {
    root,
    configDir,
    repo,
    githubUrl: github.url,
    remoteUrl: remote.url,
    repositoryId,
    prNumber: pr.number,
    reviewerId: reviewer.id,
    publisherId: owner.id,
    strangerId: stranger.id,
    profileDigest,
  };
  await writeFile(join(root, "world.json"), JSON.stringify(facts));
  return {
    ...facts,
    github,
    remote,
    close: async () => {
      await github.close();
      await remote.close();
      await rm(root, { recursive: true, force: true });
    },
  };
}

/** The world's facts, as a child process reads them. */
export async function readFeedbackWorld(root: string): Promise<FeedbackWorldFacts> {
  return JSON.parse(await readFile(join(root, "world.json"), "utf8")) as FeedbackWorldFacts;
}

/** What the scripted agent does in the run's checkout: edit `src.txt` (`edit`), or a protected path too. */
export type ScriptedEdit = "edit" | "protected-path" | "nothing";

export interface FeedbackDaemonOptions {
  /** The fence token of this daemon's `feedback-dispatch` lease; a restart takes a higher one. */
  fence: number;
  holder?: string;
  /** Test only: mark the run's evidence input-bound, as no production path can (see the module comment). */
  inputBound?: boolean;
  agent?: ScriptedEdit;
  /** The profile digest as the daemon would compute it now (a changed one suspends the binding). */
  profileDigest?: () => string;
  /** Added to the real time for the batcher's debounce, so a test seals without sleeping. */
  skewMs?: number;
  /** Called at named points, so a child process can die exactly there. */
  at?: (point: string) => void;
}

export type FeedbackDaemon = Awaited<ReturnType<typeof openFeedbackDaemon>>;

/** One daemon over the world's store, composed from the production components. */
export async function openFeedbackDaemon(world: FeedbackWorldFacts, options: FeedbackDaemonOptions) {
  const at = options.at ?? (() => {});
  const holder = options.holder ?? `daemon-${options.fence}`;
  const { configDir, repositoryId } = world;
  const config = parseOrreryConfig({
    storeDir: "store",
    secrets: feedbackCatalog(world.githubUrl),
    workflows: ["workflows/*.yaml"],
    templates: ["templates/feedback/*.md"],
    agents: [{ id: "codex", command: "unused", roles: ["builder"] }],
    workspace: {
      provider: "git-worktree",
      repo: world.repo,
      worktreeRoot: join(world.root, "trees"),
      isolateRoots: true,
      allowedRefs: ["refs/heads/main"],
    },
  });
  const app = await bootstrap({ configDir, config, logger: silentLogger });
  const storeDir = join(configDir, "store");
  const auth = openAuthDirectory(join(configDir, "auth"));
  const bindings = FileFeedbackBindingStore.forConfigDir(configDir);
  const runtime = daemonExecutionRuntime({
    instanceId: holder,
    workspaceId: WORKSPACE_ID,
    orchestrator: app.orchestrator,
    credentials: auth.credentials,
    ownership: auth.ownership,
  });
  app.orchestrator.liveInput = runtime;
  app.orchestrator.runtimeActivity = runtime.activity;
  app.orchestrator.admissionExecution = { authorize: (policy) => runtime.authorizeAdmissionExecution(policy) };
  const executions = new Set<Promise<unknown>>();
  const failedExecutions: string[] = [];
  const admissions = new AdmissionRetryModel({
    runtimeActivity: runtime.activity,
    claims: app.retryClaims!,
    direct: app.directAdmissions!,
    requests: app.program.submissions!,
    orchestrator: app.orchestrator,
    checkResumeAuthority: async (id, authority) => runtime.checkResumeAuthority(id, authority),
    execute: (id, authority) => {
      const run = runtime.withResumeAuthority(id, authority, () => app.orchestrator.run(id)).then(() => undefined);
      executions.add(run);
      void run.finally(() => executions.delete(run)).catch(() => {});
      return run;
    },
    // A run whose execution could not be attached or failed to start: a test asserts there is none.
    executionFailed: (id) => void failedExecutions.push(id),
  });
  const authorizer = new Authorizer({ ownership: auth.ownership, resolver: orchestratorResolver(app.orchestrator) });

  // Stores, all under the daemon's directory.
  const journal = jsonlIntakeJournal(storeDir);
  const payloads = new ProtectedIntakePayloadStore(storeDir);
  // The named points of the write order: payload, journal record, checkpoint.
  const observedJournal: typeof journal = Object.create(journal) as typeof journal;
  observedJournal.observe = async (...args) => {
    const written = await journal.observe(...args);
    if (written.fresh && written.event.state === "accepted") at("after-record");
    return written;
  };
  observedJournal.writeCheckpoint = async (...args) => {
    const written = await journal.writeCheckpoint(...args);
    at("after-checkpoint");
    return written;
  };
  const observedPayloads: typeof payloads = Object.create(payloads) as typeof payloads;
  observedPayloads.put = async (...args) => {
    const written = await payloads.put(...args);
    at("after-payload");
    return written;
  };
  const lanes = new FeedbackLaneStore(
    new JsonFileDocumentStore(join(storeDir, "feedback/lanes.json"), StoredFeedbackLaneSchema),
    new JsonFileDocumentStore(join(storeDir, "feedback/batches.json"), StoredFeedbackBatchSchema),
    new JsonFileDocumentStore(join(storeDir, "feedback/intents.json"), StoredFeedbackIntentSchema),
  );
  const putBatch = lanes.putBatch.bind(lanes);
  lanes.putBatch = async (...args) => {
    const sealed = await putBatch(...args);
    at("after-batch");
    return sealed;
  };
  const putIntent = lanes.putIntent.bind(lanes);
  lanes.putIntent = async (...args) => {
    const stored = await putIntent(...args);
    at("after-intent");
    return stored;
  };
  const outbox = new EffectOutbox(new JsonlDurableInbox(join(storeDir, EFFECT_OUTBOX_DIR), FeedbackEffectRecordSchema));
  const recordIntent = outbox.recordIntent.bind(outbox);
  outbox.recordIntent = async (...args) => {
    const recorded = await recordIntent(...args);
    at(`after-${args[1].kind}-intent`);
    return recorded;
  };
  const recordOutcome = outbox.recordOutcome.bind(outbox);
  outbox.recordOutcome = async (...args) => {
    const recorded = await recordOutcome(...args);
    at(`after-${args[1].kind}-outcome`);
    return recorded;
  };
  const outboxId = feedbackOutboxId(repositoryId);

  // The writer every lane write goes through: this daemon's lease, checked at each write.
  const leases = app.orchestrator.stores.leases;
  const lease = await leases.acquire({ resource: "feedback-dispatch", holder, ttlMs: 60_000 });
  const leased = lease.holder === holder;
  const writer: FeedbackLaneWriter = { fence: options.fence, guard: (write) => leases.withOwnership(lease, write) };

  let skew = options.skewMs ?? 0;
  const clock: Clock = { now: () => Date.now() + skew, isoNow: () => new Date(Date.now() + skew).toISOString() };
  const profileDigest = options.profileDigest ?? (() => world.profileDigest);
  const profileCurrent = async (binding: FeedbackBinding) => binding.profileDigest === profileDigest();
  const suspend = async (binding: FeedbackBinding, reason: FeedbackReasonCode) => {
    await bindings.update(binding.bindingId, binding.revision, (b) => ({ ...b, state: "suspended", reason }));
  };
  const reader = (token: string) =>
    new GitHubReadClient({ baseUrl: world.githubUrl, token: async () => token, scope: { repositoryId } });
  const facts = async (prNumber: number): Promise<FeedbackPullRequestFacts> => {
    const read = reader(SOURCE_TOKEN);
    const [pr, repository] = await Promise.all([
      read.pullRequest(repositoryId, prNumber),
      read.repository(repositoryId),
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
  const events = async (): Promise<FeedbackEvent[]> => (await journal.events(repositoryId)).map((entry) => entry.event);
  const eventsOf = async (batch: FeedbackBatch) => {
    const byId = new Map((await events()).map((event) => [event.eventId, event]));
    return batch.events.map((e) => byId.get(e.eventId)!);
  };

  // Intake: the poller `serve` starts, its source secret read for the trigger principal.
  const intake = createFeedbackIntake({
    configDir,
    storeDir,
    workspaceId: WORKSPACE_ID,
    config: () => app.config,
    credentials: auth.credentials,
    leases,
    holder,
    logger: silentLogger,
    enabled: () => true,
    now: () => clock.now(),
    journal: observedJournal,
    payloads: observedPayloads,
    store: bindings,
    baseUrl: world.githubUrl,
    // The production token service: the catalog and the trigger principal's grant, checked at
    // every read. Only the value comes from here rather than the daemon's environment.
    secrets: feedbackSecrets({
      secrets: () => app.config.secrets,
      host: (id) => app.config.hosts.find((h) => h.id === id),
      principals: (id) => auth.credentials.currentForPrincipal(id),
      read: async (id) => ({ "gh-read": SOURCE_TOKEN, "gh-write": PUBLISH_TOKEN })[id] ?? "",
      enabled: () => true,
    }),
  })!;

  const batcher = new FeedbackBatcher({
    lanes,
    // The batcher's cursor moves through the poller, under its tenure and journal fence: a daemon
    // that does not poll the source moves nothing.
    intake: {
      pending: (id, consumer) => journal.pending(id, consumer),
      advance: (id, consumer, seq) => intake.advanceCursor(id, consumer, seq),
    },
    bindings,
    clock,
    writer,
    profileCurrent,
    suspend,
    revalidate: async (binding, key, pending) => {
      const pr = await facts(key.prNumber);
      const reason = feedbackPullRequestIneligibility(binding, pr);
      if (reason) return { eligible: false, reason };
      const reviews = await reader(SOURCE_TOKEN).reviews(repositoryId, key.prNumber);
      const live = new Set(reviews.items.filter((r) => r.state !== "DISMISSED").map((r) => r.id));
      const all = await events();
      const current = new Map<string, FeedbackEvent>();
      for (const id of pending) {
        const event = all.find((e) => e.eventId === id);
        if (!event || event.state !== "accepted") continue;
        if (event.kind === "review" && !live.has(event.nativeId)) continue;
        current.set(`${event.kind}:${event.nativeId}`, event);
      }
      const head = (await reader(SOURCE_TOKEN).pullRequest(repositoryId, key.prNumber)).head.sha;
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
  });

  const admissionOptions = {
    workspaceId: WORKSPACE_ID,
    credentials: auth.credentials,
    bindings,
    authorizer,
    admissions,
  };
  const admit = triggerAdmission(admissionOptions);
  const dispatcher = new FeedbackDispatcher({
    lanes,
    clock,
    writer,
    bindings,
    profileCurrent,
    suspend,
    pullRequest: async (binding, key) => {
      const pr = await facts(key.prNumber);
      const reason = feedbackPullRequestIneligibility(binding, pr);
      if (reason) return { eligible: false, reason };
      const head = (await reader(SOURCE_TOKEN).pullRequest(repositoryId, key.prNumber)).head.sha;
      return { eligible: true, headSha: head, headBranch: pr.headBranch };
    },
    principalCurrent: async (binding) => resolveTriggerPrincipal(auth.credentials, binding).ok,
    workflowRevision: async (binding) => {
      const definition = app.orchestrator.workflows.list().find((w) => w.id === binding.workflowId);
      return definition ? workflowRevision(definition) : undefined;
    },
    lookup: triggerLookup(admissionOptions),
    admit: async (binding, intent, boundary) => {
      at("before-admission");
      const answer = await admit(binding, intent, boundary);
      at("after-admission");
      return answer;
    },
  });
  const recovery = new FeedbackRecoverySweep({
    lanes,
    clock,
    writer,
    binding: async (key) => {
      const binding = await bindings.get(BINDING_ID);
      return binding?.repositoryId === key.repositoryId && binding.workspaceId === key.workspaceId
        ? binding
        : undefined;
    },
    ...triggerRecovery({
      ...admissionOptions,
      orchestrator: app.orchestrator,
    }),
  });

  // The run's trusted nodes read the sealed batch and its protected payloads.
  const source = {
    triggerBinding: async (actor: { principalId: string; credentialId?: string | undefined }) => {
      const binding = await bindings.get(BINDING_ID);
      if (!binding?.principal || binding.principal.id !== actor.principalId) return undefined;
      if (binding.principal.credentialId !== actor.credentialId) return undefined;
      return resolveTriggerPrincipal(auth.credentials, binding).ok ? binding : undefined;
    },
    batch: async (bindingId: string, batchId: string) => {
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
    currentProfileDigest: async () => profileDigest(),
  };
  bindAddressFeedback(app.orchestrator.executors, source);
  bindAddressFeedbackCandidate(app.orchestrator.executors, source);
  // The candidate node, stopped where a crash would leave its commit made and pinned, not recorded.
  const candidateNode = feedbackCandidateExecutor(source);
  app.orchestrator.executors.register({
    type: candidateNode.type,
    execute(ctx) {
      const seen = Object.create(ctx) as typeof ctx;
      seen.recordArtifact = (...args) => {
        at("after-candidate-commit");
        return ctx.recordArtifact(...args);
      };
      return candidateNode.execute(seen as Parameters<typeof candidateNode.execute>[0]);
    },
  });
  app.orchestrator.sessionFactory = scriptedSession(options.agent ?? "edit", at);
  // Inside admission, before any run exists: its claim bound and its material stored, then its
  // run's execution policy reserved.
  const { execution } = app.orchestrator.stores;
  const putGeneration = execution.putGeneration.bind(execution);
  execution.putGeneration = async (id, value) => {
    await putGeneration(id, value);
    if (id.startsWith("direct-material-")) at("after-admission-material");
    if (id.startsWith("admission-execution-intent:")) at("after-policy-reserved");
  };
  const stepAt = app.orchestrator.stores.events.append.bind(app.orchestrator.stores.events);
  app.orchestrator.stores.events.append = async (event) => {
    const appended = await stepAt(event);
    if (event.type === "run.created") at("after-run-created");
    return appended;
  };

  // Publication, with the run's evidence as the daemon reads it.
  const runs = triggerPublicationRuns(app.orchestrator);
  const objectsDir = join(world.repo, ".git", "objects");
  const commentPort = feedbackCommentPort(
    reader(PUBLISH_TOKEN),
    new GitHubCommentWriter({ baseUrl: world.githubUrl, token: async () => PUBLISH_TOKEN, scope: { repositoryId } }),
  );
  const publication = new FeedbackPublication({
    outbox,
    outboxId,
    clock,
    effectKey: Buffer.alloc(32, 7),
    scratchRoot: join(world.root, "scratch"),
    comments: {
      ...commentPort,
      create: async (target, body) => {
        const created = await commentPort.create(target, body);
        at("after-comment");
        return created;
      },
    },
    git: async (call) => {
      if (call.args[0] === "push") at("before-push");
      const result = await spawnGit(call);
      if (call.args[0] === "push") at("after-push");
      return result;
    },
    source: {
      binding: (id) => bindings.get(id),
      profileDigest: async () => profileDigest(),
      evidence: async (runId, batch) => {
        const evidence = await runs.evidence(runId, batch);
        return options.inputBound && evidence ? inputBound(evidence) : evidence;
      },
      pullRequest: async (_repositoryId, prNumber) => facts(prNumber),
      reviewers: async (batch) => {
        const seen = new Map<number, string>();
        for (const event of await eventsOf(batch)) seen.set(event.actor.id, event.actor.login);
        return [...seen].map(([id, login]) => ({ id, login }));
      },
      secretValues: async () => [SOURCE_TOKEN, PUBLISH_TOKEN],
      publisherToken: async () => undefined,
      publisherAccountId: async () => (await reader(PUBLISH_TOKEN).authenticatedUser()).id,
      pushTarget: async () => ({ remoteUrl: world.remoteUrl, objectsDir }),
    },
  });
  const publishing = new FeedbackPublishingSweep({
    lanes,
    clock,
    writer,
    publication,
    runEnd: (intent) => runs.runEnd(intent),
  });

  /**
   * Wait until this daemon has nothing in flight: no admission still attaching a run's execution
   * (it does so on a later tick, under the runtime's `dispatch` activity) and no run executing.
   * A run that is never attached, or whose process died, stays as it is, for the recovery sweep
   * to find.
   */
  const busy = () =>
    executions.size > 0 ||
    runtime.activity.snapshot().active.some((reason) => reason === "dispatch" || reason === "execution");
  const settleRuns = async () => {
    const deadline = Date.now() + 60_000;
    let quiet = 0;
    while (Date.now() < deadline && quiet < 3) {
      await new Promise((r) => setTimeout(r, 20));
      if (!busy()) quiet++;
      else {
        quiet = 0;
        await Promise.allSettled([...executions]);
      }
    }
  };

  const binding = async () => (await bindings.get(BINDING_ID))!;
  /** Every sealed batch in the store, read from the batch documents (readers only). */
  const batches = async () =>
    (await new JsonFileDocumentStore(join(storeDir, "feedback/batches.json"), StoredFeedbackBatchSchema).list()).map(
      (stored) => stored.batch,
    );
  const key = (prNumber = world.prNumber): FeedbackLaneKey => ({ workspaceId: WORKSPACE_ID, repositoryId, prNumber });

  return {
    app,
    auth,
    bindings,
    journal,
    lanes,
    outbox,
    outboxId,
    leased,
    writer,
    failedExecutions,
    intake,
    batcher,
    dispatcher,
    recovery,
    publishing,
    binding,
    batches,
    key,
    events,
    /** Move the batcher's clock on, as time passing would. */
    advance: (ms: number) => {
      skew += ms;
    },
    settleRuns,
    /**
     * One daemon cycle, every stage once in order: intake, sealing (after the debounce), dispatch,
     * the run, the recovery sweep (run ended: publishing), and publication.
     */
    async cycle() {
      const tick = await intake.tick();
      if ((await binding()).state === "enabled") await batcher.intake(await binding());
      // Past the debounce, and past the poller's next scan of the source.
      skew += 120_000;
      const sealed = (await binding()).state === "enabled" ? await batcher.pass(await binding()) : [];
      const dispatched = (await binding()).state === "enabled" ? await dispatcher.pass(await binding()) : [];
      await settleRuns();
      const recovered = await recovery.sweep();
      const published = await publishing.sweep();
      return { tick, sealed, dispatched, recovered, published };
    },
    /** The runs of the `address-feedback` workflow in the store. */
    async runs() {
      return (await app.orchestrator.listRunSummaries()).filter((run) => run.workflowId === "address-feedback");
    },
    async close() {
      await intake.close();
      await settleRuns();
      await admissions.close();
      runtime.close();
      await leases.release(lease).catch(() => {});
    },
  };
}

/** The evidence with its receipts and candidate marked input-bound: test only (see the module comment). */
function inputBound(evidence: FeedbackRunEvidence): FeedbackRunEvidence {
  return {
    ...evidence,
    inputsBound: true,
    verify: evidence.verify.map((v) => ({ ...v, assurance: FEEDBACK_PUBLISHABLE_VERIFY_ASSURANCE })),
  };
}

/**
 * The scripted agent, as a session in process: the stand-in for the Codex app-server driver's
 * `command/exec` runs a command only on the step's own per-run grant (as the real driver does,
 * with no allow rule), and its turn edits the checkout and answers every item of the batch.
 */
function scriptedSession(edit: ScriptedEdit, at: (point: string) => void) {
  return async (opened: { agent: { id: string }; cwd: string }): Promise<AgentSession> => ({
    id: `session-${Math.random().toString(36).slice(2)}`,
    agentId: opened.agent.id,
    hostId: "local",
    cwd: opened.cwd,
    acpSessionId: "scripted",
    configOptions: [],
    setConfigOption: async () => [],
    closed: new Promise(() => {}),
    terminated: Promise.resolve(),
    onUpdate: () => () => {},
    close: async () => {},
    cancel: async () => {},
    runCommand: async (argv, commandOptions) => {
      const grant = commandOptions?.trustedStep;
      if (
        !grant ||
        grant.runId !== commandOptions?.turn?.runId ||
        grant.argv.length !== argv.length ||
        grant.argv.some((word, i) => word !== argv[i]) ||
        !(await grant.confirm().catch(() => false))
      )
        return { outcome: "denied", decision: "trusted-step:refused", durationMs: 1 };
      try {
        const stdout = execFileSync(argv[0]!, argv.slice(1), { cwd: opened.cwd, encoding: "utf8" });
        return { outcome: "ran", exitCode: 0, stdout, stderr: "", durationMs: 1 };
      } catch (error) {
        return {
          outcome: "ran",
          exitCode: (error as { status?: number }).status ?? 1,
          stdout: "",
          stderr: "",
          durationMs: 1,
        };
      }
    },
    prompt: async (input) => {
      const prompt = input as string;
      const ids = [...prompt.matchAll(/^###\s+(\S+)\s+·/gm)].map((m) => m[1]!);
      if (edit !== "nothing") {
        const src = join(opened.cwd, "src.txt");
        await writeFile(src, `${await readFile(src, "utf8")}// addressed ${ids.join(" ")}\n`);
      }
      if (edit === "protected-path") {
        await mkdir(join(opened.cwd, ".github/workflows"), { recursive: true });
        await writeFile(join(opened.cwd, ".github/workflows/ci.yml"), "on: push\n");
      }
      const path = parseDeliverablesBlock(prompt)[0]!.path;
      await mkdir(dirname(path), { recursive: true });
      const items = ids.map((id) => ({ id, status: "addressed", note: "Done." }));
      await writeFile(path, `---\n${JSON.stringify({ items })}\n---\nDone.\n`);
      at("after-agent");
      return { stopReason: "end_turn", durationMs: 1 };
    },
  });
}
