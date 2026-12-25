/**
 * The feedback-triggers pipeline for the acceptance tests (#1852, C10): a fake GitHub, a bare git
 * remote and a workspace clone (`createFeedbackWorld`), and one "daemon" composed over a store
 * directory from the production components (`openFeedbackDaemon`). Nothing here decides anything a
 * component decides: each stage is the shipped code, and this file only connects them the way a
 * daemon would: `createFeedbackIntake` and `createFeedbackPipeline`, as `orrery serve` composes
 * them, plus (with `bound`) a host that binds verify inputs, which `serve` does not give yet.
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
 *   app-server driver's stand-in (`runCommand` honours only a step's per-run grant, and runs a
 *   granted command with the grant's own runner when it has one, as the real driver does).
 * - Verify inputs: with `bound`, the pipeline is given what this host offers (`verifyIsolation`:
 *   `systemFeedbackVerifyIsolation`, the production function, with the Node running the tests as
 *   the toolchain), so verify runs on bound inputs and records `input-bound` evidence itself.
 *   Without it, or where the host offers nothing, verify is provisional, as under `serve`.
 * - Publication: the pipeline's `FeedbackPublication`, with the run's evidence read by
 *   `triggerPublicationRuns` (the pipeline's default), as the daemon reads it. Nothing here marks
 *   evidence: a push leaves the `verify-provisional` hold only on the evidence the run's own steps
 *   recorded.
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
  type FeedbackBinding,
  type FeedbackEvent,
  type FeedbackLaneKey,
  type HostSpec,
  type SecretsConfig,
} from "@orrery/core";
import { feedbackCandidateExecutor, systemFeedbackVerifyIsolation, type FeedbackVerifyIsolation } from "@orrery/engine";
import {
  AdmissionRetryModel,
  Authorizer,
  daemonExecutionRuntime,
  feedbackSecretGrantEntry,
  feedbackSecrets,
  issueTriggerPrincipal,
  openAuthDirectory,
  orchestratorResolver,
  type TriggerChange,
} from "@orrery/daemon";
import {
  EffectOutbox,
  FileFeedbackBindingStore,
  JsonFileDocumentStore,
  jsonlIntakeJournal,
  ProtectedIntakePayloadStore,
  StoredFeedbackBatchSchema,
  feedbackOutboxId,
} from "@orrery/store";
import { createBareRemote, openPullRequestOnRemote, type BareRemote } from "@orrery/testing/bare-remote";
import { startFakeGitHub, type FakeGitHub } from "@orrery/testing/fake-github";
// The publisher's own git runner, which the engine keeps out of its exports; wrapped only to name kill points.
import { spawnGit } from "../../engine/src/triggers/publish/git-publisher.js";
import { bootstrap } from "../src/bootstrap.js";
import { createFeedbackIntake } from "../src/feedback-intake.js";
import { feedbackControl } from "../src/feedback-control.js";
import { feedbackReads } from "../src/feedback-reads.js";
import {
  createFeedbackPipeline,
  feedbackLaneStore,
  feedbackOutboxInbox,
  type FeedbackPipelineCycle,
} from "../src/feedback-pipeline.js";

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

/**
 * What the scripted agent does in the run's checkout: edit `src.txt` (`edit`), or a protected path
 * too. `wait` edits nothing and stays in its turn until the turn is cancelled.
 */
export type ScriptedEdit = "edit" | "protected-path" | "nothing" | "wait";

export interface FeedbackDaemonOptions {
  /**
   * The fence token of this daemon's `feedback-dispatch` lease, instead of the next one from the
   * store's durable counter (the production default); a restart takes a higher one.
   */
  fence?: number;
  holder?: string;
  /** Give the trusted nodes this host's bound verify inputs (see the module comment); it must be offered. */
  bound?: boolean;
  agent?: ScriptedEdit;
  /** The profile digest as the daemon would compute it now (a changed one suspends the binding). */
  profileDigest?: () => string;
  /** Added to the real time for the batcher's debounce, so a test seals without sleeping. */
  skewMs?: number;
  /** Whether the next comment's post gets no answer, with nothing posted: its outcome is never known. */
  loseComment?: () => boolean;
  /** Called at named points, so a child process can die exactly there. */
  at?: (point: string) => void;
  /**
   * The catalog value reader behind the secret-value gate (`readSecret` of the pipeline), in place
   * of the one the token reads use; every call is counted (`catalogReads`).
   */
  catalogValue?: (id: string) => Promise<string>;
}

export type FeedbackDaemon = Awaited<ReturnType<typeof openFeedbackDaemon>>;

/** One daemon over the world's store, composed from the production components. */
export async function openFeedbackDaemon(world: FeedbackWorldFacts, options: FeedbackDaemonOptions) {
  const at = options.at ?? (() => {});
  const holder = options.holder ?? `daemon-${options.fence ?? "next"}`;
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
  // The production lane store and outbox over the store, observed at their writes.
  const lanes = feedbackLaneStore(storeDir);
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
  const outbox = new EffectOutbox(feedbackOutboxInbox(storeDir));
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
  // Around the dispatcher's admission call.
  const admitRetry = admissions.admitRetry.bind(admissions);
  admissions.admitRetry = async (...args) => {
    at("before-admission");
    const answer = await admitRetry(...args);
    at("after-admission");
    return answer;
  };

  const leases = app.orchestrator.stores.leases;
  let skew = options.skewMs ?? 0;
  const clock: Clock = { now: () => Date.now() + skew, isoNow: () => new Date(Date.now() + skew).toISOString() };
  const profileDigest = options.profileDigest ?? (() => world.profileDigest);
  const events = async (): Promise<FeedbackEvent[]> => (await journal.events(repositoryId)).map((entry) => entry.event);
  // The production token service: the catalog and the trigger principal's grant, checked at every
  // read. Only the value comes from here rather than the daemon's environment.
  const readSecret = async (id: string) => ({ "gh-read": SOURCE_TOKEN, "gh-write": PUBLISH_TOKEN })[id] ?? "";
  let catalogReads = 0;
  const secrets = feedbackSecrets({
    secrets: () => app.config.secrets,
    host: (id) => app.config.hosts.find((h) => h.id === id),
    principals: (id) => auth.credentials.currentForPrincipal(id),
    read: readSecret,
    enabled: () => true,
  });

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
    secrets,
  })!;

  // The trigger reads `serve` answers, over the same stores, with the poller's health.
  const reads = feedbackReads({ storeDir, workspaceId: WORKSPACE_ID, bindings, journal, payloads });
  reads.attachHealth(() => intake.health());
  // Pause, resume and cancel over the same stores, as `serve` composes them.
  const control = feedbackControl({
    workspaceId: WORKSPACE_ID,
    bindings,
    credentials: auth.credentials,
    orchestrator: app.orchestrator,
    reads,
  });
  const changes: TriggerChange[] = [];
  reads.source.onChange!((change) => changes.push(change));

  // The stages after intake, as `serve` composes them (`createFeedbackPipeline`).
  const pipeline = createFeedbackPipeline({
    storeDir,
    workspaceId: WORKSPACE_ID,
    orchestrator: app.orchestrator,
    admissions,
    authorizer,
    credentials: auth.credentials,
    bindings,
    intake,
    journal,
    payloads,
    secrets,
    catalog: () => app.config,
    profileDigest: async () => profileDigest(),
    authDir: join(configDir, "auth"),
    workspaceRepo: () => world.repo,
    leases,
    holder,
    logger: silentLogger,
    enabled: () => true,
    changed: reads.changed,
    baseUrl: world.githubUrl,
    pushRemote: async () => world.remoteUrl,
    readSecret: async (id) => {
      catalogReads++;
      return (options.catalogValue ?? readSecret)(id);
    },
    clock,
    lanes,
    outbox,
    ...(options.fence !== undefined ? { fence: options.fence } : {}),
    // What binds verify inputs on this host, which `serve` does not give yet (see the module comment).
    ...(options.bound ? { verifyIsolation: await feedbackVerifyIsolation() } : {}),
    comments: (port) => ({
      ...port,
      create: async (target, body) => {
        if (options.loseComment?.()) return { status: "unknown" };
        const created = await port.create(target, body);
        at("after-comment");
        return created;
      },
    }),
    git: async (call) => {
      if (call.args[0] === "push") at("before-push");
      const result = await spawnGit(call);
      if (call.args[0] === "push") at("after-push");
      return result;
    },
  })!;
  control.attachSettle(pipeline.settleEffect);
  const leased = await pipeline.hold();

  // The candidate node, stopped where a crash would leave its commit made and pinned, not recorded.
  const candidateNode = feedbackCandidateExecutor(pipeline.nodeSource);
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
  const ran = (c: FeedbackPipelineCycle) =>
    c.status === "ran" ? c : { sealed: [], dispatched: [], recovered: [], published: [] };

  return {
    app,
    auth,
    bindings,
    journal,
    lanes,
    outbox,
    outboxId,
    leased,
    failedExecutions,
    intake,
    pipeline,
    get writer() {
      return pipeline.stages().writer;
    },
    get batcher() {
      return pipeline.stages().batcher;
    },
    get dispatcher() {
      return pipeline.stages().dispatcher;
    },
    get recovery() {
      return pipeline.stages().recovery;
    },
    get publishing() {
      return pipeline.stages().publishing;
    },
    binding,
    batches,
    key,
    events,
    /** The trigger reads over this daemon's stores, and the changes its pipeline announced. */
    reads,
    control,
    changes,
    /** How many catalog values the secret-value gate has read. */
    catalogReads: () => catalogReads,
    /** Move the batcher's clock on, as time passing would. */
    advance: (ms: number) => {
      skew += ms;
    },
    settleRuns,
    /**
     * One daemon cycle: intake, then the production pipeline's cycles (`FeedbackPipeline.cycle`)
     * around the debounce and the run. The first moves the new observations into lanes; past the
     * debounce the second seals and dispatches; once the run settled the third recovers its lane
     * to publishing and publishes it.
     */
    async cycle() {
      const tick = await intake.tick();
      const first = ran(await pipeline.cycle());
      // Past the debounce, and past the poller's next scan of the source.
      skew += 120_000;
      const second = ran(await pipeline.cycle());
      await settleRuns();
      const third = ran(await pipeline.cycle());
      // What each stage did at the point of the cycle a single pass would have reached it.
      return {
        tick,
        intake: first,
        sealed: second.sealed,
        dispatched: second.dispatched,
        recovered: third.recovered,
        published: third.published,
      };
    },
    /** The runs of the `address-feedback` workflow in the store. */
    async runs() {
      return (await app.orchestrator.listRunSummaries()).filter((run) => run.workflowId === "address-feedback");
    },
    async close() {
      await intake.close();
      await settleRuns();
      await pipeline.close();
      await admissions.close();
      runtime.close();
    },
  };
}

/** The toolchain verify commands need here: the install directory of the Node running the tests. */
export const FEEDBACK_TOOLCHAIN = dirname(dirname(process.execPath));
let offered: Promise<FeedbackVerifyIsolation | undefined> | undefined;
/** What this host offers to bind verify inputs, through the production function; undefined when nothing. */
export const feedbackVerifyOffer = () =>
  (offered ??= systemFeedbackVerifyIsolation({ toolchain: [FEEDBACK_TOOLCHAIN] }));
async function feedbackVerifyIsolation(): Promise<FeedbackVerifyIsolation> {
  const isolation = await feedbackVerifyOffer();
  if (!isolation) throw new Error("this host offers no bound verify inputs (Linux with a usable system bubblewrap)");
  return isolation;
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
      // A runner trusted code bound the command's inputs with runs it, as the real driver does.
      if (grant.run) {
        const ran = await grant.run(commandOptions?.signal ? { signal: commandOptions.signal } : {});
        return { outcome: "ran", ...ran, durationMs: 1 };
      }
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
    prompt: async (input, promptOptions) => {
      if (edit === "wait") {
        at("agent-waiting");
        const { signal } = promptOptions!;
        await new Promise<void>((resolve) => {
          if (signal!.aborted) resolve();
          else signal!.addEventListener("abort", () => resolve(), { once: true });
        });
        return { stopReason: "cancelled", durationMs: 1 };
      }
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
