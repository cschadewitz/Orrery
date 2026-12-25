// What an agent's report is bounded and cut to, from packages/core/src/model/tool-telemetry.ts.
import {
  AGENT_REPORT_INGRESS,
  boundedReportText,
  boundedReportValue,
  telemetryText,
} from "../../../packages/core/src/index.js";

const { chars, depth } = AGENT_REPORT_INGRESS;
const build = {
  value: (value) => value,
  text: (length) => ({ a: "é".repeat(length) }),
  list: (length) => new Array(length).fill(1),
  keys: (count) => Object.fromEntries(Array.from({ length: count }, (_, i) => [`key${i}`, i])),
  nested: (depth) => {
    let value = 1;
    for (let i = 0; i < depth; i++) value = [value];
    return value;
  },
};
const short = (out) => ("value" in out && JSON.stringify(out.value).length > 1_000 ? "kept" : out);

export default {
  value: {
    run: (input) => {
      const [[kind, of]] = Object.entries(input);
      return short(boundedReportValue(build[kind](of)));
    },
    cases: [
      { value: { stdout: "hi", nested: [{ a: null }, true, 1.5, "é"] } },
      { value: null },
      { text: chars - 2 },
      { text: chars - 1 },
      { list: chars },
      { list: chars + 1 },
      { keys: 1_000 },
      { keys: 40_000 },
      { nested: depth },
      { nested: depth + 1 },
    ].map((input) => ({ input })),
  },
  text: {
    run: (length) =>
      "value" in boundedReportText("x".repeat(length)) ? "kept" : boundedReportText("x".repeat(length)),
    cases: [0, chars, chars + 1].map((input) => ({ input })),
  },
  cut: {
    run: ({ value, max }) => telemetryText(value, max),
    cases: [
      { value: "", max: 3 },
      { value: "abc", max: 3 },
      { value: "abcd", max: 3 },
      { value: "é😀é", max: 3 },
    ].map((input) => ({ input })),
  },
};
