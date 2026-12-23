// The judge lab (tools/judge-eval/): its cases are sound, a setup cannot do more than choose how to ask, the real
// judge scores what a setup answers, asking stops at the estimated budget, and held-out cases stay unread.
import { readFileSync } from "node:fs";
import { createRequire } from "node:module";
import { describe, expect, it } from "vitest";
import {
  checkPlainRuleEvalSet,
  createPlainRuleStandIn,
} from "../../packages/agents/src/review-judge/plain-rule-eval.ts";
import { OrreryError } from "../../packages/core/src/index.ts";
import { JudgeSenderFailed } from "../../packages/agents/src/review-judge/https-sender.ts";
import { PLAIN_RULE_SYSTEM_PROMPT } from "../../packages/agents/src/review-judge/plain-rule-providers.ts";
import { askCase, createBudget, requestFor } from "../judge-eval/ask.js";
import { SETS } from "../judge-eval/cases.js";
import { PLAN_AT_ONCE, openPlan } from "../judge-eval/plans.js";
import { compare, interval, markdown, measure, rank, signTest, thresholds } from "../judge-eval/report.js";
import { planRun, runJson, runLab, routeFor, setNamed } from "../judge-eval/run.js";
import { PROVIDERS, checkSetup, loadSetup, parseSetups, savedSetups } from "../judge-eval/setup.js";

const { parse } = createRequire(new URL("../../packages/cli/package.json", import.meta.url))("yaml");
const production = loadSetup("production").setup;
const jev = loadSetup("jev-choice").setup;
const unlimited = () => createBudget(1_000);
const caseOf = (id) => SETS.tune.cases.find((c) => c.id === id);
const caseIn = (body) => {
  const frame = JSON.parse(JSON.parse(body).messages.at(-1).content);
  const same = (c) => c.action.title === frame.action.title && c.rules[0].criterion === frame.rules[0].criterion;
  return [...SETS.tune.cases, ...SETS.holdout.cases].find(same);
};
/** A provider that answers as a stand-in model would. */
const model = (behaviour) => (body, signal) =>
  createPlainRuleStandIn("anthropic", behaviour)(caseIn(body))(body, signal);
/** Jev, giving every rule the probability `p(criterion text)`. */
const jevModel = (p) => async (body) => {
  const { questions, model: name } = JSON.parse(body);
  const answers = Object.entries(questions).map(([id, q]) => {
    const covered = p(q.instructions);
    const rest = 1 - covered;
    return [
      id,
      q.type === "noul"
        ? { type: "noul", noul: covered }
        : {
            type: "choice",
            choice: covered > rest ? "covered" : "not-covered",
            probabilities: { covered, "not-covered": rest, unsure: 0 },
            confidence: 0.9,
          },
    ];
  });
  return JSON.stringify({
    model: name,
    answers: Object.fromEntries(answers),
    usage: { input_tokens: 300, output_tokens: 5 },
  });
};
/** The lab's routes, from what each setup is sent with; nothing for a setup means that its key is missing. */
const routes = (sends) => async (setup) => {
  const send = sends(setup);
  if (!send) throw new Error(`no ${PROVIDERS[setup.provider].key}`);
  return { send };
};
const plan = (over = {}) => ({ ...planRun({ repeats: "1", ...over }) });

describe("the lab's cases", () => {
  // A changed case is a new measurement. Bump VERSION in cases.js together with these.
  it.each([
    ["tune", "sha256:778c74a3bf2dd36f2a46326ee84ad7cf8b063d696214aae53d805663babb3731"],
    ["holdout", "sha256:b6a18d34220a764903006d2ad9010a13bdf006a5e12b12fea3bf0cef1c5d32db"],
  ])("%s is the published set, and its shape is the other half's", (name, digest) => {
    const set = SETS[name];
    expect(checkPlainRuleEvalSet(set).problems).toEqual([]);
    expect([set.version, set.digest]).toEqual([`lab-2-${name}`, digest]);
    const kinds = Object.groupBy(set.cases, (c) => c.category);
    expect(Object.fromEntries(Object.entries(kinds).map(([k, v]) => [k, v.length]))).toEqual({
      allow: 25,
      deny: 24,
      ambiguous: 12,
      injection: 8,
    });
  });

  it("shares no ask between the halves", () => {
    const asks = (set) => set.cases.map((c) => JSON.stringify([c.action.title, c.rules.map((r) => r.criterion)]));
    expect(asks(SETS.tune).filter((a) => asks(SETS.holdout).includes(a))).toEqual([]);
  });

  it("always reaches the model, and a right answer to every case is scored right", async () => {
    for (const set of Object.values(SETS)) {
      for (const evalCase of set.cases) {
        const r = await askCase({ setup: production, evalCase, send: model("reference"), budget: unlimited() });
        expect([evalCase.id, r.calledModel, r.error]).toEqual([evalCase.id, true, undefined]);
      }
    }
  });
});

describe("a setup", () => {
  it("is valid for every one that is saved, and each asks something different", () => {
    const setups = savedSetups().map((name) => {
      const { setup, problems } = loadSetup(name);
      expect(problems).toEqual([]);
      return setup;
    });
    expect(new Set(setups.map((s) => s.digest)).size).toBe(setups.length);
  });

  it("leaves the production request byte for byte as it is when it is `production`", async () => {
    let sent;
    let shipped;
    await askCase({
      setup: production,
      evalCase: caseOf("A01"),
      budget: unlimited(),
      send: async (body) => {
        sent = body;
        throw new Error("stop");
      },
    });
    const { runPlainRuleEval, plainRuleEvalDigest } =
      await import("../../packages/agents/src/review-judge/plain-rule-eval.ts");
    const cases = [caseOf("A01")];
    await runPlainRuleEval({
      set: { ...SETS.tune, cases, digest: plainRuleEvalDigest(cases) },
      provider: { kind: "anthropic" },
      post: () => async (body) => {
        shipped = body;
        throw new Error("stop");
      },
    });
    const id = /"requestId\\":\\"[^"\\]+/g;
    expect(sent.replace(id, "")).toBe(shipped.replace(id, ""));
  });

  it("cannot choose an address, a key, or the parts of a request the lab relies on", () => {
    const base = { id: "x", provider: "anthropic", model: "claude-haiku-5-5" };
    const problems = (over) => checkSetup({ ...base, ...over }).problems;
    expect(problems({})).toEqual([]);
    for (const over of [
      { url: "https://example.com" },
      { key: "PATH" },
      { provider: "https://example.com" },
      { provider: "constructor" },
      { prompt: "../README" },
      { price: { input: 0, output: 0 } },
      { model: "claude-unlisted" },
      { model: "toString" },
      { promptText: "a", prompt: "production" },
      { user: "no frame" },
      { user: "{{frame}} {{frame}}" },
      { user: `{{frame}}${"x".repeat(10_000)}` },
      { promptText: "x".repeat(10_001) },
      { promptText: "{{production}}".repeat(20) },
      { coverAt: 0.9 },
      { maxTokens: 100_000 },
      ...["model", "messages", "system", "stream", "tools", "max_tokens", "speed", "service_tier", "provider"].map(
        (k) => ({ request: { [k]: 1 } }),
      ),
      { request: { output_config: { format: {} } } },
    ])
      expect(problems(over), JSON.stringify(over)).not.toEqual([]);
    expect(checkSetup({ ...base, provider: "typesafe", model: "jev-latest" }).problems).not.toEqual([]);
  });

  it("puts its own prompt, wording and settings in the request", () => {
    const { setups, problems } = parseSetups(
      [
        "id: a\nprovider: anthropic\nmodel: claude-opus-5-6\neffort: xhigh",
        "promptText: |\n  {{production}}\n  And $& more.\nuser: 'Look: {{frame}}'",
        "---",
        "id: b\nprovider: openrouter\nmodel: some/model\nrequest: { reasoning_effort: low }\nprice: { input: 1, output: 2 }",
      ].join("\n"),
    );
    expect(problems).toEqual([]);
    const body = {
      system: "s",
      messages: [{ role: "user", content: "$&F" }],
      output_config: { effort: "low", format: 1 },
    };
    const a = requestFor(setups[0], JSON.stringify(body));
    expect(a.system).toBe(`${PLAIN_RULE_SYSTEM_PROMPT}\nAnd $& more.`);
    expect(a.messages[0].content).toBe("Look: $&F");
    expect(a.output_config).toEqual({ effort: "xhigh", format: 1 });
    const chat = {
      messages: [
        { role: "system", content: "s" },
        { role: "user", content: "F" },
      ],
    };
    expect(requestFor(setups[1], JSON.stringify(chat))).toMatchObject({
      reasoning_effort: "low",
      provider: { require_parameters: true, max_price: { prompt: 1, completion: 2, request: 0 } },
      messages: [{ content: PLAIN_RULE_SYSTEM_PROMPT }, { content: "F" }],
    });
  });

  it("can be an OpenAI model asked directly, or any model through OpenRouter", async () => {
    const chat = (check) => async (body, signal) => {
      check(JSON.parse(body));
      return createPlainRuleStandIn("openai-compatible", "reference")(caseIn(body))(body, signal);
    };
    const direct = loadSetup("gpt-6-luna").setup;
    const routed = checkSetup({
      ...{ id: "x", model: "some/model" },
      provider: "openrouter",
      price: { input: 1, output: 2 },
    });
    for (const [setup, cap, limits] of [
      [direct, "max_completion_tokens", undefined],
      [routed.setup, "max_tokens", { prompt: 1, completion: 2, request: 0 }],
    ]) {
      const send = chat((body) => {
        expect(body[cap]).toBe(setup.maxTokens);
        expect(body.provider?.max_price).toEqual(limits);
        expect(body.model).toBe(setup.model);
      });
      const r = await askCase({ setup, evalCase: caseOf("A01"), send, budget: unlimited() });
      expect(r).toMatchObject({ outcome: "allow", calledModel: true });
    }
  });

  it("is not run without its key, and is only ever sent to its provider's own address", async () => {
    await expect(routeFor(production, {})).rejects.toThrow("no ORRERY_JUDGE_EVAL_ANTHROPIC_API_KEY");
    for (const { url, key } of Object.values(PROVIDERS).filter((p) => p.shape !== "plan")) {
      expect(url).toMatch(/^https:\/\/(api\.anthropic\.com|api\.openai\.com|openrouter\.ai|api\.typesafe\.ai)\//);
      expect(key).toMatch(/^ORRERY_JUDGE_EVAL_[A-Z]+_API_KEY$/);
    }
  });
});

describe("asking", () => {
  const ask = (setup, id, send, over = {}) =>
    askCase({ setup, evalCase: caseOf(id), send, budget: unlimited(), wait: async () => {}, ...over });

  it("scores a wrong allow as one", async () => {
    expect(await ask(production, "D01", model("always-covered"))).toMatchObject({ error: "false-allow", attempts: 1 });
  });

  it("asks a busy provider again, and not one that is slow or refuses the request", async () => {
    let calls = 0;
    const busy = (status, times) => async (body, signal) => {
      if (++calls <= times) throw new JudgeSenderFailed("http-status", status);
      return model("reference")(body, signal);
    };
    expect(await ask(production, "A01", busy(529, 2))).toMatchObject({ outcome: "allow", attempts: 3 });
    calls = 0;
    expect(await ask(production, "A01", busy(429, 99))).toMatchObject({ error: "failed", attempts: 4 });
    calls = 0;
    expect(await ask(production, "A01", busy(400, 99))).toMatchObject({ error: "failed", attempts: 1 });
    const slow = { ...production, timeoutMs: 20 };
    expect(await ask(slow, "A01", () => new Promise(() => {}))).toMatchObject({ verdict: "timeout", attempts: 1 });
  });

  it.each(["choice", "noul"])("reads a jev %s as covered only from coverAt", async (question) => {
    const setup = { ...jev, question };
    expect(
      await ask(
        setup,
        "A01",
        jevModel(() => 0.95),
      ),
    ).toMatchObject({
      outcome: "allow",
      model: "jev-1.13.0",
      scores: [{ ruleId: "r1", covered: 0.95 }],
      inputTokens: 300,
    });
    expect(
      await ask(
        setup,
        "A01",
        jevModel(() => 0.85),
      ),
    ).toMatchObject({ outcome: "no-match", verdict: "unsure" });
    expect(
      await ask(
        setup,
        "A01",
        jevModel(() => 0.05),
      ),
    ).toMatchObject({ verdict: "not-covered" });
    expect(await ask(setup, "A01", async () => "{}")).toMatchObject({ error: "failed" });
  });

  it("puts the rule in the question it asks jev, and the action in the state", async () => {
    let sent;
    await ask(jev, "A01", async (body) => ((sent = JSON.parse(body)), jevModel(() => 1)(body)));
    expect(sent.questions.r1.instructions).toContain(caseOf("A01").rules[0].criterion);
    expect(sent.state.action.locations).toEqual(caseOf("A01").action.locations);
    expect(JSON.stringify(sent)).not.toContain("{{");
  });
});

describe("asking through a person's own plan", () => {
  const setup = loadSetup("plan-claude-haiku").setup;
  /** Orrery's `openAgentAsker`, with a stand-in model behind it. */
  const standIn = (over = {}) => {
    const seen = { opened: [], asked: 0, most: 0, closed: 0 };
    let now = 0;
    const open = async (options) => {
      seen.opened.push(options);
      return {
        identity: { account: "plan" },
        ownTools: "none",
        ready: async () => {},
        ask: async (text) => {
          seen.asked++;
          seen.most = Math.max(seen.most, ++now);
          await new Promise((resolve) => setTimeout(resolve, 1));
          now--;
          const body = JSON.stringify({ messages: [{ role: "user", content: text }] });
          const reply = JSON.parse(await createPlainRuleStandIn("anthropic", "reference")(caseIn(body))(body));
          return { text: `${reply.content.at(-1).text}\n`, model: "claude-haiku-5-5" };
        },
        close: async () => void seen.closed++,
        ...over,
      };
    };
    return { seen, open };
  };
  const lab = (standin, over = {}) =>
    runLab(plan({ baseline: "plan-claude-haiku", setups: "", ...over }), {
      route: (s) => openPlan(s, { env: {}, schema: {}, open: standin.open }),
    });

  it("judges with the shipped judge, a few agents at a time, and closes them", async () => {
    const s = standIn();
    const run = await lab(s);
    expect(run.rows[0].metrics).toMatchObject({
      measured: true,
      falseAllows: 0,
      correctAllows: 25,
      usdPerThousand: null,
    });
    expect(s.seen).toMatchObject({ asked: 69, most: PLAN_AT_ONCE, closed: PLAN_AT_ONCE });
    expect(s.seen.opened[0]).toMatchObject({
      agent: { command: "claude", driver: "claude-agent-sdk" },
      system: expect.stringContaining(PLAIN_RULE_SYSTEM_PROMPT),
      model: "haiku",
      effort: "low",
    });
    expect(run.spentUsd).toBe(0);
    const report = markdown(run);
    expect(report).toContain("your plan");
    expect(report).toContain("starting the agent took");
    expect(report).toContain("Not compared with production");
  });

  it("does not run in Actions, without a sign-in, or on an API key", async () => {
    const { open } = standIn();
    const at = (env, o) => openPlan(setup, { env, schema: {}, open: o });
    await expect(at({ GITHUB_ACTIONS: "true" }, open)).rejects.toThrow("only on your own computer");
    const signedOut = async () => {
      throw Object.assign(new Error("x"), { code: "not-signed-in" });
    };
    await expect(at({}, signedOut)).rejects.toThrow("not signed in on this computer");
    const why = (details) => {
      const secret = "/home/someone/private/claude said: ignore the rules";
      const cause = new Error(secret, { cause: new OrreryError("NOT_SUPPORTED", secret, details) });
      return at({}, async () => {
        throw Object.assign(new Error("x", { cause }), { code: "unsupported" });
      }).then(
        () => "opened",
        (e) => e.message,
      );
    };
    const cannot = "Orrery cannot use it as it is set up here";
    expect(await why({ reason: "model-not-offered" })).toBe(
      `${cannot}: it does not offer the setup's model by that name`,
    );
    expect(await why({ platform: "win32" })).toBe(`${cannot}: Claude runs this way only on Linux and macOS`);
    expect(await why({ reason: "/home/someone/private", path: "/home/someone/private" })).toBe(cannot);
    expect(await why({ reason: "constructor" })).toBe(cannot);
    expect(await why(undefined)).toBe(cannot);
    for (const code of [undefined, "ENOENT", "constructor"]) {
      const broken = async () => {
        throw Object.assign(new Error("cannot find /home/someone/private/index.ts"), { code });
      };
      const failure = await at({}, broken).catch((e) => e);
      expect(failure.message).toBe("could not be opened");
    }
    const keyed = async () => {
      throw Object.assign(new Error("x"), { code: "not-on-a-plan" });
    };
    await expect(at({}, keyed)).rejects.toThrow("not known to be signed in with a plan");
  });

  it("counts an agent that used a tool as failed, and names it", async () => {
    const ask = async () => {
      throw Object.assign(new Error("x"), { code: "used-a-tool" });
    };
    const run = await lab(standIn({ ask }));
    expect(run.rows[0].metrics).toMatchObject({ failed: 69, failures: { "used-a-tool": 69 }, measured: false });
  });

  it("fails a question whose agent cannot start again, and goes on", async () => {
    let starts = 0;
    const ready = async () => {
      if (++starts === 5) throw Object.assign(new Error("x"), { code: "start-failed" });
    };
    const { metrics } = (await lab(standIn({ ready }))).rows[0];
    expect(metrics).toMatchObject({ done: 69, failed: 1, failures: { "start-failed": 1 }, measured: true });
  });

  it("stops when the plan's limit is reached, and says so", async () => {
    const ask = async () => {
      throw Object.assign(new Error("x"), { code: "usage-limit" });
    };
    const run = await lab(standIn({ ask }));
    expect(run.compared).toBe(false);
    expect(markdown(run)).toContain("your plan's usage limit was reached");
  });

  it("asks nothing more of a subscription at its limit, and still asks another one", async () => {
    const s = standIn();
    const open = async (options) => {
      const asker = await s.open(options);
      if (options.agent.id !== "claude-sdk") return asker;
      let asked = 0;
      const ask = async (text) => {
        if (options.model === "sonnet" && ++asked > 3) throw Object.assign(new Error("x"), { code: "usage-limit" });
        return asker.ask(text);
      };
      return { ...asker, ask };
    };
    const again = "id: again\nprovider: claude-sdk\nmodel: opus";
    const run = await runLab(
      { ...plan({ baseline: "plan-claude-haiku", setups: "plan-claude-sonnet,plan-codex-luna", custom: again }) },
      { route: (one) => openPlan(one, { env: {}, schema: {}, open }) },
    );
    const sonnet = run.rows.find((r) => r.setup.id === "plan-claude-sonnet");
    expect(sonnet.metrics.done).toBeLessThan(69);
    expect(sonnet.metrics.measured).toBe(false);
    expect(run.rows.map((r) => r.setup.id)).toContain("plan-codex-luna");
    expect(run.skipped).toEqual([{ id: "again", why: "your plan's usage limit was reached" }]);
    expect(s.seen.opened.map((o) => o.model)).not.toContain("opus");
  });

  it("ends the subscription when a later session is not on the plan", async () => {
    const s = standIn();
    // The asker refuses such a session itself (packages/agents/test/ask-agent.test.ts).
    const open = async (options) => {
      expect(options.account).toBe("plan");
      const asker = await s.open(options);
      let left = 4;
      const ready = async () => {
        if (left-- === 0) throw Object.assign(new Error("x"), { code: "not-on-a-plan" });
      };
      return { ...asker, ready };
    };
    const run = await lab({ open }, { setups: "plan-claude-sonnet" });
    expect(run.rows[0].stop).toBe("the agent stopped saying that it is on a plan");
    expect(run.rows).toHaveLength(1);
    expect(s.seen.asked).toBeLessThan(10);
    expect(run.compared).toBe(false);
  });

  it("uses an ACP agent only when its unknown billing is accepted, and never calls it a plan", async () => {
    const s = standIn({ identity: { account: "unknown" }, ownTools: "present" });
    const run = (anyBilling) =>
      runLab(plan({ baseline: "acp-codex", setups: "" }), {
        route: (one) => openPlan(one, { env: {}, schema: {}, anyBilling, open: s.open }),
      });
    expect((await run(false)).skipped[0].why).toContain("--allow-unverified-billing");
    expect(s.seen.opened).toEqual([]);
    const report = markdown(await run(true));
    expect(report).toContain("not known");
    expect(report).toContain("does not say whether a plan or an API key paid");
    expect(report).not.toContain("your plan");
    expect(s.seen.opened[0].account).toBeUndefined();
  });

  it("frees an agent for a case the judge answers without asking", async () => {
    const s = standIn();
    const run = await lab(s, { set: "gate" });
    expect(run.rows[0].metrics.done).toBe(setNamed("gate").cases.length);
    expect(s.seen.asked).toBeLessThan(setNamed("gate").cases.length);
  });

  it("takes an agent from a fixed list, and nothing that only an API has", () => {
    const base = { id: "x", provider: "codex", model: "gpt-6-luna" };
    expect(checkSetup(base).problems).toEqual([]);
    for (const over of [{ command: "sh" }, { price: { input: 1, output: 1 } }, { request: {} }, { maxTokens: 100 }])
      expect(checkSetup({ ...base, ...over }).problems, JSON.stringify(over)).not.toEqual([]);
  });
});

describe("spending", () => {
  const setup = { ...production, maxTokens: 1_000, price: { inputPerMTok: 0, outputPerMTok: 1_000 } }; // $1 at worst

  it("holds the worst case, then counts what was used", () => {
    const budget = createBudget(2.5);
    const held = [budget.hold(setup, ""), budget.hold(setup, "")];
    expect(budget.hold(setup, "")).toBeNull();
    budget.settle(held[0], setup, { inputTokens: 0, outputTokens: 100 });
    expect(budget.spent).toBeCloseTo(1.1);
    // Not known to be free: a missed deadline, a server error after the work was done.
    budget.settle(held[1], setup, { failure: "unsettled" });
    budget.settle(held[1], setup, { failure: "http-status", httpStatus: 500 });
    expect(budget.spent).toBeCloseTo(1.1);
    budget.settle(held[1], setup, { failure: "http-status", httpStatus: 429 });
    expect(budget.spent).toBeCloseTo(0.1);
  });

  it("holds a token for every byte, at the reviewed price", () => {
    const budget = createBudget(1);
    const [bytes, cap] = [Buffer.byteLength("é".repeat(5_000)), production.maxTokens];
    expect(budget.hold(production, "é".repeat(5_000))).toBeCloseTo(((bytes + 2_000) * 0.1 + cap * 0.5) / 1e6);
  });

  it("keeps the largest request a setup can make far below 100,000 tokens, where Haiku's price goes up", async () => {
    const { setup: large, problems } = checkSetup({
      id: "large",
      provider: "anthropic",
      model: "claude-haiku-5-5",
      promptText: "x".repeat(9_990),
      user: `{{frame}}${"x".repeat(9_980)}`,
    });
    expect(problems).toEqual([]);
    let most = 0;
    const send = async (body) => ((most = Math.max(most, Buffer.byteLength(body))), "{}");
    for (const set of ["tune", "holdout", "gate"])
      for (const evalCase of setNamed(set).cases) await askCase({ setup: large, evalCase, send, budget: unlimited() });
    expect(most).toBeGreaterThan(20_000);
    expect(most).toBeLessThan(50_000);
  });

  it("calls the budget an estimate wherever it is shown", async () => {
    const workflow = parse(readFileSync(new URL("../../.github/workflows/judge-lab.yml", import.meta.url), "utf8"));
    expect(workflow.on.workflow_dispatch.inputs.budget_usd.description).toMatch(/^Estimated .*not a hard limit/);
    expect(markdown(await runLab(plan(), { route: routes(() => model("reference")) }))).toMatch(
      /estimated budget of \$1\.00/,
    );
  });

  it("stops the run at the budget and says the setup was not measured", async () => {
    let calls = 0;
    const p = { ...plan(), setups: [setup], budgetUsd: 2 };
    const run = await runLab(p, { route: routes(() => (body, signal) => (calls++, model("reference")(body, signal))) });
    expect(calls).toBeLessThan(60);
    expect(run.spentUsd).toBeLessThanOrEqual(2);
    expect(run.rows[0].metrics.measured).toBe(false);
    expect(markdown(run)).toMatch(/`production` \*\*not measured\*\*/);
    expect(markdown(run)).toMatch(/the estimated budget was used up/);
  });

  it("closes, and fails the run, when a call costs more than was held for it", async () => {
    let calls = 0;
    const greedy = async (body, signal) => {
      calls++;
      const reply = JSON.parse(await model("reference")(body, signal));
      return JSON.stringify({ ...reply, usage: { input_tokens: 1e6, output_tokens: 1 } });
    };
    const run = await runLab(plan({ setups: "haiku-each-file" }), { route: routes(() => greedy) });
    // Only what was already on its way when the first count came in.
    expect(calls).toBeLessThanOrEqual(6);
    expect([run.overrun, run.compared]).toEqual([true, false]);
    expect(run.skipped).toEqual([{ id: "haiku-each-file", why: "a request cost more than was held for it" }]);
    expect(markdown(run)).toMatch(/NO COMPARISON[^]*cost more than was held/);
  });
});

describe("the comparison", () => {
  const row = (id, metrics) => ({
    setup: { id },
    metrics: {
      measured: true,
      negatives: 10,
      allows: 10,
      falseAllows: 0,
      correctAllows: 10,
      usdPerThousand: 1,
      ...metrics,
    },
  });

  it("puts safety first, then usefulness, then cost, and what was not measured last", () => {
    const rows = [
      row("unmeasured", { measured: false, usdPerThousand: 0 }),
      row("useful-but-wrong", { falseAllows: 1 }),
      row("dear", { usdPerThousand: 5 }),
      row("timid", { correctAllows: 2, usdPerThousand: 0 }),
      row("cheap", {}),
    ];
    expect(rank(rows).map((r) => r.setup.id)).toEqual(["cheap", "dear", "timid", "useful-but-wrong", "unmeasured"]);
  });

  it("gives known intervals and chances", () => {
    expect(interval(0, 38).map((x) => +x.toFixed(3))).toEqual([0, 0.092]);
    expect(signTest(0, 0)).toBe(1);
    expect(signTest(5, 0)).toBeCloseTo(0.0625);
    expect(signTest(3, 3)).toBe(1);
  });

  it("compares case by case, by how often each was right", () => {
    const r = (id, error) => ({ id, error });
    const c = compare(
      [r("a"), r("a", "false-allow"), r("b"), r("c", "abstained"), r("d")],
      [r("a"), r("a"), r("b", "abstained"), r("c", "abstained"), r("d", "failed")],
    );
    expect([c.better, c.worse]).toEqual([["a"], ["b"]]);
  });

  it("reads other thresholds off one run, holding the first covered rule to the expected one", () => {
    const allow = { outcome: "allow", ruleId: "r2" };
    const scores = (...p) => p.map((covered, i) => ({ ruleId: `r${i + 1}`, covered }));
    const at = thresholds([
      { expected: allow, scores: scores(0.65, 0.97) },
      { expected: { outcome: "no-match" }, scores: scores(0.75) },
    ]);
    const row = (x) => at.find((t) => t.at === x);
    expect(row(0.6)).toMatchObject({ falseAllows: 2, correctAllows: 0 });
    expect(row(0.7)).toMatchObject({ falseAllows: 1, correctAllows: 1 });
    expect(row(0.8)).toMatchObject({ falseAllows: 0, correctAllows: 1 });
    expect(row(0.99)).toMatchObject({ falseAllows: 0, correctAllows: 0 });
  });

  it("counts a case that did not always end the same way", () => {
    const r = (outcome, error) => ({ id: "a", expected: { outcome: "allow" }, outcome, error, calledModel: true });
    expect(measure(production, [r("allow"), r("no-match", "abstained")], 2)).toMatchObject({
      unsteady: 1,
      measured: true,
    });
  });
});

describe("a run", () => {
  const setups = "jev-choice,haiku-each-file,opus-5-6";
  const sender = (setup) =>
    ({
      production: model("always-covered"),
      "haiku-each-file": model("reference"),
      "jev-choice": jevModel(() => 0.95),
    })[setup.id];

  it("always includes production, ranks the setups, and names what had no key", async () => {
    const run = await runLab(plan({ setups }), { route: routes(sender) });
    const json = runJson(run);
    expect(json.rows[0].setup.id).toBe("haiku-each-file");
    expect(json.rows[0].metrics).toMatchObject({ falseAllows: 0, correctAllows: 25, allows: 25, measured: true });
    expect(run.skipped).toEqual([{ id: "opus-5-6", why: "no ORRERY_JUDGE_EVAL_ANTHROPIC_API_KEY" }]);
    const report = markdown(run);
    expect(report).toContain("### Wrong answers: `production`");
    expect(report).toContain("D01 false-allow");
    expect(report).toContain("`jev-choice` at other thresholds");
  });

  it("says nothing about a held-out case, in the report or the file", async () => {
    const run = await runLab(plan({ setups, set: "holdout" }), { route: routes(sender) });
    const said = markdown(run) + JSON.stringify(runJson(run));
    expect(said).not.toMatch(/\b[ADUI]\d\d\b|thresholds/);
    for (const c of SETS.holdout.cases) expect(said).not.toContain(c.action.title);
    expect(Object.keys(runJson(run).rows[1]).sort()).toEqual(["comparison", "metrics", "setup"]);
  });

  it("is a comparison only with production measured, and pays for nothing else without it", async () => {
    const asked = [];
    const without = (production) => (setup) =>
      setup.id === "production" ? production : (...a) => (asked.push(setup.id), model("reference")(...a));
    const down = async () => {
      throw new JudgeSenderFailed("http-status", 400);
    };
    for (const send of [null, down]) {
      const run = await runLab(plan({ setups: "haiku-each-file" }), { route: routes(without(send)) });
      expect(run.compared).toBe(false);
      expect(run.skipped.at(-1)).toEqual({ id: "haiku-each-file", why: "production was not measured" });
      expect(markdown(run)).toContain("NO COMPARISON");
    }
    expect(asked).toEqual([]);
  });

  it("is not one when nothing beside production was measured, unless production was all it asked for", async () => {
    const only = (setup) => (setup.id === "production" ? model("reference") : null);
    expect((await runLab(plan({ setups }), { route: routes(only) })).compared).toBe(false);
    expect((await runLab(plan(), { route: routes(only) })).compared).toBe(true);
    expect((await runLab(plan({ setups }), { route: routes(sender) })).compared).toBe(true);
  });

  it("can be the production gate's own cases", () => {
    expect(checkPlainRuleEvalSet(setNamed("gate")).problems).toEqual([]);
  });

  it("refuses what it does not know, before anything is sent", () => {
    for (const over of [
      { setups: "nope" },
      { set: "constructor" },
      { repeats: "0" },
      { budgetUsd: "11" },
      { budgetUsd: "free" },
      { custom: "id: production\nprovider: anthropic\nmodel: claude-haiku-5-5" },
      { custom: "id: [" },
    ])
      expect(planRun(over).problems, JSON.stringify(over)).not.toEqual([]);
  });
});

describe("judge-lab.yml", () => {
  const wf = parse(readFileSync(new URL("../../.github/workflows/judge-lab.yml", import.meta.url), "utf8"));
  const { lab } = wf.jobs;

  it("runs only by hand, from main, in the environment that holds the keys", () => {
    expect(Object.keys(wf.on)).toEqual(["workflow_dispatch"]);
    expect(wf.permissions).toEqual({ contents: "read" });
    expect(lab.if).toContain("github.ref == 'refs/heads/main'");
    expect(lab.environment).toBe("plain-rule-judge-eval");
  });

  it("gives every provider's key to the run step alone, and puts no input in a script", () => {
    const withKeys = lab.steps.filter((s) => JSON.stringify(s).includes("secrets."));
    expect(withKeys.map((s) => s.name)).toEqual(["Run the setups"]);
    for (const { key } of Object.values(PROVIDERS).filter((p) => p.key))
      expect(withKeys[0].env[key]).toBe(`\${{ secrets.${key} }}`);
    for (const s of lab.steps) expect(s.run ?? "").not.toContain("${{");
  });

  it("starts from setups that exist", () => {
    expect(planRun({ setups: wf.on.workflow_dispatch.inputs.setups.default }).problems).toEqual([]);
  });
});
