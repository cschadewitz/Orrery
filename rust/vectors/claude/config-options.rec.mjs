// The model and effort choices of packages/agents/src/claude-sdk/config-options.ts.
import {
  claudeLabel,
  claudeModelChoices,
  claudeSdkConfigOptions,
  effortFits,
  initialModel,
} from "../../../packages/agents/src/claude-sdk/config-options.js";

const LABELS = [
  undefined,
  null,
  7,
  "",
  "  ",
  "\u0000\u200b",
  " plain ",
  "exactly 10",
  "eleven long",
  "a\nb\u202ec",
  "\ufeffbom ",
  "123456789🐋🐋",
  "12345678🐋🐋",
];
const LISTS = [
  undefined,
  "none",
  [],
  [null, 3, {}, { value: "" }, { value: "-x" }, { value: "a b" }, { value: "x".repeat(129) }],
  [
    {
      value: "opus[1m]",
      displayName: "Opus \u0007(1M)",
      description: "d".repeat(300),
      supportsEffort: true,
      supportedEffortLevels: ["max", "low", "odd", "xhigh"],
    },
    { value: "default", displayName: "", supportsEffort: true },
    { value: "opus[1m]", displayName: "Again" },
    { value: "haiku", displayName: "n".repeat(81), supportsEffort: false, supportedEffortLevels: ["low"] },
  ],
  Array.from({ length: 70 }, (_, i) => ({ value: `m${i}`, displayName: `Model ${i}` })),
];

export default {
  label: {
    run: ({ value }) => claudeLabel(value, 10),
    cases: LABELS.map((value) => ({ input: { value } })),
  },
  options: {
    run: ({ models, model, effort }) => {
      const choices = claudeModelChoices(models);
      const on = model ?? initialModel(choices);
      return {
        initial: initialModel(choices) ?? null,
        options: claudeSdkConfigOptions(choices, on, effort),
        fits: effortFits(choices, on ?? "none", effort),
      };
    },
    *cases() {
      for (const models of LISTS)
        for (const [model, effort] of [
          [undefined, "default"],
          ["opus[1m]", "max"],
          ["haiku", "low"],
          ["elsewhere", "high"],
        ])
          yield { input: { models, ...(model ? { model } : {}), effort } };
    },
  },
};
