// A refused turn's offer, question and notice, from packages/agents/src/claude-sdk/refusal-fallback.ts.
// A form is recorded as its schema reads it, which puts the keys in the schema's order.
import { ElicitationFormSchema } from "@orrery/core";
import {
  refusalFallbackChoice,
  refusalFallbackForm,
  refusalFallbackNotice,
  refusalFallbackOptInChoice,
  refusalFallbackOptInForm,
} from "../../../packages/agents/src/claude-sdk/refusal-fallback.js";

const both = { originalModel: "claude-a", fallbackModel: "claude-b" };

export default {
  form: {
    run: ({ payload }) => {
      const { form, ...rest } = refusalFallbackForm(payload);
      return { ...rest, ...(form ? { form: ElicitationFormSchema.parse(form) } : {}) };
    },
    cases: [
      undefined,
      null,
      "text",
      [both],
      {},
      { originalModel: "claude-a" },
      { originalModel: " \u0007", fallbackModel: "claude-b" },
      both,
      { ...both, guidanceText: "Try\nagain\u202e.", servedNotice: { text: "Served elsewhere." } },
      { ...both, guidanceText: 7, servedNotice: ["x"] },
      {
        ...both,
        originalModel: "m".repeat(300),
        guidanceText: "g".repeat(5000),
        servedNotice: { text: "s".repeat(5000) },
      },
      {
        originalModel: "a".repeat(200),
        fallbackModel: "b".repeat(200),
        guidanceText: "🐋".repeat(1500),
        servedNotice: { text: "n".repeat(2000) },
      },
    ].map((payload) => ({ input: { payload } })),
  },
  "opt-in": {
    run: ({ agentId, fallback }) => ElicitationFormSchema.parse(refusalFallbackOptInForm(agentId, fallback)),
    cases: [
      { input: { agentId: "claude", fallback: "claude-b" } },
      { input: { agentId: "\u0000", fallback: "claude-b" } },
      { input: { agentId: "a".repeat(400), fallback: "b".repeat(9000) } },
    ],
  },
  choice: {
    run: ({ answer }) => ({ optIn: refusalFallbackOptInChoice(answer), retry: refusalFallbackChoice(answer) }),
    cases: [
      undefined,
      { action: "decline" },
      { action: "accept", content: {} },
      { action: "accept", content: { choice: "turn_on" } },
      { action: "accept", content: { choice: "keep_off" } },
      { action: "accept", content: { choice: "retry_fallback" } },
      { action: "accept", content: { choice: ["retry_fallback"] } },
      { action: "accept", content: { other: "retry_fallback" } },
    ].map((answer) => ({ input: { answer } })),
  },
  notice: {
    run: refusalFallbackNotice,
    cases: [
      {},
      { original_model: "claude-a", fallback_model: "claude-b" },
      { original_model: "claude-a", fallback_model: "claude-b", scope: "session" },
      { original_model: "claude-a", fallback_model: "claude-b", scope: "local" },
      { original_model: 4, fallback_model: " " },
    ].map((input) => ({ input })),
  },
};
