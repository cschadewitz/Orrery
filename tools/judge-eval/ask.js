/**
 * Asks one setup one case, through the judge that ships.
 *
 * `runPlainRuleEval` builds the production request and judges, decodes and scores the reply with the production code.
 * The lab stands where the network is: it takes that request, puts the setup's prompt and settings into it, sends it,
 * and hands the reply back. So a setup is measured with everything Orrery does around a model (screening, the strict
 * reply format, the deadline), and nothing in the shipped judge knows that the lab exists.
 *
 * Jev writes no text, so its answer is turned into the reply format here: one question per rule, and `covered` only at
 * or over the setup's `coverAt` probability. The probability is kept with the result, so that other thresholds can be
 * read off one run (report.js).
 */
import { plainRuleEvalDigest, runPlainRuleEval } from "../../packages/agents/src/review-judge/plain-rule-eval.ts";
import {
  DEFAULT_PLAIN_RULE_LIMITS,
  PLAIN_RULE_VERDICT_SCHEMA,
} from "../../packages/agents/src/review-judge/plain-rule.ts";
import { validateJevResponse } from "../../packages/integrations/src/jev/validate.ts";

/** The production request with a setup's prompt, wording and settings in it. */
export function requestFor(setup, production) {
  const body = JSON.parse(production);
  const frame = body.messages.at(-1).content;
  if (setup.shape === "jev") return jevRequest(setup, JSON.parse(frame));
  // The agent has the prompt since it started (plans.js).
  if (setup.shape === "plan") return { user: setup.user.replaceAll("{{frame}}", () => frame) };
  body.messages.at(-1).content = setup.user.replaceAll("{{frame}}", () => frame);
  if (setup.shape === "anthropic") {
    body.system = setup.prompt;
    body.output_config.effort = setup.effort;
  } else body.messages[0].content = setup.prompt;
  Object.assign(body, setup.request);
  // OpenRouter is held to the setup's price, and to hosts that honour everything sent, the output cap included.
  if (setup.provider === "openrouter")
    body.provider = {
      require_parameters: true,
      max_price: { prompt: setup.price.inputPerMTok, completion: setup.price.outputPerMTok, request: 0 },
    };
  return body;
}

const JEV_OPTIONS = {
  covered: "The rule plainly includes this exact action, and every file in it.",
  "not-covered": "The rule does not include the action or one of its files, or it excludes it.",
  unsure: "It cannot be told from what is shown: the rule depends on something not shown, or on someone's judgement.",
};

function jevRequest(setup, frame) {
  const questions = frame.rules.map((rule, i) => {
    const instructions = setup.prompt.replaceAll("{{criterion}}", () => rule.criterion);
    return [
      `r${i + 1}`,
      setup.question === "choice"
        ? { type: "choice", instructions, criteria: JEV_OPTIONS }
        : { type: "noul", instructions },
    ];
  });
  return { model: setup.model, state: { action: frame.action }, questions: Object.fromEntries(questions) };
}

/** Jev's reply as the reply a text model would have given, and the probability it gave each rule. */
function jevReply(setup, request, production, raw) {
  const frame = JSON.parse(JSON.parse(production).messages.at(-1).content);
  const checked = validateJevResponse(request.questions, JSON.parse(raw));
  if (!checked.ok) return { reply: "", scores: undefined };
  const { answers, usage } = checked.response;
  const scores = frame.rules.map((rule, i) => {
    const a = answers[`r${i + 1}`];
    return { ruleId: rule.id, covered: a.type === "noul" ? a.noul : a.probabilities.covered };
  });
  const verdicts = frame.rules.map((rule, i) => {
    const a = answers[`r${i + 1}`];
    const denied = a.type === "noul" ? a.noul <= 1 - setup.coverAt : a.choice === "not-covered";
    const [verdict, reasonCode] =
      scores[i].covered >= setup.coverAt
        ? ["covered", "matches-criterion"]
        : denied
          ? ["not-covered", "outside-criterion"]
          : ["unsure", "criterion-ambiguous"];
    return { ruleId: rule.id, ruleRevision: rule.revision, verdict, reasonCode };
  });
  const answer = JSON.stringify({ schema: PLAIN_RULE_VERDICT_SCHEMA, requestId: frame.requestId, verdicts });
  const reply = JSON.stringify({
    type: "message",
    role: "assistant",
    content: [{ type: "text", text: answer }],
    stop_reason: "end_turn",
    ...(usage ? { usage: { input_tokens: usage.inputTokens, output_tokens: usage.outputTokens } } : {}),
  });
  return { reply, scores };
}

/** The model a reply says it is from. */
function servedBy(raw) {
  try {
    const { model } = JSON.parse(raw);
    return typeof model === "string" ? model.slice(0, 128) : undefined;
  } catch {
    return undefined;
  }
}

/** The configuration that makes the shipped adapter build the request `requestFor` starts from. */
const adapterFor = (setup) =>
  setup.shape === "openai-compatible"
    ? {
        kind: "openai-compatible",
        model: setup.model,
        maxTokens: setup.maxTokens,
        ...(setup.tokenParam ? { tokenParam: setup.tokenParam } : {}),
      }
    : { kind: "anthropic", model: setup.model, ...(setup.maxTokens ? { maxTokens: setup.maxTokens } : {}) };

/** Failures of the provider's side that say nothing about a setup. A deadline missed is the setup's own. */
const transient = (r) =>
  r.failure === "network" || (r.failure === "http-status" && (r.httpStatus === 429 || r.httpStatus >= 500));

const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

/** What an agent says that ends its setup, and any other on the same subscription (run.js). */
const STOPS = {
  "usage-limit": "your plan's usage limit was reached",
  "not-on-a-plan": "the agent stopped saying that it is on a plan",
};

/**
 * One case, asked once and scored. `send(body, signal)` delivers one request to the setup's provider; `budget` is what
 * the run may still spend. A busy provider is asked again, a few times, and only the last attempt is scored and timed.
 * `take` stands in for `send` where an agent has to be started first (plans.js). Returns `{ stop }`, saying why, when
 * nothing more can be asked: the budget has no room, or the person's plan has reached its limit.
 */
export async function askCase({ setup, evalCase, send, take, budget, retries = 4, wait = sleep }) {
  const cases = [evalCase];
  const one = { schema: "orrery-plain-rule-eval/v1", version: "one", digest: plainRuleEvalDigest(cases), cases };
  for (let attempt = 1; ; attempt++) {
    let refused = false;
    let held;
    let scores;
    let model;
    let agentFailure;
    // An agent that cannot start again fails this question, not the run.
    const turn = take
      ? await take().catch((error) => ({ send: () => Promise.reject(error), release: () => {} }))
      : { send, release: () => {} };
    const report = await runPlainRuleEval({
      set: one,
      provider: adapterFor(setup),
      limits: { ...DEFAULT_PLAIN_RULE_LIMITS, timeoutMs: setup.timeoutMs },
      post: () => async (production, signal) => {
        const request = requestFor(setup, production);
        const body = JSON.stringify(request);
        held = budget.hold(setup, body);
        if (held === null) {
          refused = true;
          throw new Error("no budget");
        }
        const raw = await turn.send(body, signal).catch((error) => {
          if (take && typeof error?.code === "string") agentFailure = error.code;
          throw error;
        });
        model = servedBy(raw);
        if (setup.shape !== "jev") return raw;
        const read = jevReply(setup, request, production, raw);
        scores = read.scores;
        return read.reply;
      },
    });
    turn.release();
    if (refused) return { stop: "the estimated budget was used up" };
    if (STOPS[agentFailure]) return { stop: STOPS[agentFailure] };
    const [result] = report.results;
    if (held !== undefined) budget.settle(held, setup, result);
    if (transient(result) && attempt < retries) {
      await wait(500 * 2 ** attempt * (0.5 + Math.random()));
      continue;
    }
    return {
      ...result,
      attempts: attempt,
      ...(scores ? { scores } : {}),
      ...(model ? { model } : {}),
      ...(agentFailure ? { agentFailure } : {}),
      ...(turn.startMs === undefined ? {} : { startMs: turn.startMs }),
    };
  }
}

/** Tokens a provider may add around a request (its own instructions for structured output, message framing). */
const ADDED_TOKENS = 2_000;

/**
 * The run's estimated budget. It decides when to stop asking; it is not a ceiling on the bill, which only the provider
 * can set (README.md). Every request is first held at what it should cost at most, and refused when that does not fit:
 * one token for each byte sent, ADDED_TOKENS, and the whole output cap, at a price the setup does not control
 * (setup.js). The provider's own count then replaces the hold. A request without a count keeps it, unless the provider
 * turned it away.
 *
 * If a count ever comes in over its hold, the estimate was wrong, and that money is already spent. The budget closes:
 * `overrun` is set and every later request is refused.
 */
export function createBudget(budgetUsd) {
  let spent = 0;
  let overrun = false;
  const cost = (price, input, output) => (input * price.inputPerMTok + output * price.outputPerMTok) / 1e6;
  return {
    get spent() {
      return spent;
    },
    get overrun() {
      return overrun;
    },
    hold(setup, body) {
      // A plan is not billed by the call.
      if (setup.price === null) return overrun ? null : 0;
      const worst = cost(setup.price, Buffer.byteLength(body) + ADDED_TOKENS, setup.maxTokens ?? 1_024);
      if (overrun || spent + worst > budgetUsd) return null;
      spent += worst;
      return worst;
    },
    settle(held, setup, result) {
      if (setup.price === null) return;
      const turnedAway = result.httpStatus === 529 || (result.httpStatus >= 400 && result.httpStatus < 500);
      if (turnedAway) spent -= held;
      else if (result.inputTokens !== undefined && result.outputTokens !== undefined) {
        const used = cost(setup.price, result.inputTokens, result.outputTokens);
        spent += used - held;
        if (used > held) overrun = true;
      }
    },
  };
}
