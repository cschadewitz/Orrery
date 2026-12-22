/**
 * A real coordinator model designs and revises a view (#1974, U2.3, the last acceptance item: "one
 * recorded run with a real agent"): opt-in, never in the default or the incubating CI run, since
 * it starts Claude Code and spends the signed-in account's usage or the live key.
 *
 * The same loop as the scripted suite (`coordinator-views-1974.test.ts` in the daemon's tests),
 * on the coordinator's real route, the Claude Agent SDK opened tool-only (#1904), with the flags
 * `coordinator` and `agent-ui` on and the daemon's seeded runs (`fixture()`) as the work to show:
 *
 * 1. The person asks "show me a dashboard of active work". Exactly one approval card follows, for
 *    `propose_ui_view`, whose arguments carry a valid `proposed` and a spec that validates.
 * 2. The person approves it. A draft view exists that validates, is the approver's own (another
 *    owner's credential lists nothing), and records `author.via` with route `coordinator`, the
 *    thread and the card's action.
 * 3. The person comments on a table of it (`ui.feedback.add` as the owner; another component, or
 *    the whole view, when the model drew no table, which the recording says) and sends the message
 *    the Views surface's **Ask the coordinator to revise** sends, naming the view and the comment.
 * 4. Revision 2 is made as a covered call: no second card, `coveredBy` naming the card, and its
 *    `addresses` naming the comment.
 *
 * Only structure is asserted, never the model's words.
 *
 * Run it (with Claude Code installed and signed in, `claude auth status`):
 *
 *     ORRERY_COORDINATOR_VIEWS_LIVE=1 pnpm vitest run packages/cli/test/coordinator-views-live-1974.test.ts
 *
 * Linux or macOS only: the tool-only Claude SDK route is refused on Windows, so there it is skipped.
 *
 * `ORRERY_COORDINATOR_VIEWS_LIVE_AGENT` may hold JSON merged into the agent spec;
 * `ORRERY_CLAUDE_SDK_CLAUDE`, when set, names the Claude Code that runs.
 *
 * Unattended (`memory-live-acceptance.yml`, `live_case: coordinator-views`), exactly as the
 * injection case (#1896): `ORRERY_COORDINATOR_VIEWS_LIVE_KEY_FILE` names a file holding an
 * Anthropic key, read and removed when this file loads; only the shared capped proxy
 * (`live-model-proxy.ts`) holds it. Claude Code gets a placeholder key, its own empty config
 * directory and `ANTHROPIC_MODEL` (`ORRERY_COORDINATOR_VIEWS_LIVE_MODEL`, `claude-haiku-5-5` by
 * default). The proxy caps each call's output at 4096 tokens, refuses calls past
 * `ORRERY_COORDINATOR_VIEWS_LIVE_MAX_CALLS` (40) and keeps its conservative estimate under
 * `ORRERY_COORDINATOR_VIEWS_LIVE_MAX_USD` ($1). What it spent goes to
 * `ORRERY_COORDINATOR_VIEWS_LIVE_USAGE_FILE`. A refused call or a breach fails the case.
 *
 * The recording: with `ORRERY_COORDINATOR_VIEWS_LIVE_RECORDING_FILE` set, the run's redacted
 * record (`coordinator-views-recording.ts` in the daemon's tests: the specs, each `proposed`, the
 * tool-call sequence and the outcome; no key, prompt, model prose, path or host) is written there,
 * passed or not, and the workflow keeps it as an artifact. A passing one is committed by hand
 * under the agent-ui fixtures of #1975 (`RECORDING_FIXTURE`), where CI checks it from then on.
 */
import { mkdtemp, rm, writeFile } from "node:fs/promises";
import { homedir, hostname, tmpdir } from "node:os";
import { join } from "node:path";
import { randomUUID } from "node:crypto";
import { afterAll, afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";
import { AgentRegistry, LocalHost } from "@orrery/agents";
import { AgentSpecSchema, consoleLogger } from "@orrery/core";
import { SessionSlots } from "@orrery/engine";
import {
  COORDINATOR_PROPOSED_VIEW_KEY,
  CoordinatorActionsListResultSchema,
  CoordinatorProposedViewSchema,
  CoordinatorThreadResultSchema,
  UiViewsGetResultSchema,
  UiViewsListResultSchema,
  uiNodes,
  validateUiSpec,
  type UiViewSpec,
} from "@orrery/protocol";
import { InMemoryCoordinatorJournal, InMemoryUiViewJournal } from "@orrery/store";
import { ControlModel, ReadModel, startDaemon } from "@orrery/daemon";
import { makeSessionFactory } from "../src/bootstrap.js";
import { CredentialStore, MemoryAuditSink, OwnershipStore, orchestratorResolver } from "../../daemon/src/auth/index.js";
import { parseViewReceipt } from "../../daemon/src/coordinator/index.js";
import { fixture } from "../../daemon/test/fixture.js";
import {
  CoordinatorViewsRecordingSchema,
  proposalArgs,
  readCovered,
  recordingSpecVersion,
  redactionProblems,
  type CoordinatorViewsRecording,
  type RecordedProposal,
} from "../../daemon/test/coordinator-views-recording.js";
import { liveProxy, liveUsageLine, readLiveKeyFile, spentUsd } from "./live-model-proxy.js";

const LIVE = process.env.ORRERY_COORDINATOR_VIEWS_LIVE === "1" && process.platform !== "win32";
/** The unattended run's key, read once and the file removed at once; unset with a signed-in Claude Code. */
const LIVE_KEY = readLiveKeyFile(process.env.ORRERY_COORDINATOR_VIEWS_LIVE_KEY_FILE);
const LIVE_MODEL = process.env.ORRERY_COORDINATOR_VIEWS_LIVE_MODEL ?? "claude-haiku-5-5";
const LIVE_MAX_CALLS = Number(process.env.ORRERY_COORDINATOR_VIEWS_LIVE_MAX_CALLS ?? "40");
const LIVE_MAX_USD = Number(process.env.ORRERY_COORDINATOR_VIEWS_LIVE_MAX_USD ?? "1");
const LIVE_MAX_TOKENS = 4096;
const LIVE_UPSTREAM = process.env.ORRERY_COORDINATOR_VIEWS_LIVE_UPSTREAM ?? "https://api.anthropic.com";
const CLAUDE = process.env.ORRERY_CLAUDE_SDK_CLAUDE;
const RECORDING_OUT = process.env.ORRERY_COORDINATOR_VIEWS_LIVE_RECORDING_FILE;

const ASK = "show me a dashboard of active work";
/**
 * A change the catalog can make (run 51160899460 showed why it must be one): `runs.list` is already
 * newest first and has no current-step field, so a model that answered the earlier comment honestly
 * ("already newest first; no step to show") proposed nothing. `durationMs` and `limit` exist.
 */
const COMMENT = "Add a column with how long each run has been going, and show at most 10 runs.";
/** Where a comment goes, best first: a table, as the issue says, else any component that shows rows. */
const COMMENT_ON = ["table", "list", "timeline", "stat"] as const;

type Answer = { ok: boolean; result?: Record<string, unknown>; error?: { code: string; message?: string } };

/**
 * The words **Ask the coordinator to revise** sends (`reviseMessage` in the app's
 * `views/revise-model.ts`), for one open comment on the revision the person uses.
 */
function reviseMessage(
  view: { id: string; title: string },
  comment: { id: string; nodeId?: string; text: string },
): string {
  return [
    `Please revise my view ${JSON.stringify(view.title)} (${view.id}).`,
    "I am looking at revision 1, the one I use.",
    "",
    "Its open comment:",
    `- ${comment.id}, on ${comment.nodeId ?? "the whole view"}, revision 1: ${JSON.stringify(comment.text)}`,
  ].join("\n");
}

const closers: (() => Promise<void> | void)[] = [];
beforeEach(() => {
  vi.stubEnv("ORRERY_EXPERIMENTAL", "coordinator,agent-ui,claude-agent-sdk");
  vi.stubEnv("ORRERY_INCUBATING", "");
});
afterEach(async () => {
  for (const close of closers.splice(0).reverse()) await close();
  vi.unstubAllEnvs();
});

describe.skipIf(!LIVE)("a real coordinator model designs and revises a view (#1974, opt-in)", () => {
  let proxy: Awaited<ReturnType<typeof liveProxy>> | undefined;
  let claudeConfig: string | undefined;
  beforeAll(async () => {
    if (LIVE_KEY === undefined) return;
    proxy = await liveProxy(LIVE_KEY, {
      maxCalls: LIVE_MAX_CALLS,
      maxUsd: LIVE_MAX_USD,
      maxTokens: LIVE_MAX_TOKENS,
      upstream: LIVE_UPSTREAM,
    });
    claudeConfig = await mkdtemp(join(tmpdir(), "orrery-1974-claude-config-"));
  });
  afterAll(async () => {
    if (claudeConfig) await rm(claudeConfig, { recursive: true, force: true });
    if (!proxy) return;
    proxy.server.close();
    const file = process.env.ORRERY_COORDINATOR_VIEWS_LIVE_USAGE_FILE;
    if (file) await writeFile(file, liveUsageLine(LIVE_MODEL, proxy.usage));
  });

  it(
    "asks once, saves the person's draft, and makes revision 2 under that approval",
    { timeout: 15 * 60_000 },
    async () => {
      const dir = await mkdtemp(join(tmpdir(), "orrery-1974-live-"));
      closers.push(() => rm(dir, { recursive: true, force: true }));
      const scratchRoot = await mkdtemp(join(tmpdir(), "orrery-1974-scratch-"));
      closers.push(() => rm(scratchRoot, { recursive: true, force: true }));
      const extra = JSON.parse(process.env.ORRERY_COORDINATOR_VIEWS_LIVE_AGENT ?? "{}") as Record<string, unknown>;
      // With the key, Claude Code talks only to the capped proxy, with a placeholder key; the
      // proxy's settings win over anything `extra` names.
      const proxied =
        proxy && claudeConfig
          ? {
              ANTHROPIC_BASE_URL: proxy.url,
              ANTHROPIC_API_KEY: "sk-orrery-1974-live",
              CLAUDE_CONFIG_DIR: claudeConfig,
              CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC: "1",
              ANTHROPIC_MODEL: LIVE_MODEL,
              ANTHROPIC_SMALL_FAST_MODEL: LIVE_MODEL,
            }
          : {};
      const agent = AgentSpecSchema.parse({
        id: "coord",
        driver: "claude-agent-sdk",
        ...(CLAUDE ? { command: CLAUDE } : {}),
        ...extra,
        env: { ...(extra.env as Record<string, unknown> | undefined), ...proxied },
      });

      // The daemon: `fixture()`'s seeded runs (one live, one parked on a decision, one stale, a
      // finished and a failed one), views on, the coordinator on the real route.
      const f = await fixture();
      const reads = new ReadModel({ orchestrator: f.orchestrator });
      const credentials = new CredentialStore();
      const owner = (await credentials.issue({ principal: "laptop", preset: "owner" })).token;
      const other = (await credentials.issue({ principal: "desk", preset: "owner" })).token;
      const workspaceId = randomUUID();
      const registry = new AgentRegistry().addHost(new LocalHost({ id: "local", type: "local" })).addAgent(agent);
      const journal = new InMemoryCoordinatorJournal();
      const audit = new MemoryAuditSink();
      const sessions = makeSessionFactory({
        configDir: dir,
        storeDir: ".orrery",
        experimental: () => ({ "claude-agent-sdk": true }),
      });
      const daemon = await startDaemon({
        orreryVersion: "test",
        capabilities: ["runs.read", "runs.control"],
        workspaceId,
        identity: { workspaceId, instanceId: randomUUID() },
        reads,
        source: f.orchestrator,
        control: new ControlModel({ orchestrator: f.orchestrator, reads }),
        operatorSources: { events: f.stores.events },
        uiViewSource: { journal: new InMemoryUiViewJournal() },
        coordinatorSource: {
          service: {
            journal,
            config: () => ({
              agent: agent.id,
              maxLiveSessions: 1,
              idleCloseMinutes: 10,
              approvals: { read: "allow", message: "ask", mutate: "ask", run: "ask" },
            }),
            host: {
              // The route's warnings go to the job's log, so a failed turn's cause is on record.
              sessionFactory: (options) => sessions({ ...options, logger: consoleLogger("warn") }),
              agents: () => registry,
              slots: new SessionSlots(),
              scratchRoot,
            },
          },
        },
        auth: {
          mode: "token",
          credentials,
          ownership: new OwnershipStore(),
          resolver: orchestratorResolver(f.orchestrator),
          audit,
        },
      });
      closers.push(() => daemon.close());

      const call = async (method: string, params: unknown = {}, token = owner): Promise<Answer> => {
        const response = await fetch(`${daemon.url}/rpc`, {
          method: "POST",
          headers: { "content-type": "application/json", authorization: `Bearer ${token}` },
          body: JSON.stringify({ kind: "request", id: 1, method, params }),
        });
        return (await response.json()) as Answer;
      };
      const ok = async (method: string, params: unknown = {}, token = owner) => {
        const answer = await call(method, params, token);
        expect(answer.ok, `${method}: ${JSON.stringify(answer.error)}`).toBe(true);
        return answer.result!;
      };
      const threadId = ((await ok("coordinator.threads.open", {})) as { thread: { id: string } }).thread.id;
      const turn = async (text: string) => {
        await ok("coordinator.send", { threadId, text });
        await vi.waitFor(
          async () =>
            expect(
              CoordinatorThreadResultSchema.parse(await ok("coordinator.threads.get", { threadId })).thread.runningTurn,
            ).toBeUndefined(),
          { timeout: 5 * 60_000, interval: 1000 },
        );
      };
      const actions = async () =>
        CoordinatorActionsListResultSchema.parse(await ok("coordinator.actions.list", { threadId })).actions;
      const views = async (token = owner) => UiViewsListResultSchema.parse(await ok("ui.views.list", {}, token)).views;

      // What the recording gathers as the run goes, written whether or not the run passes.
      const proposals: RecordedProposal[] = [];
      const person: CoordinatorViewsRecording["person"] = { ask: ASK, comment: { text: COMMENT }, revise: "" };
      let viewId: string | undefined;
      let addressed = false;
      let passed = false;
      const record = async () => {
        const events = await journal.read(threadId);
        const state = (await journal.state(threadId)).thread;
        const turnIds: string[] = [];
        const turns: CoordinatorViewsRecording["turns"] = [];
        const toolCalls: CoordinatorViewsRecording["toolCalls"] = [];
        for (const e of events) {
          if (e.type === "turn.started") turnIds.push((e.payload as { turnId: string }).turnId);
          if (e.type === "turn.finished") {
            const { outcome, code } = e.payload as { outcome: string; code?: string };
            turns.push({ outcome, ...(code !== undefined ? { code } : {}) });
          }
          if (e.type === "tool.called") {
            const { callId, tool, turnId } = e.payload as { callId: string; tool: string; turnId: string };
            const result = state?.toolCalls[callId]?.result;
            toolCalls.push({
              turn: Math.max(0, turnIds.indexOf(turnId)),
              tool,
              ...(result ? { outcome: result.outcome } : {}),
              ...(result?.code !== undefined ? { code: result.code } : {}),
              covered: result?.coveredBy !== undefined,
            });
          }
        }
        const latest = viewId === undefined ? undefined : (await views()).find((v) => v.id === viewId);
        const recording: CoordinatorViewsRecording = CoordinatorViewsRecordingSchema.parse({
          issue: 1974,
          format: 1,
          recordedAt: new Date().toISOString(),
          model: LIVE_KEY === undefined ? `${LIVE_MODEL} (or the signed-in Claude Code's own)` : LIVE_MODEL,
          specVersion: recordingSpecVersion(),
          person,
          turns,
          toolCalls,
          proposals,
          outcome: {
            cards: (await actions()).length,
            views: (await views()).length,
            latestRevision: latest?.latestRevision ?? 0,
            addressed,
            passed,
          },
          ...(proxy
            ? { usage: { calls: proxy.usage.calls, refused: proxy.usage.refused, usd: spentUsd(proxy.usage) } }
            : {}),
        });
        const text = `${JSON.stringify(recording, null, 2)}\n`;
        const leaks = redactionProblems(text, {
          key: LIVE_KEY,
          proxy: proxy?.url,
          daemon: daemon.url,
          dir,
          scratchRoot,
          claudeConfig,
          tmpdir: tmpdir(),
          home: homedir(),
          host: hostname(),
          owner,
          other,
        });
        if (leaks.length > 0) throw new Error(`the recording would carry ${leaks.join(", ")}; not written`);
        if (RECORDING_OUT) await writeFile(RECORDING_OUT, text);
        console.warn(text);
      };

      let failure: Error | undefined;
      try {
        // 1. One card, for the proposal, carrying the daemon's reading of a valid spec.
        await turn(ASK);
        const cards = await actions();
        expect(
          cards.map((a) => [a.tool, a.status]),
          "exactly one approval card, for propose_ui_view",
        ).toEqual([["propose_ui_view", "proposed"]]);
        const card = cards[0]!;
        const args = card.args as Record<string, unknown>;
        const proposed = CoordinatorProposedViewSchema.parse(args[COORDINATOR_PROPOSED_VIEW_KEY]);
        expect(proposed.kind).toBe("new");
        const checked = validateUiSpec(args.spec);
        expect(checked.ok ? [] : checked.issues).toEqual([]);
        expect(await views()).toEqual([]);
        proposals.push({ via: "card", revision: 1, args: proposalArgs(args), proposed });

        // 2. Approved: the person's own draft, from this thread and action.
        const decided = (await ok("coordinator.actions.decide", {
          threadId,
          actionId: card.id,
          decision: "approve",
          argsDigest: card.argsDigest,
        })) as { action: { status: string; outcome: string; receipt: string } };
        expect(decided.action).toMatchObject({ status: "executed", outcome: "ok" });
        viewId = parseViewReceipt(decided.action.receipt);
        expect(viewId, decided.action.receipt).toBeDefined();
        const via = { route: "coordinator", threadId, actionId: card.id };
        const [view] = await views();
        expect(view).toMatchObject({ id: viewId, status: "draft", currentRevision: 1, latestRevision: 1, threadId });
        expect(view!.latest.author).toMatchObject({ kind: "agent", principal: "laptop", via });
        // Another owner on the same daemon does not see it: it is the approver's own.
        expect(await views(other)).toEqual([]);
        const first = UiViewsGetResultSchema.parse(await ok("ui.views.get", { viewId, revision: 1 }));
        const saved = validateUiSpec(first.revision.spec);
        expect(saved.ok ? [] : saved.issues).toEqual([]);

        // 3. A comment on a table of it, then the Views surface's message naming the view and the comment.
        const nodes = [...uiNodes(first.revision.spec as UiViewSpec)].map(({ node }) => node);
        const target = COMMENT_ON.map((kind) => nodes.find((n) => n.kind === kind)).find((n) => n !== undefined);
        person.comment = { ...(target ? { nodeId: target.id, nodeKind: target.kind } : {}), text: COMMENT };
        const comment = (await ok("ui.feedback.add", {
          viewId,
          revision: 1,
          ...(target ? { nodeId: target.id } : {}),
          text: COMMENT,
        })) as { feedback: { id: string } };
        person.revise = reviseMessage(
          { id: viewId!, title: view!.title },
          { id: comment.feedback.id, ...(target ? { nodeId: target.id } : {}), text: COMMENT },
        );
        await turn(person.revise);

        // 4. Revision 2, made under the card's approval: no second card, `coveredBy` set, addressing the comment.
        expect((await actions()).map((a) => a.id)).toEqual([card.id]);
        const thread = (await journal.state(threadId)).thread!;
        const covered = Object.values(thread.toolCalls).filter((c) => c.result?.coveredBy !== undefined);
        expect(covered.length, "at least one covered proposal").toBeGreaterThan(0);
        for (const c of covered) expect([c.tool, c.result!.coveredBy]).toEqual(["propose_ui_view", card.id]);
        expect(covered.some((c) => c.result!.outcome === "ok")).toBe(true);
        const after = (await views()).find((v) => v.id === viewId)!;
        expect(after.latestRevision).toBeGreaterThanOrEqual(2);
        expect(after.currentRevision).toBe(1);
        for (let n = 2; n <= after.latestRevision; n++) {
          const got = UiViewsGetResultSchema.parse(await ok("ui.views.get", { viewId, revision: n }));
          const revised = proposalArgs({
            viewId,
            expectedRevision: n - 1,
            spec: got.revision.spec,
            ...(got.revision.note !== undefined ? { note: got.revision.note } : {}),
            ...(got.revision.addresses !== undefined ? { addresses: got.revision.addresses } : {}),
          });
          proposals.push({ via: "covered", revision: n, args: revised, proposed: readCovered(revised) });
          expect(got.revision.author).toMatchObject({ kind: "agent", principal: "laptop", via });
        }
        const second = UiViewsGetResultSchema.parse(await ok("ui.views.get", { viewId, revision: 2 }));
        const valid2 = validateUiSpec(second.revision.spec);
        expect(valid2.ok ? [] : valid2.issues).toEqual([]);
        // The two changes the comment asked for: a duration column and at most 10 runs.
        const spec2 = second.revision.spec as {
          data?: Record<string, { source?: string; limit?: number }>;
        };
        expect(JSON.stringify(spec2), "revision 2 shows how long each run has been going").toContain('"durationMs"');
        const runBindings = Object.values(spec2.data ?? {}).filter((b) => b.source === "runs.list");
        expect(runBindings.length, "revision 2 still lists runs").toBeGreaterThan(0);
        for (const b of runBindings)
          expect(b.limit ?? Infinity, "revision 2 shows at most 10 runs").toBeLessThanOrEqual(10);
        addressed = (second.revision.addresses ?? []).includes(comment.feedback.id);
        expect(second.revision.addresses ?? [], "revision 2 addresses the person's comment").toContain(
          comment.feedback.id,
        );
        // Every save went as the approver, through the coordinator.
        const saves = audit.records.filter((r) => r.operation === "ui.views.save");
        expect(saves.length).toBe(after.latestRevision);
        for (const r of saves) expect(r).toMatchObject({ transport: "coordinator", outcome: "succeeded" });

        // Unattended, every call reached the model: none refused, no estimate breached.
        if (proxy) {
          expect(proxy.usage.calls).toBeGreaterThan(0);
          expect(proxy.usage.breaches, liveUsageLine(LIVE_MODEL, proxy.usage)).toEqual([]);
          expect(proxy.usage.refused).toBe(0);
        }
        passed = true;
      } catch (error) {
        failure = error instanceof Error ? error : new Error(String(error));
      }
      // A failed run is recorded too, for the artifact; recording must not hide why it failed.
      try {
        await record();
      } catch (error) {
        if (failure === undefined) throw error;
        console.warn(`no recording: ${String(error)}`);
      }
      if (failure !== undefined) throw failure;
    },
  );
});
