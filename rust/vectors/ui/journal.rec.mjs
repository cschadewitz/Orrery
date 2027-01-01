// Captured from packages/core/test/ui-view-reduce.test.ts, by rust/tools/capture.mjs.
// Of a test that calls one in a loop, only the first and the last calls are kept.
import {
  applyUiViewEvent,
  canonicalUiSpec,
  checkUiSpec,
  compactUiViewEvents,
  purgeUiViewEvents,
  reduceUiView,
  sealUiSpec,
} from "../../../packages/core/src/index.js";
import { kept } from "../../tools/vectors/kept.mjs";

export const capture = {
  "packages/core/src/ui-view/reduce.ts": {
    applyUiViewEvent: "apply",
    compactUiViewEvents: "compact",
    purgeUiViewEvents: "purge",
    reduceUiView: "reduce",
  },
  "packages/core/src/ui-view/spec.ts": { canonicalUiSpec: "canonical", checkUiSpec: "check", sealUiSpec: "seal" },
};

const group = (name, run) => ({ run: (args) => run(...args), cases: kept(import.meta.url, name) });

export default {
  apply: group("apply", applyUiViewEvent),
  compact: group("compact", compactUiViewEvents),
  purge: group("purge", purgeUiViewEvents),
  reduce: group("reduce", reduceUiView),
  canonical: group("canonical", canonicalUiSpec),
  check: group("check", checkUiSpec),
  seal: group("seal", sealUiSpec),
};
