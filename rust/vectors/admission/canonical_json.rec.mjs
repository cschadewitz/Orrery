// What `canonicalJson` of packages/engine/src/admission-retry.ts writes: the text a retried admission is compared by.
import { canonicalJson } from "../../../packages/engine/src/admission-retry.js";

const nested = (depth) => {
  let value = 1;
  for (let i = 0; i < depth; i++) value = i % 2 ? { x: value } : [value];
  return value;
};

export default {
  bounded: {
    run: (value) => canonicalJson(value),
    cases: [
      { name: "scalars", input: [null, true, false, 0, -1.5, 1e21, 1e-7, "a\n\u2028😀"] },
      { name: "keys by code unit", input: { "\uffff": 1, "😀": 2, b: [2, 1], a: "é", 10: 1, 9: 2, "": 0 } },
      { name: "not normalized", input: { a: "e\u0301" } },
      { name: "32 deep", input: nested(32) },
      { name: "33 deep", input: nested(33) },
    ],
  },
};
