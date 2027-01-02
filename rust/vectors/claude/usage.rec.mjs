// What packages/agents/src/claude-sdk/usage.ts says about limits, usage and caps.
import { describeError } from "@orrery/core";
import {
  callFailure,
  capFailure,
  limitName,
  limitType,
  rateLimitNotice,
  resetTime,
  usageLimitFailure,
  usageUpdate,
} from "../../../packages/agents/src/claude-sdk/usage.js";

const TYPES = [
  "five_hour",
  "seven_day_opus",
  "overage",
  "seven_day_overage_included",
  "toString",
  "new_one",
  7,
  undefined,
];
const RESETS = [undefined, 0, -1, 1_767_229_200, 1_767_229_200.75, 1_767_229_200_123.9, 9e15, "soon", null];
const USED = [undefined, 0.857, 0.005, 1, 92.5, 100, "most"];
const told = (error) => (error ? describeError(error) : null);

export default {
  limits: {
    run: (info) => ({
      type: limitType(info ?? undefined) ?? null,
      name: limitName(info ?? undefined),
      resets: resetTime(info?.resetsAt) ?? null,
      notice: (info && rateLimitNotice(info)) ?? null,
    }),
    *cases() {
      yield { name: "none", input: null };
      for (const status of ["allowed", "allowed_warning", "rejected"])
        for (let i = 0; i < 9; i++)
          yield {
            input: { status, rateLimitType: TYPES[i % 8], resetsAt: RESETS[i], utilization: USED[(i + 1) % 7] },
          };
    },
  },
  update: {
    run: ({ result, sample }) => usageUpdate(result, sample),
    *cases() {
      const usage = {
        input_tokens: 10,
        cache_read_input_tokens: 2000.9,
        cache_creation_input_tokens: null,
        output_tokens: 5,
      };
      const opus = {
        inputTokens: 1,
        outputTokens: 2,
        cacheReadInputTokens: 3,
        cacheCreationInputTokens: 4,
        contextWindow: 200000,
      };
      const haiku = { inputTokens: 10.5, outputTokens: -2, cacheReadInputTokens: "3", contextWindow: 0 };
      yield { name: "no sample", input: { result: { modelUsage: { opus } } } };
      for (const total_cost_usd of [0.1234, 0, -1, 3, "4", undefined])
        yield { input: { result: { total_cost_usd, modelUsage: { opus, haiku } }, sample: { model: "opus", usage } } };
      yield {
        name: "no window",
        input: { result: { modelUsage: { opus, haiku } }, sample: { model: "haiku", usage } },
      };
      yield { name: "another model", input: { result: { modelUsage: { opus } }, sample: { model: "sonnet", usage } } };
      yield { name: "no models", input: { result: {}, sample: { model: "sonnet", usage } } };
    },
  },
  call: {
    run: ({ result, error }) => ({ failure: told(callFailure("claude", result, error)) }),
    *cases() {
      const kinds = ["authentication_failed", "cloud_credential_error", "oauth_org_not_allowed", "account_on_hold"];
      kinds.push("verification_required", "billing_error", "model_not_found", "overloaded", "server_error");
      kinds.push("invalid_request", "max_output_tokens", "unknown", "toString", undefined);
      for (const error of kinds)
        for (const api_error_status of [undefined, null, 400, 401, 402, 403, 404, 500, 529, 200, 600, 400.5, "401"])
          yield { input: { error, result: { subtype: "success", is_error: true, api_error_status } } };
      for (const result of [
        { subtype: "success", is_error: false },
        { subtype: "error_max_turns", is_error: true },
      ])
        yield { input: { error: "billing_error", result: { ...result, api_error_status: 400 } } };
    },
  },
  failure: {
    run: ({ result, caps = {}, ...o }) => ({
      limit: told(usageLimitFailure("claude", result, { ...o, now: 1_767_225_600_000 })),
      cap: told(capFailure("claude", result, caps)),
    }),
    *cases() {
      const failed = { is_error: true, subtype: "error_during_execution" };
      const rejected = { status: "rejected", rateLimitType: "seven_day" };
      for (const result of [failed, { ...failed, api_error_status: 429 }, { subtype: "success", is_error: false }])
        for (const rateLimitedCall of [true, false])
          for (const rejectedInTurn of [true, false])
            for (const rateLimit of [
              undefined,
              rejected,
              { ...rejected, resetsAt: 1_767_225_600 },
              { ...rejected, resetsAt: 1_767_225_601 },
              { status: "allowed", resetsAt: 1_767_225_601 },
              { status: "rejected", rateLimitType: "a new one" },
            ])
              yield { input: { result, rateLimitedCall, rejectedInTurn, rateLimit } };
      const quiet = { rateLimitedCall: false, rejectedInTurn: false };
      for (const subtype of ["error_max_turns", "error_max_budget_usd", "success"])
        for (const caps of [undefined, { maxTurns: 2, maxBudgetUsd: 0.05 }, { maxBudgetUsd: 1.005 }, { maxTurns: 12 }])
          for (const total_cost_usd of [undefined, 0.123456, 12.345])
            yield { input: { ...quiet, caps, result: { is_error: true, subtype, num_turns: 3, total_cost_usd } } };
    },
  },
};
