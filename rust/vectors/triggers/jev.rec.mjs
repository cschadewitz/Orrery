// What a `custom:jev-eval` step does with a node, its inputs and a provider's answer: the outcome, the
// artifact it records, what it asks the provider and what it logs. And what the validator says of a node.
import { OrreryError } from "@orrery/core";
import { jevEvalExecutor } from "../../../packages/integrations/src/jev/executor.ts";
import { JevProviderError } from "../../../packages/integrations/src/jev/types.ts";

const questions = {
  conflict: {
    type: "choice",
    instructions: "Do the implementation summary and the test report contradict each other?",
    criteria: {
      none: "The two agree on what was built and tested.",
      minor: { summary: "They differ on details", weight: 0.5 },
      major: "One claims something the other denies.",
    },
  },
  coverage: {
    type: "score",
    instructions: "How much of the acceptance criteria does the implementation summary address?",
    criteria: ["None of them", "Some of them", "All of them"],
  },
  tested: {
    type: "noul",
    instructions: "Does the test report say the acceptance criteria were exercised by tests?",
    criteria: { true: "Names tests for the criteria", false: "Does not mention them" },
  },
};
const node = {
  type: "custom:jev-eval",
  model: "jev-1.13.0",
  inputs: [{ kind: "implementation" }, { name: "testReport", as: "report" }, { kind: "review", required: false }],
  context: { acceptance: "1. A button. 2. é" },
  rubric: { id: "test/shadow", version: 2 },
  questions,
};
const body = {
  model: "jev-1.13.0",
  answers: {
    conflict: {
      type: "choice",
      choice: "none",
      probabilities: { none: 0.9, minor: 0.08, major: 0.02 },
      confidence: 0.85,
    },
    coverage: {
      score: 1.6,
      probabilities: { 0: 0.0, 1: 0.4, 2: 0.6 },
      confidence: 0.4,
      legend: { 0: "None of them", 1: 1.5, 2: null },
    },
    tested: { type: "noul", noul: 0.93 },
  },
  usage: { input_tokens: 512, output_tokens: 12.5 },
};
const artifact = (id, name, kind, content) => ({
  id,
  name,
  kind,
  content,
  version: 1,
  contentHash: "0123456789abcdef".repeat(4),
  size: content.length,
});
const resolved = [
  artifact("art_1", "implementation", "implementation", "Added the export button."),
  artifact("art_2", "testReport", "test-report", "covers it, “quoted”."),
  null,
];
const step = (name, over = {}, nodeOver = {}) => ({
  name,
  input: { node: { ...node, ...nodeOver }, resolved, answer: { body }, options: {}, ...over },
});
const throws = (message, retryable, status) => ({ provider: { message, retryable, status } });
const without = (key) => ({ ...node, [key]: undefined });

async function run({ node, resolved, answer, options }) {
  const cancel = new AbortController();
  const out = { asked: [], recorded: [], logs: [] };
  const provider = {
    async evaluate(request, { signal }) {
      out.asked.push(request);
      if (answer.cancel) cancel.abort(new Error("run cancelled"));
      if (answer.cancel || answer.hangs) {
        await new Promise((_, reject) => {
          if (signal.aborted) reject(signal.reason);
          signal.addEventListener("abort", () => reject(signal.reason));
        });
      }
      if (answer.provider)
        throw new JevProviderError(answer.provider.message, answer.provider.retryable, answer.provider.status);
      if (answer.orrery) throw new OrreryError(...answer.orrery);
      if (answer.error) throw new Error(answer.error);
      return answer.body;
    },
  };
  const log = (level) => (message, fields) => out.logs.push([level, message, fields]);
  const ctx = {
    node,
    nodeId: "jev",
    run: { id: "run_1" },
    signal: cancel.signal,
    clock: { isoNow: () => "2026-01-01T00:00:00.000Z" },
    logger: { info: log("info"), warn: log("warn") },
    async resolveInputs() {
      if (resolved.orrery) throw new OrreryError(...resolved.orrery);
      return resolved.map((a) => a ?? undefined);
    },
    render: async (text) => text,
    async recordArtifact(spec, content, extra) {
      out.recorded.push({ kind: spec.kind, name: spec.name, path: spec.path, content, parents: extra.parents });
      return { id: "art_9" };
    },
  };
  const { ownProvider = true, ...rest } = options;
  const executor = jevEvalExecutor({ env: {}, ...(ownProvider ? { provider } : {}), ...rest });
  // `AbortSignal.timeout` does not keep Node running.
  const awake = setInterval(() => {}, 1000);
  try {
    out.outcome = await executor.execute(ctx);
  } catch (error) {
    out.thrown = error.message;
  } finally {
    clearInterval(awake);
  }
  return out;
}

export default {
  step: {
    run,
    cases: [
      step("answers"),
      step("answers without a model or usage", { answer: { body: { answers: body.answers } } }),
      step("another kind and name, no context", {}, { context: undefined, produces: { kind: "verdict", name: "v" } }),
      step("a rubric version in words", {}, { rubric: { id: "r", version: "2026-01" } }),
      step("an alias twice", {}, { inputs: [{ kind: "a", as: "x" }, { kind: "b", as: "x" }, { fromNode: "n" }] }),
      step("answers that were not asked for", { answer: { body: { answers: { extra: 1 } } } }),
      step("another model", { answer: { body: { ...body, model: "jev-1.14.0" } } }),
      step("another model, repeatable", { answer: { body: { ...body, model: "x" } } }, { repeatable: true }),
      step("another model, recorded", { answer: { body: { ...body, model: "x" } } }, { onError: "record" }),
      step("a busy provider", { answer: throws("HTTP 429", true, 429) }),
      step("a busy provider, repeatable", { answer: throws("HTTP 429", true, 429) }, { repeatable: true }),
      step("a busy provider, not repeatable", { answer: throws("HTTP 429", true, 429) }, { repeatable: false }),
      step("a refused key", { answer: throws("HTTP 401: Missing or invalid API key", false, 401) }),
      step("no network", { answer: throws("request failed: fetch failed", true) }),
      step("a provider error, recorded", { answer: throws("HTTP 529", true, 529) }, { onError: "record" }),
      step("a plain error", { answer: { error: "scripted provider has no more answers" } }),
      step("an error of Orrery's", { answer: { orrery: ["NOT_SUPPORTED", "no", { why: "because" }] } }),
      step("too much state", {}, { maxStateChars: 40 }),
      step("too much state, recorded", {}, { maxStateChars: 40, onError: "record" }),
      step("a missing input", { resolved: { orrery: ["ARTIFACT_MISSING", "no 'review'", { kind: "review" }] } }),
      step("no answer in time", { answer: { hangs: true } }, { timeoutMs: 5 }),
      step("no answer in time, recorded", { answer: { hangs: true } }, { timeoutMs: 5, onError: "record" }),
      step("a time no timer holds", { answer: { hangs: true } }, { timeoutMs: 2 ** 31 }),
      step("a time out of range", {}, { timeoutMs: 2 ** 32 }),
      step("a time far out of range, recorded", {}, { timeoutMs: 1_234_567_890_123, onError: "record" }),
      step("a cancelled run", { answer: { cancel: true } }),
      step("no model", {}, { model: undefined }),
      step("no model, recorded", {}, { model: undefined, onError: "record" }),
      step("an empty model", { options: { env: { ORRERY_JEV_MODEL: "" } } }, { model: undefined }),
      step("the plugin's model", { options: { model: "jev-1.13.0" } }, { model: undefined }),
      step("the environment's model", { options: { env: { ORRERY_JEV_MODEL: "jev-1.13.0" } } }, { model: undefined }),
      step("the plugin's model is an alias", { options: { model: "jev-latest" } }, { model: undefined }),
      step(
        "an alias is never recorded",
        { options: { model: "jev-preview" } },
        { model: undefined, onError: "record" },
      ),
      step("no key", { options: { ownProvider: false } }),
      step("no key, recorded", { options: { ownProvider: false } }, { onError: "record" }),
      step("an alias on the node", {}, { model: "jev-latest", maxAttempts: 3 }),
      step("a node with many mistakes", {}, { rubric: undefined, inputs: [], extra: 1, onError: "record" }),
    ],
  },
  validate: {
    run: (node) => jevEvalExecutor({ env: {} }).validate(node),
    cases: [
      { name: "good", input: node },
      { name: "every field", input: { ...node, name: "n", description: "d", maxAttempts: 2, meta: { x: 1 } } },
      { name: "no rubric", input: without("rubric") },
      { name: "no questions", input: { ...node, questions: {} } },
      { name: "no inputs", input: { ...node, inputs: [] } },
      { name: "an alias", input: { ...node, model: "jev-latest" } },
      { name: "an empty model", input: { ...node, model: "" } },
      { name: "a field it does not have", input: { ...node, models: "jev-1.13.0" } },
      { name: "a question of no type", input: { ...node, questions: { q: { type: "text", instructions: "?" } } } },
      { name: "a question id with a space", input: { ...node, questions: { "no way": questions.tested } } },
      {
        name: "an option id with a space",
        input: { ...node, questions: { q: { ...questions.conflict, criteria: { a: "A", "no way": "B" } } } },
      },
      {
        name: "one option",
        input: { ...node, questions: { q: { ...questions.conflict, criteria: { a: "A" } } } },
      },
      { name: "one level", input: { ...node, questions: { q: { ...questions.coverage, criteria: ["low"] } } } },
      { name: "context that is not text", input: { ...node, context: { a: 1 } } },
      { name: "numbers out of range", input: { ...node, maxStateChars: 0, timeoutMs: 1.5, maxAttempts: -1 } },
      { name: "an unknown onError", input: { ...node, onError: "ignore" } },
    ],
  },
};
