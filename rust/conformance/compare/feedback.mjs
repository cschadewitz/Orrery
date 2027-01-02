/**
 * Feedback triggers' records for the scenarios `triggers`, `triggers-control` and `triggers-pages`, written into
 * a workspace by the TypeScript stores themselves:
 *
 *   node rust/conformance/compare/feedback.mjs states <workspace>          one of everything
 *   node rust/conformance/compare/feedback.mjs runs <workspace> <json>     lanes for runs a daemon started
 *   node rust/conformance/compare/feedback.mjs last <workspace> <number>   the last lane a sweep comes to
 *   node rust/conformance/compare/feedback.mjs due <workspace>             every lane's events are due
 *   node rust/conformance/compare/feedback.mjs admits <workspace>          bindings whose principals can sign in,
 *                                                                          and a lane that asks for a person
 *   node rust/conformance/compare/feedback.mjs held <workspace> <json>     lanes for runs those started
 *   node rust/conformance/compare/feedback.mjs pages <workspace>           more than one answer holds
 *
 * It is a program of its own because `prepare` cannot wait for the stores, and because it stops the clock:
 * every time it writes is the same on each run.
 *
 * No daemon may ask GitHub for anything here. A binding that is read has no principal, or one whose secret
 * names a variable that no daemon is given, and a token is read before its request is sent.
 */
import { readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { logsOf } from "./stores.mjs";

const START = Date.parse("2026-12-10T12:00:00.000Z");
let ticks = 0;
const RealDate = Date;
globalThis.Date = class extends RealDate {
  constructor(...args) {
    super(...(args.length > 0 ? args : [Date.now()]));
  }
  static now() {
    return START + ticks++ * 1000;
  }
};

const dist = (name, file = "index") => import(new URL(`../../../packages/${name}/dist/${file}.js`, import.meta.url));

const hex = (digit, length) => digit.repeat(length);
const digest = (digit) => `sha256:${hex(digit, 64)}`;
const HEAD = hex("a", 40);
const CANDIDATE = hex("b", 40);
const AT = "2026-12-11T08:00:00.000Z";
const WRITER = { fence: 1 };
const REVIEWER = { id: 5001, login: "cal", type: "user" };
const STRANGER = { id: 5002, login: "mallory", type: "other" };
export const SECRETS = { source: "gh-read", publish: "gh-write" };

/** The stores of `workspace` and what is written in all three jobs. */
async function open(workspace) {
  const [core, store, pipeline, daemon, engine] = await Promise.all([
    dist("core"),
    dist("store"),
    dist("cli", "feedback-pipeline"),
    dist("daemon"),
    dist("engine"),
  ]);
  const storeDir = join(workspace, ".orrery");
  const workspaceId = await store.workspaceIdentity(storeDir);
  const bindings = store.FileFeedbackBindingStore.forConfigDir(workspace);
  const lanes = pipeline.feedbackLaneStore(storeDir);
  const outbox = new store.EffectOutbox(pipeline.feedbackOutboxInbox(storeDir));
  const journal = store.jsonlIntakeJournal(storeDir);
  const payloads = new store.ProtectedIntakePayloadStore(storeDir);

  const bind = (bindingId, repositoryId, more = {}) =>
    bindings.create(
      core.FeedbackBindingSchema.parse({
        v: 1,
        bindingId,
        revision: 1,
        provider: "github",
        repositoryId,
        repositoryName: `octo/repo-${repositoryId}`,
        workspaceId,
        state: "disabled",
        reviewers: [{ id: REVIEWER.id, login: REVIEWER.login }],
        tokenAccountId: 5999,
        sourceSecret: SECRETS.source,
        publishSecret: SECRETS.publish,
        workflowId: "address-feedback",
        agentId: "codex",
        verify: [["true"]],
        profileDigest: digest("d"),
        ...(more.state !== "enrolling" && { baseline: { maxPrNumber: 3, completedAt: AT } }),
        ...more,
      }),
    );

  const seal = async (lane, bindingId, sequence, events, bindingRevision = 1) => {
    const content = {
      lane,
      sequence,
      headSha: HEAD,
      bindingId,
      bindingRevision,
      profileDigest: digest("d"),
      ruleVersion: engine.FEEDBACK_ROUTER_RULE_VERSION,
      events,
    };
    return lanes.putBatch({ v: 1, batchId: store.feedbackBatchId(content), ...content, sealedAt: AT }, WRITER);
  };
  const event = (repositoryId, prNumber, sequence, n = 0, wide = false) => ({
    eventId: `iev_${repositoryId}_${prNumber}_${sequence}_${n}${wide ? "é".repeat(170) : ""}`,
    kind: "review",
    nativeId: repositoryId * 1_000_000 + prNumber * 10_000 + sequence * 1_000 + n,
    contentDigest: digest("e"),
  });

  /**
   * One lane and what hangs on it. `batches`: how many it sealed, the last its active one if the state has
   * one. `intent`: whether that one asked for admission, `receipt`: what it was told, `effects`: what the
   * outbox says of it.
   */
  const lane = async (bindingId, repositoryId, prNumber, state, more = {}) => {
    const key = { workspaceId, repositoryId, prNumber };
    const active = ["sealed", "dispatched", "running", "publishing", "uncertain"].includes(state);
    const sealed = more.batches ?? (active || more.intent ? 1 : 0);
    const pending = more.pending ?? (state === "accumulating" ? 2 : 0);
    let last;
    for (let sequence = 1; sequence <= sealed; sequence++)
      last = await seal(
        key,
        bindingId,
        sequence,
        Array.from({ length: more.events ?? sequence }, (_, n) =>
          event(repositoryId, prNumber, sequence, n, more.wide),
        ),
        more.bindingRevision,
      );
    if (more.intent ?? (active && state !== "sealed")) {
      await lanes.putIntent(
        {
          v: 1,
          batchId: last.batchId,
          lane: key,
          idempotencyKey: engine.feedbackIdempotencyKey(last.batchId),
          principalId: more.principalId ?? daemon.triggerPrincipalName(bindingId),
          command: {
            workflowId: "address-feedback",
            expectedWorkflowRevision: "revision-1",
            gitRef: "refs/heads/feature/login",
            expectedGitRefObject: HEAD,
            vars: { batchId: last.batchId, repositoryId, prNumber },
          },
          createdAt: AT,
        },
        WRITER,
      );
      if (more.receipt) await lanes.recordReceipt(last.batchId, more.receipt, WRITER);
    }
    const outboxId = store.feedbackOutboxId(repositoryId);
    for (const [kind, outcome, id] of more.effects ?? []) {
      const effectId = id ?? engine.feedbackEffectIds(last.batchId)[kind];
      const base = { v: 1, effectId, batchId: last.batchId, runId: more.receipt?.runId ?? "run_none", lane: key };
      const push = { ref: "refs/heads/feature/login", expectedHead: HEAD, candidate: CANDIDATE };
      const intent = { ...base, createdAt: AT, kind, ...(kind === "push" ? push : { bodyDigest: digest("9") }) };
      await outbox.recordIntent(outboxId, intent);
      for (const one of outcome ?? []) await outbox.recordOutcome(outboxId, { v: 1, effectId, kind, at: AT, ...one });
    }
    const reason = more.reason;
    return lanes.write(
      {
        v: 1,
        key,
        generation: 0,
        fence: more.fence ?? WRITER.fence,
        state,
        ...(reason && { reason }),
        ...(active && { activeBatchId: last.batchId }),
        lastSequence: sealed,
        pending: Array.from({ length: pending }, (_, n) => event(repositoryId, prNumber, sealed + 1, n).eventId),
        ...(pending > 0 && { pendingFirstAt: more.pendingAt ?? AT, pendingLastAt: more.pendingAt ?? AT }),
        rounds: more.rounds ?? Math.min(sealed, 3),
        quota: more.quota ?? { day: "2026-12-11", batches: sealed },
        updatedAt: AT,
      },
      null,
      { fence: more.fence ?? WRITER.fence },
    );
  };

  /** Write one observation as the poller does: its text first, then the journal's record of it. */
  const observe = async (bindingId, repositoryId, payload, more = {}) => {
    const put = await payloads.put(repositoryId, payload);
    return journal.observe({
      v: 1,
      source: { provider: "github", bindingId, repositoryId },
      subject: { prNumber: 4, prNodeId: "PR_node_4" },
      kind: payload.kind,
      nativeId: payload.nativeId,
      ...(payload.kind === "review" && { reviewState: payload.state }),
      ...(payload.kind === "review_comment" && { reviewId: payload.reviewId }),
      actor: REVIEWER,
      headSha: HEAD,
      contentDigest: put.contentDigest,
      ...(more.state !== "suppressed" && { payloadRef: put.payloadRef }),
      state: "accepted",
      ...more,
    });
  };
  return { core, store, daemon, engine, workspaceId, bindings, bind, lane, lanes, journal, observe, workspace };
}

/**
 * The credential enrollment issues for a binding, with its grant for the two tokens. `keep` is given the token,
 * which enrollment drops.
 */
async function principal(
  { core, daemon, workspace },
  bindingId,
  repositoryId,
  { workflowId = "address-feedback", keep = () => {} } = {},
) {
  const secret = (name, purpose) => ({
    host: "local",
    provider: "env",
    name,
    destination: "https://api.github.com",
    purpose,
  });
  const catalog = {
    [SECRETS.source]: secret("ORRERY_COMPARE_GH_READ", "feedback-source"),
    [SECRETS.publish]: secret("ORRERY_COMPARE_GH_WRITE", "feedback-publisher"),
  };
  const host = () => core.HostSpecSchema.parse({ id: "local", type: "local" });
  const { credentials } = daemon.openAuthDirectory(join(workspace, "auth"));
  const issue = async (options) => {
    const issued = await credentials.issue(options);
    keep(issued.token);
    return issued;
  };
  return daemon.issueTriggerPrincipal(
    { issue },
    {
      bindingId,
      workflowId,
      repositoryName: `octo/repo-${repositoryId}`,
      sourceSecret: SECRETS.source,
      publishSecret: SECRETS.publish,
    },
    Object.values(SECRETS).map((id) => daemon.feedbackSecretGrantEntry(catalog, host, id)),
  );
}

/** Who else asks, as `orrery auth issue` would make them. The first three may read triggers. */
const CALLERS = {
  "second-owner": { preset: "owner" },
  reader: { preset: "client", permissions: ["triggers.read"], scope: { runs: "all", workflows: "*" } },
  "reader-of-runs": {
    preset: "client",
    permissions: ["triggers.read", "runs.read"],
    scope: { runs: "all", workflows: "*" },
  },
  manager: { preset: "client", permissions: ["triggers.manage"], scope: { runs: "all", workflows: "*" } },
  operator: { preset: "operator" },
  watcher: { preset: "viewer" },
  client: { preset: "client", scope: { runs: "all", workflows: "*" } },
  owned: { preset: "client", scope: { runs: "owned", workflows: "*" } },
  narrow: { preset: "client", scope: { runs: "all", workflows: ["address-feedback"] } },
};

/** The demo's runs, all completed: they stand for the runs a trigger admitted. Those of a daemon have a UUID. */
const demoRuns = (workspace) => [...logsOf(workspace).keys()].filter((id) => /^run_01[0-9A-Z]{24}$/.test(id)).sort();

/** Bindings, lanes, effects and observations in every state they can have, and callers with different rights. */
async function states(workspace) {
  const all = await open(workspace);
  const { bind, lane, journal, observe, bindings, daemon } = all;
  const { credentials } = daemon.openAuthDirectory(join(workspace, "auth"));
  const tokens = {};
  for (const [name, { preset, permissions, scope }] of Object.entries(CALLERS))
    tokens[name] = (
      await credentials.issue({
        principal: name,
        preset,
        permissions,
        scope: { ...daemon.PRESETS[preset].scope, ...scope },
      })
    ).token;
  writeFileSync(join(workspace, "..", "tokens.json"), JSON.stringify(tokens));

  const runs = demoRuns(workspace);
  const receipt = (runId, n = 1) => ({ operationId: `operation-${n}`, admissionId: `admission-${n}`, runId });

  // Read by the poller, which has no token for it. Nothing here is due, so it stays enabled.
  await bind("fb-enabled", 7001, { state: "enabled", optOutLabelId: 42, protectedPaths: ["infra/**"] });
  await lane("fb-enabled", 7001, 1, "idle");
  await lane("fb-enabled", 7001, 2, "held", { reason: "round-limit", batches: 3 });
  await lane("fb-enabled", 7001, 3, "accumulating", { pendingAt: "2099-01-01T00:00:00.000Z" });
  // Where the journal's new observations go: a hold that no sweep lifts, so they stay.
  await lane("fb-enabled", 7001, 4, "held", { reason: "no-candidate" });
  await bind("fb-enrolling", 7002, { state: "enrolling", limits: { runsPerRepository: 9, rounds: 1 } });

  // A person turned it off with work under way: the sweeps settle what they can without asking anyone.
  const disabled = "fb-disabled";
  const on = (prNumber, state, more) => lane(disabled, 7003, prNumber, state, more);
  await bind(disabled, 7003, { principal: await principal(all, disabled, 7003), prepare: ["echo", "a b", ""] });
  await on(1, "idle", { batches: 1, intent: true, receipt: receipt(runs[1]), effects: [["push"]] });
  await on(2, "accumulating");
  await on(3, "sealed");
  await on(4, "dispatched");
  await on(5, "running", { receipt: receipt(runs[0]) });
  await on(6, "publishing", { receipt: receipt(runs[1]), effects: [["push"]] });
  await on(7, "held", {
    reason: "verify-provisional",
    intent: true,
    batches: 7,
    receipt: receipt(runs[2]),
    effects: [
      ["push", [{ outcome: "held", reason: "verify-provisional" }]],
      ["comment", [{ outcome: "success", commentId: 31 }]],
    ],
  });
  await on(8, "uncertain", { reason: "admission-uncertain", receipt: { operationId: "operation-8" } });
  await on(9, "publishing", {
    receipt: receipt(runs[1], 9),
    pending: 1,
    effects: [
      [
        "push",
        [
          { outcome: "uncertain", reason: "effect-uncertain" },
          { outcome: "success", remoteHead: CANDIDATE },
        ],
      ],
      ["comment", [{ outcome: "failed", reason: "provider-refused" }]],
    ],
  });
  await on(10, "publishing", {
    receipt: receipt(runs[1], 10),
    effects: [["push", [{ outcome: "failed", reason: "provider-refused" }]]],
  });
  await on(11, "publishing", {
    receipt: receipt(runs[1], 11),
    effects: [["push", [{ outcome: "failed", reason: "head-moved", remoteHead: hex("c", 40) }]]],
  });
  await on(12, "publishing", {
    receipt: receipt(runs[1], 12),
    effects: [["push", [{ outcome: "uncertain", reason: "effect-uncertain" }]], ["comment"]],
  });
  await on(13, "running", { receipt: { operationId: "operation-13" } });
  await on(14, "running", { receipt: receipt("run_none", 14) });
  await on(15, "running", { receipt: receipt(runs[3], 15), fence: 9 });
  await on(16, "publishing", { intent: false });
  await on(17, "dispatched", { principalId: "feedback-trigger.someone-else" });
  await on(18, "held", {
    reason: "daily-batch-limit",
    quota: { day: new RealDate().toISOString().slice(0, 10), batches: 6 },
  });

  await bind("fb-suspended", 7004, { state: "suspended", reason: "repository-mismatch" });
  await lane("fb-suspended", 7004, 1, "accumulating");
  await bind("fb-profile", 7005, {
    state: "suspended",
    reason: "profile-changed",
    principal: await principal(all, "fb-profile", 7005),
  });
  await lane("fb-profile", 7005, 1, "accumulating");
  // Enabled with work that is due, under a profile that is not the workspace's: suspended at once.
  await bind("fb-stale", 7006, { state: "enabled" });
  await lane("fb-stale", 7006, 1, "accumulating");
  // Enabled with a sealed batch and no principal to admit it as: suspended too, for another reason.
  await bind("fb-unnamed", 7007, { state: "enabled" });
  await lane("fb-unnamed", 7007, 1, "sealed");
  // Another workspace's, in the same file: nobody here is told of it.
  await bind("fb-elsewhere", 7001, { state: "enabled", workspaceId: "ws_elsewhere" });
  // Two ids that sort one way by their UTF-16 units and the other by their code points.
  await bind("fb-\u{ff61}", 7008, { state: "disabled" });
  await bind("fb-\u{1f600}", 7009, { state: "disabled", repositoryName: "octo/\u{1f600}" });
  // A lane that no binding of this workspace names.
  await lane("fb-gone", 7010, 1, "running", { receipt: receipt(runs[4] ?? runs[0], 20) });

  const review = (nativeId, body, state = "CHANGES_REQUESTED") => ({ kind: "review", nativeId, state, body });
  const comment = (nativeId, body) => ({
    kind: "review_comment",
    nativeId,
    reviewId: 101,
    path: "src/é.txt",
    line: 7,
    body,
  });
  for (const [bindingId, repositoryId] of [
    [disabled, 7003],
    ["fb-enabled", 7001],
  ]) {
    const seen = (payload, more) => observe(bindingId, repositoryId, payload, more);
    await seen(review(100, "Before anyone enrolled."), { state: "baseline" });
    await journal.writeBaseline({ repositoryId, bindingId, maxPrNumber: 3, prNumbers: [1, 2], completedAt: AT });
    await seen(review(101, "Please rename it.\n\n> “quoted”"));
    await seen(comment(102, "Here."));
    await seen(comment(102, "Here, I mean."));
    await seen(review(103, "Who are you?", "COMMENTED"), {
      state: "suppressed",
      reason: "actor-not-enrolled",
      actor: STRANGER,
    });
    await seen(review(104, "Never mind.", "COMMENTED"));
    const gone = { repositoryId, bindingId, kind: "review", nativeId: 104, reason: "review-dismissed" };
    await journal.tombstone(gone);
    await seen(review(105, "Good.", "APPROVED"), { state: "suppressed", reason: "review-state-unsupported" });
    await journal.writeCheckpoint({ repositoryId, bindingId, completedAt: AT, prs: [{ number: 4, headSha: HEAD }] }, 0);
  }
  if ((await bindings.list()).length !== 10) throw new Error("not every binding was written");
}

/** Lanes for the runs that a daemon started: `{ <prNumber>: <runId> }`. */
async function runs(workspace, json) {
  const { lane } = await open(workspace);
  for (const [prNumber, runId] of Object.entries(JSON.parse(json)))
    await lane("fb-disabled", 7003, Number(prNumber), "running", {
      receipt: { operationId: `operation-${prNumber}`, admissionId: `admission-${prNumber}`, runId },
    });
}

/**
 * A lane whose run ended with nothing to publish: the next sweep of a daemon frees it, after everything else
 * it does, because lanes are swept by the letters of their ids. Then that sweep is over.
 */
async function last(workspace, prNumber) {
  const { lane } = await open(workspace);
  const [, runId] = demoRuns(workspace);
  await lane("fb-disabled", 7003, Number(prNumber), "publishing", {
    receipt: { operationId: `operation-${prNumber}`, runId },
  });
}

/**
 * What waits in a lane is as old as everything else. A daemon that returned a batch to its lane has the events
 * wait for a minute from then on, and whether that is over at the next start is a matter of speed.
 */
async function due(workspace) {
  const { lanes, workspaceId } = await open(workspace);
  for (const lane of await lanes.list({ workspaceId, repositoryId: 7003 }))
    if (lane.pending.length > 0)
      await lanes.write(
        { ...lane, generation: lane.generation + 1, pendingFirstAt: AT, pendingLastAt: AT },
        lane.generation,
        { fence: lane.fence },
      );
}

/** Bindings of workflows that wait for a person, and who their runs are admitted as, beside the other callers. */
async function admits(workspace) {
  const all = await open(workspace);
  const file = join(workspace, "..", "tokens.json");
  const tokens = JSON.parse(readFileSync(file, "utf8"));
  for (const [bindingId, repositoryId, workflowId] of [
    ["fb-waits", 7101, "waits"],
    ["fb-nests", 7102, "nests"],
    ["fb-revoked", 7103, "waits"],
  ]) {
    const keep = (token) => (tokens[bindingId] = token);
    const issued = await principal(all, bindingId, repositoryId, { workflowId, keep });
    await all.bind(bindingId, repositoryId, { workflowId, principal: issued });
  }
  writeFileSync(file, JSON.stringify(tokens));

  // A push that an earlier sweep left open for a person. No sweep here can read it.
  const [, runId] = demoRuns(workspace);
  await all.lane("fb-disabled", 7003, 19, "publishing", {
    reason: "effect-uncertain",
    receipt: { operationId: "operation-19", admissionId: "admission-19", runId },
    effects: [["push", [{ outcome: "uncertain", reason: "effect-uncertain" }]], ["comment"]],
    pending: 1,
  });
}

/** Lanes for runs that a binding is said to hold: `[[<bindingId>, <repositoryId>, <prNumber>, <runId>, <revision>]]`. */
async function held(workspace, json) {
  const { lane } = await open(workspace);
  for (const [bindingId, repositoryId, prNumber, runId, bindingRevision] of JSON.parse(json))
    await lane(bindingId, repositoryId, prNumber, "running", {
      receipt: { operationId: `operation-${prNumber}`, admissionId: `admission-${prNumber}`, runId },
      bindingRevision,
    });
}

/** More bindings, lanes, reviewers, events and effects than one answer may hold. */
async function pages(workspace) {
  const { bind, lane, observe } = await open(workspace);
  const people = (count, length) =>
    Array.from({ length: count }, (_, i) => ({ id: 6000 + i, login: `${i}-${"審".repeat(length)}` }));
  // Each near the cap of one list, so that a page ends by its bytes long before its count.
  for (let i = 0; i < 24; i++)
    await bind(`fb-page-${String(i).padStart(2, "0")}`, 8000 + i, { reviewers: people(50, 90) });
  await bind("fb-many", 8100, {
    reviewers: people(60, 1),
    protectedBranches: Array.from({ length: 60 }, (_, i) => `release/${i}`),
  });
  await bind("fb-wide", 8101, {
    protectedBranches: Array.from({ length: 40 }, (_, i) => `release/${i}/${"é".repeat(300)}`),
  });
  for (const nativeId of [1, 2])
    await observe("fb-many", 8100, { kind: "review", nativeId, state: "COMMENTED", body: `Review ${nativeId}.` });
  const held = (prNumber, more) => lane("fb-many", 8100, prNumber, "held", { reason: "no-candidate", ...more });
  await held(1, { batches: 5, events: 60 });
  await held(2, { batches: 6, events: 50 });
  await held(3, { events: 60, wide: true, batches: 1 });
  const comments = Array.from({ length: 25 }, (_, i) => ["comment", undefined, `effect-${i}`]);
  await held(4, {
    batches: 1,
    effects: comments,
    intent: true,
    receipt: { operationId: "operation-4", admissionId: "admission-4" },
  });
  await held(5, { batches: 1, effects: comments.map(([kind, no, id]) => [kind, no, `${id}-${"é".repeat(180)}`]) });
  // Lanes with five batches of fifty events are large enough to end a page by its bytes.
  for (let prNumber = 6; prNumber <= 25; prNumber++) await held(prNumber, { batches: 5, events: 50 });
}

const [job, workspace, ...rest] = process.argv.slice(2);
if (process.argv[1] === fileURLToPath(import.meta.url))
  await { states, runs, last, due, pages, admits, held }[job](workspace, ...rest);
