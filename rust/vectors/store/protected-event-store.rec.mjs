// What the public log keeps of an event whose original is sealed.
import {
  InMemoryEventStore,
  InMemoryExecutionStore,
  ProtectedEventStore,
  executionEvents,
} from "../../../packages/store/src/index.js";
import { OrreryEventSchema } from "@orrery/core";

const run = "run_01JD0000000000000000000001";

/** Text a schema may ask for, tried in turn after plain words. */
const SHAPED = [
  "0b6f3c1e-4a1d-4c7e-9a52-2d6f0f8f9a11",
  "run_01JD0000000000000000000000",
  "step_01JD0000000000000000000000",
  "a".repeat(64),
  `sha256:${"b".repeat(64)}`,
  "2026-11-22T00:00:00.000Z",
  "https://example.test/a",
  "daemon/alpha",
  "run.before",
  "hd_01JD0000000000000000000000",
];

/** A value that `schema` accepts, from the schema alone. Its words are few, so that secrets meet them. */
function valueOf(schema, { random, words }, depth = 0) {
  const pick = (all) => all[Math.floor(random() * all.length)];
  const again = (inner) => valueOf(inner, { random, words }, depth + 1);
  const accepted = (candidates) => candidates.find((candidate) => schema.safeParse(candidate).success);
  const def = schema._zod.def;
  switch (def.type) {
    case "string":
      return accepted([pick(words), pick(words) + " and " + pick(words), ...SHAPED]) ?? pick(words);
    case "number":
      return accepted([Math.floor(random() * 4), 1, 0]) ?? 1;
    case "boolean":
      return random() < 0.5;
    case "null":
      return null;
    case "literal":
      return pick(def.values);
    case "enum":
      return pick(Object.values(def.entries));
    case "optional":
      return random() < (depth > 6 ? 0.2 : 0.6) ? again(def.innerType) : undefined;
    case "nullable":
      return random() < 0.7 ? again(def.innerType) : null;
    case "default":
    case "prefault":
    case "readonly":
    case "catch":
    case "nonoptional":
      return again(def.innerType);
    case "lazy":
      return again(def.getter());
    case "pipe":
      return again(def.in._zod.def.type === "transform" ? def.out : def.in);
    case "union":
      return again(pick(def.options));
    case "array":
      return Array.from({ length: 1 + Math.floor(random() * 2) }, () => again(def.element));
    case "record":
      return Object.fromEntries(
        Array.from({ length: 1 + Math.floor(random() * 2) }, () => [again(def.keyType), again(def.valueType)]),
      );
    case "object": {
      const fields = Object.entries(def.shape).map(([name, inner]) => [name, again(inner)]);
      return Object.fromEntries(fields.filter(([, value]) => value !== undefined));
    }
    case "unknown":
    case "any":
      return pick([
        pick(words),
        7,
        true,
        null,
        { [pick(words)]: pick(words), list: [pick(words), 1.5, false] },
        [pick(words), { nested: { [pick(words)]: 7 } }],
      ]);
    default:
      throw new Error(`no value for a ${def.type}`);
  }
}

const TYPES = OrreryEventSchema._zod.def.options.map((option) => ({
  type: option._zod.def.shape.type._zod.def.values[0],
  payload: option._zod.def.shape.payload,
}));

/** An event of this type which the schema accepts, in the schema's order. */
function eventOf({ type, payload }, given) {
  for (let tries = 0; tries < 200; tries++) {
    const event = { id: "evt", seq: 0, at: "now", runId: run, type, payload: valueOf(payload, given) };
    const parsed = OrreryEventSchema.safeParse(event);
    if (parsed.success) return { type, runId: run, payload: parsed.data.payload };
  }
  throw new Error(`no ${type} was accepted`);
}

const WORDS = ["alpha", "beta secret", "gamma", "none", "delta-secret"];

export default {
  append: {
    run: async ({ inputs, before, event }) => {
      const execution = new InMemoryExecutionStore();
      const log = new InMemoryEventStore();
      const events = new ProtectedEventStore(log, execution);
      if (inputs) await execution.putInputs(inputs);
      for (const earlier of before) await events.append(earlier);
      const { executionPayloadRef, payload } = OrreryEventSchema.parse(await events.append(event));
      const [restored] = await executionEvents((await events.read(run)).slice(-1), execution);
      return {
        payload,
        sealed: executionPayloadRef !== undefined,
        restored: OrreryEventSchema.parse(restored).payload,
      };
    },
    *cases({ random }) {
      for (const own of TYPES)
        for (let i = 0; i < 12; i++) {
          const event = eventOf(own, { random, words: WORDS });
          const secrets = [
            ["beta secret", "delta-secret"],
            [{ token: "alpha", deep: ["gamma", 7] }, true],
            ["none", 1, 0, false],
            [],
          ][i % 4];
          const before =
            event.type === "human.answered"
              ? [
                  {
                    type: "human.requested",
                    runId: run,
                    payload: {
                      stepRunId: event.payload.stepRunId,
                      requestId: random() < 0.5 ? event.payload.requestId : "another",
                      kind: "question",
                      question: "Go on?",
                      options: [{ id: random() < 0.5 ? event.payload.answer : "other", label: "Go" }],
                      context: {},
                    },
                  },
                ]
              : [];
          const sensitiveNames = i % 3 === 0 ? ["itemWorkflow", "alpha"] : [];
          const inputs = {
            runId: run,
            workflowId: "w",
            workflowVersion: "1",
            vars: { alpha: "gamma", greeting: "beta secret, hello", itemWorkflow: "alpha" },
            sensitiveNames,
            secrets,
          };
          yield { name: `${own.type} ${i}`, input: { inputs: i === 11 ? null : inputs, before, event } };
        }
      // A value of one or two characters meets ids, fixed words and counters as well.
      for (const own of TYPES)
        for (const [i, secrets] of [["a"], ["e", 1], ["n", "o", true], ["r_", "in", 0]].entries()) {
          const event = eventOf(own, { random, words: WORDS });
          const inputs = { runId: run, workflowId: "w", workflowVersion: "1", vars: {}, sensitiveNames: [], secrets };
          yield { name: `${event.type} short ${i}`, input: { inputs, before: [], event } };
        }
    },
  },
};
