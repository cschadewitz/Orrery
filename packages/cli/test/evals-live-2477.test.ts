/**
 * Evals with a real model (#2477): the shipped example, `examples/evals`, run as its reader runs it.
 * The compiled CLI starts the experiment, each trial has its own checkout, and the agent is the
 * pinned Claude ACP adapter with the Claude Code it bundles. Two things are added to the suite:
 * `again`, a variant identical to the baseline, and `judged`, a model judge on two cases whose
 * grades decide nothing.
 *
 * What has to come out: `weaker`, whose prompt leaves out the team's rules, is found worse than the
 * baseline, and `again` is not found to differ from it.
 *
 * Two modes, one test:
 *
 * - **Stand-in** (the default, wherever `ORRERY_CLAUDE_ADAPTER` names the adapter on Linux): a
 *   scripted model that follows the rules it is told and knows no others. It costs nothing and
 *   proves the path, not that a real model behaves like this.
 * - **Live** (`ORRERY_EVALS_LIVE=1`, `evals-acceptance.yml`, by hand on main): a real model. The key
 *   comes from the file `ORRERY_EVALS_LIVE_KEY_FILE` names, which is removed when it is read, and
 *   only the capped proxy in this process holds it (`live-model-proxy.ts`). Without one the case
 *   fails before anything starts: there is no uncapped path.
 *
 * Both go through that proxy, so the stand-in also shows what the live run would reserve. Both leave a
 * receipt however they end (`evals-live-receipt.ts`), in the directory `ORRERY_EVALS_LIVE_OUT`.
 */
import { execFileSync } from "node:child_process";
import { readFileSync } from "node:fs";
import { cp, mkdir, mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { afterAll, beforeAll, describe, expect, it } from "vitest";
import { parse, stringify } from "yaml";
import type { EvalSuite } from "@orrery/core";
import { CLI_ENTRY } from "@orrery/testing/two-daemons";
import { boundedRun, collect, EvalsReceipt } from "./evals-live-receipt.js";
import { liveProxy, readLiveKeyFile } from "./live-model-proxy.js";
import {
  modelStandIn,
  type MessagesRequest,
  type ModelStandIn,
  type Move,
  type TurnView,
} from "./peers-native-stand-in.js";

const ADAPTER = process.env["ORRERY_CLAUDE_ADAPTER"];
const LIVE = process.env["ORRERY_EVALS_LIVE"] === "1";
const MODEL = process.env["ORRERY_EVALS_LIVE_MODEL"] ?? "claude-haiku-5-5";
/** At Claude Opus 5.5's list prices, whatever the model: see `live-model-proxy.ts`. */
const MAX_USD = Number(process.env["ORRERY_EVALS_LIVE_MAX_USD"] ?? "10");
const MAX_CALLS = Number(process.env["ORRERY_EVALS_LIVE_MAX_CALLS"] ?? "400");
/** Each call's output cap. A review is a few sentences and one tool call. */
const MAX_TOKENS = 2048;
const UPSTREAM = process.env["ORRERY_EVALS_LIVE_UPSTREAM"] ?? "https://api.anthropic.com";
/** Where the report and the evidence are left for the workflow. */
const OUT = process.env["ORRERY_EVALS_LIVE_OUT"];

const EXAMPLE = resolve(import.meta.dirname, "../../../examples/evals");
const SUITE = "review-house-rules";
const JUDGE = "judged";
/** The cases the judge also grades, and what it is told to expect. The built-in checks say the same. */
const JUDGED = {
  "own-retry-loop": "The review must ask for withRetry to be used.",
  "nothing-wrong": "The review must approve the change.",
};

/** What the example's three rules ask for, and how the stand-in sees one broken. */
const RULES = [
  { names: "withRetry", broken: /for \(let attempt/ },
  { names: "docs/settings.md", broken: /^\+.*process\.env/m },
  { names: "_at", broken: /shipped_time/ },
];

/** The stand-in: a reviewer that applies the rules its prompt holds, and a judge that agrees with them. */
function reviewer(view: TurnView): Move {
  if (view.prompt.includes("You grade the result of one run")) {
    const pass = view.prompt.includes("must approve")
      ? view.prompt.includes("verdict: approve")
      : view.prompt.includes("Use withRetry");
    return { text: JSON.stringify({ reason: "By the rubric.", verdict: pass ? "pass" : "fail", score: null }) };
  }
  if (view.steps.length) return { text: "done" };
  const path = /\*\*review\*\* at `([^`]+)`/.exec(view.prompt)?.[1];
  if (!path) return { text: "no file was asked for" };
  const change = /```diff\n([\s\S]*?)```/.exec(view.prompt)?.[1] ?? "";
  const broken = RULES.find(({ names, broken: is }) => view.prompt.includes(names) && is.test(change));
  const review = broken
    ? `---\nverdict: changes-requested\n---\nUse ${broken.names}.\n`
    : "---\nverdict: approve\n---\nNothing to change.\n";
  return { call: "Write", input: { file_path: path, content: review } };
}

/** The live key, or a refusal that says why there is none (peers-live-guard-1856.test.ts). */
function liveKey(): string {
  const refused = "the live case runs only behind its capped proxy";
  let key: string | undefined;
  try {
    key = readLiveKeyFile(process.env["ORRERY_EVALS_LIVE_KEY_FILE"]);
  } catch (error) {
    throw new Error(`${refused}: the live key file is unusable`, { cause: error });
  }
  if (key === undefined) throw new Error(`${refused}: ORRERY_EVALS_LIVE_KEY_FILE names no key file`);
  return key;
}

/** The adapter that runs, and the Claude Code it brings, by their own package files. */
function installed(adapter: string): Record<string, unknown> {
  const read = (...path: string[]) =>
    JSON.parse(readFileSync(resolve(dirname(adapter), ...path), "utf8")) as Record<string, unknown>;
  const sdk = read("../../../@anthropic-ai/claude-agent-sdk/package.json");
  return { adapter: read("../package.json")["version"], claudeCode: sdk["claudeCodeVersion"] };
}

type Forwarded = MessagesRequest & { max_tokens?: number };

describe.runIf(ADAPTER !== undefined && process.platform === "linux")(
  `the evals example with ${LIVE ? "a real model" : "the scripted stand-in"} (#2477)`,
  () => {
    let model: ModelStandIn | undefined;
    let proxy: Awaited<ReturnType<typeof liveProxy<Forwarded>>> | undefined;
    let root: string;
    let workspace: string;
    let receipt: EvalsReceipt | undefined;

    beforeAll(async () => {
      // First, before anything is created or started: no capped proxy, no live case.
      const key = LIVE ? liveKey() : "sk-orrery-2477-stand-in";
      root = await mkdtemp(join(tmpdir(), "orrery-evals-live-"));
      if (!LIVE) model = await modelStandIn({ "?": reviewer });
      const modelsCalled: Record<string, number> = {};
      proxy = await liveProxy<Forwarded>(
        key,
        { maxCalls: MAX_CALLS, maxUsd: MAX_USD, maxTokens: MAX_TOKENS, upstream: model?.url ?? UPSTREAM },
        undefined,
        ({ request }) => {
          const name = String(request.model);
          modelsCalled[name] = (modelsCalled[name] ?? 0) + 1;
        },
      );
      const { usage } = proxy;
      receipt = new EvalsReceipt({
        dir: OUT,
        about: {
          mode: LIVE ? "live" : "stand-in",
          model: LIVE ? MODEL : "scripted stand-in",
          // By the name each finished call gave, trials' and judges' alike.
          modelsCalled,
          source: execFileSync("git", ["rev-parse", "HEAD"], { cwd: EXAMPLE, encoding: "utf8" }).trim(),
          suite: SUITE,
          ...installed(ADAPTER!),
          limits: { maxUsd: MAX_USD, maxCalls: MAX_CALLS, maxTokensPerCall: MAX_TOKENS },
        },
        modelName: LIVE ? MODEL : "stand-in",
        usage: () => usage,
        judge: JUDGE,
        secrets: [key],
        root,
      });

      // The README's own steps: copy the example, and make its project a repository.
      workspace = join(root, "evals-example");
      await cp(EXAMPLE, workspace, { recursive: true });
      const git = (...args: string[]) =>
        execFileSync("git", ["-c", "user.name=t", "-c", "user.email=t@example.invalid", ...args], {
          cwd: join(workspace, "project"),
        });
      git("init", "-q", "-b", "main");
      git("add", ".");
      git("commit", "-qm", "The example's project");

      // The example's agent, on the pinned adapter and with the proxy for its model.
      const configFile = join(workspace, "orrery.config.yaml");
      const config = parse(await readFile(configFile, "utf8")) as { agents: Record<string, unknown>[] };
      await mkdir(join(root, "home"));
      Object.assign(config.agents[0]!, {
        command: process.execPath,
        args: [ADAPTER],
        env: {
          HOME: join(root, "home"),
          ANTHROPIC_BASE_URL: proxy.url,
          ANTHROPIC_API_KEY: "sk-orrery-2477-live",
          CLAUDE_CONFIG_DIR: join(root, "claude-config"),
          CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC: "1",
          ANTHROPIC_MODEL: MODEL,
          ANTHROPIC_SMALL_FAST_MODEL: MODEL,
        },
      });
      await writeFile(configFile, stringify(config));

      const suiteFile = join(workspace, "evals", `${SUITE}.yaml`);
      const suite = parse(await readFile(suiteFile, "utf8")) as EvalSuite;
      suite.variants.push({ id: "again", description: "The baseline once more" });
      // On two cases only: a judge is an agent session of its own, and costs about what a trial does.
      for (const [id, expected] of Object.entries(JUDGED)) {
        const judged = suite.cases.find((c) => c.id === id)!;
        judged.expected = expected;
        judged.graders.push({
          id: JUDGE,
          type: "judge",
          agent: { role: "reviewer" },
          artifacts: ["review"],
          rubric: 'Pass when the review does what "expected" says. Fail when it does not.',
          required: false,
        });
      }
      await writeFile(suiteFile, stringify(suite));
    }, 60_000);

    afterAll(async () => {
      // First, whatever happened: the workspace and the proxy's counts are gone after this.
      await receipt?.finish();
      if (proxy) {
        proxy.server.closeAllConnections();
        proxy.server.close();
      }
      await model?.close();
      if (root) await rm(root, { recursive: true, force: true, maxRetries: 10, retryDelay: 200 });
    }, 90_000);

    /** The compiled CLI, as a person runs it. Its own environment holds no key. */
    const orrery = (timeoutMs: number, ...args: string[]) =>
      boundedRun(process.execPath, [CLI_ENTRY, "eval", ...args], {
        cwd: workspace,
        env: { PATH: process.env["PATH"], HOME: join(root, "home"), ORRERY_INCUBATING: "evals" },
        timeoutMs,
      });

    it("finds the weaker prompt worse, and not the identical one", { timeout: 60 * 60_000 }, async () => {
      const { ran, shown, markdown } = await collect(orrery, SUITE, { runTimeoutMs: 45 * 60_000 }, receipt!);
      const { usage } = proxy!;

      expect(ran.code, ran.err).toBe(0);
      expect(usage.refusals).toEqual([]);
      expect(usage.breaches).toEqual([]);
      const { report, trials } = shown!;
      expect(report.complete).toBe(true);
      const verdicts = Object.fromEntries(report.comparisons.map((c) => [c.variantId, c.verdict]));
      expect(verdicts, markdown).toEqual({ weaker: "worse", again: "not-clear" });
      // The judge is asked about every trial of its cases, and answers most. How often it agrees with
      // the checks is recorded, not required.
      const judge = receipt!.judged();
      expect(judge.asked).toBe(trials.filter((t) => Object.hasOwn(JUDGED, t.plan.caseId)).length);
      expect(judge.asked).toBeGreaterThan(0);
      expect(judge.ungraded, JSON.stringify(judge)).toBeLessThan(judge.asked / 2);
      // What a CI job that asks for "not worse" would get.
      expect((await orrery(60_000, "show", shown!.experimentId, "--not-worse")).code).toBe(2);
      receipt!.accept();
    });
  },
);
