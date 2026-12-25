/** Feedback triggers as a daemon finds them on its disk: bindings, lanes, batches, effects, and what was observed. */
import { join } from "node:path";
import { pathToFileURL } from "node:url";
import { everyFeature } from "../features.mjs";
import { HELLO, auditOf, credentialsOf } from "./wire-auth.mjs";
import { prepare as gated } from "./work.mjs";

export const about =
  "feedback triggers from the store: reads by right, pages, the CLI beside the daemon and without one";
export const env = everyFeature;
export const prepare = gated;

const dist = (path) => import(pathToFileURL(new URL(`../../../../packages/${path}`, import.meta.url).pathname).href);

const AT = "2026-12-10T12:00:00.000Z";
const sha = (c) => c.repeat(40);
const digest = (c) => `sha256:${c.repeat(64)}`;

/** Writes what a poller and a pipeline would have left behind, with the TypeScript's own stores. */
async function leaveBehind(workspace, workspaceId) {
  const { FileFeedbackBindingStore, ProtectedIntakePayloadStore, EffectOutbox, feedbackBatchId, feedbackOutboxId } =
    await dist("store/dist/index.js");
  const { jsonlIntakeJournal } = await dist("store/dist/intake-journal.js");
  const { feedbackLaneStore, feedbackOutboxInbox } = await dist("cli/dist/feedback-pipeline.js");
  const store = join(workspace, ".orrery");

  const bindings = FileFeedbackBindingStore.forConfigDir(workspace);
  const binding = (bindingId, repositoryId, more = {}) => ({
    v: 1,
    bindingId,
    revision: 1,
    provider: "github",
    repositoryId,
    repositoryName: `acme/${bindingId.slice(3)}`,
    workspaceId,
    state: "disabled",
    reviewers: [{ id: 5001, login: "reviewer-one" }],
    tokenAccountId: 5999,
    sourceSecret: "feedback-source-token",
    publishSecret: "feedback-publish-token",
    workflowId: "address-feedback",
    agentId: "codex",
    verify: [["pnpm-verify-cmd", "test"]],
    profileDigest: digest("d"),
    baseline: { maxPrNumber: 40, completedAt: AT },
    ...more,
  });
  await bindings.create(binding("fb_widgets", 7001));
  await bindings.create(binding("fb_gadgets", 7002, { state: "suspended", reason: "profile-changed" }));
  await bindings.create(binding("fb_enrolling", 7003, { state: "enrolling", baseline: undefined }));
  await bindings.create(binding("fb_elsewhere", 7004, { workspaceId: "ws_elsewhere" }));
  for (let index = 0; index < 60; index++)
    await bindings.create(binding(`fb_many${String(index).padStart(2, "0")}`, 8000 + index));

  const lanes = feedbackLaneStore(store);
  const writer = { fence: 1 };
  const lane = (prNumber, more = {}, repositoryId = 7001) =>
    lanes.write(
      {
        v: 1,
        key: { workspaceId, repositoryId, prNumber },
        generation: 0,
        fence: 1,
        state: "idle",
        lastSequence: 0,
        pending: [],
        rounds: 0,
        quota: { day: "2026-12-10", batches: 0 },
        updatedAt: AT,
        ...more,
      },
      null,
      writer,
    );
  const batch = async (prNumber, sequence, c) => {
    const content = {
      lane: { workspaceId, repositoryId: 7001, prNumber },
      sequence,
      headSha: sha("a"),
      bindingId: "fb_widgets",
      bindingRevision: 1,
      profileDigest: digest("d"),
      ruleVersion: 1,
      events: [{ eventId: `fev_${c}`, kind: "review", nativeId: 900_000 + sequence, contentDigest: digest("e") }],
    };
    return lanes.putBatch({ v: 1, ...content, batchId: feedbackBatchId(content), sealedAt: AT }, writer);
  };
  const dispatch = async (sealed, receipt) => {
    await lanes.putIntent(
      {
        v: 1,
        batchId: sealed.batchId,
        lane: sealed.lane,
        idempotencyKey: `feedback:${sealed.batchId}`,
        principalId: "feedback-trigger:fb_widgets",
        command: {
          workflowId: "address-feedback",
          expectedWorkflowRevision: "rev-1",
          gitRef: "refs/heads/feature/x",
          expectedGitRefObject: sealed.headSha,
          vars: { batchId: sealed.batchId, repositoryId: 7001, prNumber: sealed.lane.prNumber },
        },
        createdAt: AT,
      },
      writer,
    );
    if (receipt) await lanes.recordReceipt(sealed.batchId, receipt, writer);
  };
  const older = await batch(42, 1, "2");
  const running = await batch(42, 2, "1");
  const held = await batch(43, 1, "3");
  await dispatch(older, { operationId: "op-1", admissionId: "adm-1", runId: "run-1" });
  await dispatch(running);
  await dispatch(held, { operationId: "op-3", admissionId: "adm-3", runId: "run-3" });
  await lane(41);
  await lane(42, { state: "held", reason: "round-limit", activeBatchId: running.batchId, lastSequence: 2, rounds: 3 });
  await lane(43, {
    state: "held",
    reason: "protected-path",
    activeBatchId: held.batchId,
    lastSequence: 1,
    quota: { day: "2026-12-09", batches: 4 },
  });
  await lane(44, { state: "accumulating", pending: ["fev_p1", "fev_p2"], pendingFirstAt: AT, pendingLastAt: AT });
  await lane(45, { state: "uncertain", reason: "effect-uncertain", activeBatchId: digest("4"), lastSequence: 1 });
  for (let prNumber = 100; prNumber < 160; prNumber++) await lane(prNumber);
  await lane(7, {}, 7002);

  const outbox = new EffectOutbox(feedbackOutboxInbox(store));
  const id = feedbackOutboxId(7001);
  const effect = { v: 1, batchId: held.batchId, runId: "run-3", lane: held.lane, createdAt: AT };
  const push = {
    effectId: "eff_push",
    kind: "push",
    ref: "refs/heads/feature/x",
    expectedHead: sha("a"),
    candidate: sha("f"),
  };
  await outbox.recordIntent(id, { ...effect, ...push });
  await outbox.recordIntent(id, { ...effect, effectId: "eff_comment", kind: "comment", bodyDigest: digest("9") });
  const outcome = { v: 1, effectId: "eff_push", kind: "push", at: AT, outcome: "held", reason: "protected-path" };
  await outbox.recordOutcome(id, outcome);

  // What was observed, with the reviewer's words kept apart from the journal, and some of them gone.
  const journal = jsonlIntakeJournal(store);
  const payloads = new ProtectedIntakePayloadStore(store);
  const observe = async (nativeId, more = {}, payload) => {
    const kept = payload && (await payloads.put(7001, payload));
    await journal.observe({
      v: 1,
      source: { provider: "github", bindingId: "fb_widgets", repositoryId: 7001 },
      subject: { prNumber: 42, prNodeId: "PR_kwDOwidgets42" },
      kind: "review",
      nativeId,
      reviewState: "CHANGES_REQUESTED",
      actor: { id: 5001, login: "reviewer-one", type: "user" },
      headSha: sha("a"),
      contentDigest: kept?.contentDigest ?? digest("e"),
      ...(kept && { payloadRef: kept.payloadRef }),
      state: "accepted",
      ...more,
    });
  };
  const review = (nativeId, body) => ({ kind: "review", nativeId, state: "CHANGES_REQUESTED", body });
  await observe(900_000, { state: "baseline" });
  await observe(900_001, {}, review(900_001, "Please rename this helper."));
  const comment = {
    kind: "review_comment",
    nativeId: 900_002,
    reviewId: 900_001,
    path: "src/a.ts",
    line: 12,
    body: "And here.",
  };
  await observe(900_002, { kind: "review_comment", reviewId: 900_001, reviewState: undefined }, comment);
  const own = { kind: "issue_comment", reviewState: undefined, state: "suppressed", reason: "own-effect" };
  await observe(900_003, own);
  await observe(900_004, { payloadRef: `github-7001/${"b".repeat(64)}`, contentDigest: digest("b") });
  for (let index = 5; index < 70; index++) await observe(900_000 + index, { state: "baseline" });
}

export async function session({ start, cli, workspace }) {
  let daemon = await start();
  const { identity } = await daemon.must("hello", HELLO, { quiet: true });
  await daemon.call("triggers.list");
  await daemon.stop();
  await leaveBehind(workspace, identity.workspaceId);

  daemon = await start();
  const { record } = daemon;
  const { issue, revoke } = credentialsOf(daemon, env);
  const audit = auditOf(daemon);
  const people = {};
  const all = { workflows: "*", runs: "all" };
  for (const [name, options] of [
    ["owner", { preset: "owner" }],
    ["operator", { preset: "operator" }],
    ["viewer", { preset: "viewer" }],
    ["client", { preset: "client" }],
    ["reader", { permissions: ["triggers.read"], scope: all }],
    ["texts", { permissions: ["triggers.read", "artifacts.read"], scope: all }],
    ["manager", { permissions: ["triggers.read", "triggers.manage"], scope: all }],
  ])
    people[name] = await issue(name, options);
  const as = (name, method, params = {}, more = {}) => daemon.call(method, params, { as: people[name].token, ...more });
  const bindingId = "fb_widgets";
  // The daemon looks at the one that is being enrolled as it starts, and finds no secret to look with.
  await daemon.until("triggers.list", { limit: 1 }, ({ triggers }) => triggers[0].source.state === "failing");
  // `orrery serve` offers the two reads alone: the rest is refused by right, and else not known to it.
  for (const name of Object.keys(people)) {
    const { result } = await as(name, "hello", HELLO, { quiet: true });
    record(
      `what ${name} may ask of triggers`,
      result.methods.filter((method) => /^(triggers|intake)\./.test(method)),
    );
    for (const [method, params] of [
      ["triggers.list", { limit: 2 }],
      ["triggers.get", { bindingId, laneLimit: 1 }],
      ["triggers.setEnabled", { nothing: "like it" }],
      ["intake.list", { bindingId, limit: 1 }],
      ["intake.get", { bindingId, eventId: "none" }],
    ])
      await as(name, method, params);
  }

  // All of them, page by page, and nothing of a secret, a command or a reviewer's words.
  const pages = async (step, method, params, items, next) => {
    let at = {};
    for (let page = 0; page < 40; page++) {
      const { result } = await as("reader", method, { ...params, ...at }, { quiet: true });
      record(`${step}, page ${page}`, result);
      const cursor = next(result ?? {});
      if (cursor === undefined) break;
      at = { [items]: cursor };
    }
  };
  await pages("every binding", "triggers.list", {}, "cursor", (result) => result.nextCursor);
  await pages("every lane", "triggers.get", { bindingId }, "laneCursor", (result) => result.trigger?.nextLaneCursor);
  for (const laneStates of [["held", "uncertain"], ["idle"], ["running"], ["none"], []])
    await as("reader", "triggers.get", { bindingId, laneStates, laneLimit: 3 });
  for (const one of ["fb_gadgets", "fb_enrolling", "fb_elsewhere", "fb_none", ""])
    await as("reader", "triggers.get", { bindingId: one });
  for (const params of [
    { limit: 0 },
    { limit: 100_000 },
    { cursor: "fb_many10", limit: 1 },
    { cursor: "zzz" },
    { x: 1 },
  ])
    await as("reader", "triggers.list", params);

  await audit("triggers");
  await revoke(people.reader.id);
  await as("reader", "triggers.list");

  // The same from the command line, of this daemon and beside it.
  const asked = { ORRERY_DAEMON_URL: daemon.url.href, ORRERY_DAEMON_TOKEN: people.manager.token };
  for (const args of [
    ["status"],
    ["status", "--json"],
    ["status", bindingId],
    ["status", bindingId, "--json"],
    ["status", "fb_none"],
    ["status", "a", "b"],
    ["nothing"],
    [],
  ])
    await cli(["triggers", ...args], asked);
  await cli(["triggers", "status"], { ...asked, ORRERY_EXPERIMENTAL: "" });
  await cli(["triggers", "status"], { ...asked, ORRERY_DAEMON_TOKEN: people.viewer.token });
  await daemon.stop();

  // Paused, enabled and removed from the command line while no daemon runs; the next one reads it so.
  for (const args of [
    ["list"],
    ["list", "--json"],
    ["status"],
    ["disable", "fb_many00"],
    ["enable", "fb_many00"],
    ["unenroll", "fb_many00"],
    ["enable", "fb_many00"],
    ["disable", "fb_many00"],
    ["enable", "fb_gadgets"],
    ["disable", "fb_enrolling"],
    ["enable", "fb_enrolling"],
    ["enable", "fb_elsewhere"],
    ["enable", "fb_none"],
    ["disable"],
    ["unenroll", "fb_many01"],
    ["unenroll", "fb_many01"],
    ["enroll"],
    ["enroll", "github", "acme/widgets"],
    ["enroll", "--update", "fb_widgets"],
  ])
    await cli(["triggers", ...args]);

  daemon = await start({ args: ["--read-only"] });
  const { result: offered } = await as("manager", "hello", HELLO, { quiet: true });
  daemon.record(
    "what of triggers a reader offers",
    offered.methods.filter((method) => /^(triggers|intake)\./.test(method)),
  );
  await as("manager", "triggers.list", { limit: 5 });
  await as("manager", "triggers.get", { bindingId: "fb_many00" });
  await daemon.stop();
}
