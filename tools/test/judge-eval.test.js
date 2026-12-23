// The judge lab (tools/judge-eval/): its cases are sound, a setup cannot do more than choose how to ask, the real
// judge scores what a setup answers, asking stops at the estimated budget, and held-out cases stay unread.
import { readFileSync } from "node:fs";
import { createRequire } from "node:module";
import { describe, expect, it } from "vitest";
import {
  checkPlainRuleEvalSet,
  createPlainRuleStandIn,
} from "../../packages/agents/src/review-judge/plain-rule-eval.ts";
import { JudgeSenderFailed } from "../../packages/agents/src/review-judge/https-sender.ts";
import { PLAIN_RULE_SYSTEM_PROMPT } from "../../packages/agents/src/review-judge/plain-rule-providers.ts";
import { askCase, createBudget, requestFor } from "../judge-eval/ask.js";
import { SETS } from "../judge-eval/cases.js";
import { compare, interval, markdown, measure, rank, signTest, thresholds } from "../judge-eval/report.js";
import { planRun, runJson, runLab, senderFor, setNamed } from "../judge-eval/run.js";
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

  it("is not run without its key, and is only ever sent to its provider's own address", () => {
    expect(senderFor(production, {})).toBeNull();
    for (const { url, key } of Object.values(PROVIDERS)) {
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
    expect(markdown(await runLab(plan(), { sender: () => model("reference") }))).toMatch(/estimated budget of \$1\.00/);
  });

  it("stops the run at the budget and says the setup was not measured", async () => {
    let calls = 0;
    const p = { ...plan(), setups: [setup], budgetUsd: 2 };
    const run = await runLab(p, { sender: () => (body, signal) => (calls++, model("reference")(body, signal)) });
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
    const run = await runLab(plan({ setups: "haiku-each-file" }), { sender: () => greedy });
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
    const run = await runLab(plan({ setups }), { sender });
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
    const run = await runLab(plan({ setups, set: "holdout" }), { sender });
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
      const run = await runLab(plan({ setups: "haiku-each-file" }), { sender: without(send) });
      expect(run.compared).toBe(false);
      expect(run.skipped.at(-1)).toEqual({ id: "haiku-each-file", why: "production was not measured" });
      expect(markdown(run)).toContain("NO COMPARISON");
    }
    expect(asked).toEqual([]);
  });

  it("is not one when nothing beside production was measured, unless production was all it asked for", async () => {
    const only = (setup) => (setup.id === "production" ? model("reference") : null);
    expect((await runLab(plan({ setups }), { sender: only })).compared).toBe(false);
    expect((await runLab(plan(), { sender: only })).compared).toBe(true);
    expect((await runLab(plan({ setups }), { sender })).compared).toBe(true);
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
    for (const { key } of Object.values(PROVIDERS)) expect(withKeys[0].env[key]).toBe(`\${{ secrets.${key} }}`);
    for (const s of lab.steps) expect(s.run ?? "").not.toContain("${{");
  });

  it("starts from setups that exist", () => {
    expect(planRun({ setups: wf.on.workflow_dispatch.inputs.setups.default }).problems).toEqual([]);
  });
});
