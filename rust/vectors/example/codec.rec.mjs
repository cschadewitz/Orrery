// The worked example of rust/vectors/README.md. `orrery-vectors` tests itself on what it records.
import { OrreryError, sha256 } from "@orrery/core";

export default {
  // Every kind of value a vector can hold, given back as it came.
  echo: {
    run: (value) => value,
    cases: [
      { name: "plain", input: { b: 1, a: [true, null, "x"], 10: "ten", 2: "two" } },
      { name: "numbers", input: [0, 0.1, 1e21, 1e-7, 5e-324, 1.7976931348623157e308, 9007199254740991] },
      { name: "not json", input: [undefined, NaN, Infinity, -Infinity, -0, 12n] },
      { name: "bytes", input: Buffer.from([0, 255, 10]) },
      { name: "date", input: new Date(Date.UTC(2026, 11, 25)) },
      { name: "map and set", input: [new Map([["k", new Set([1])]])] },
      { name: "a key called $", input: { $: "undefined", v: 1 } },
      { name: "text", input: 'quote " slash \\ tab \t line \u2028 é 🐋 {"output":1}' },
      { name: "half a surrogate pair", input: "a\ud83dz" },
      { name: "nothing", input: undefined },
    ],
  },
  sha256: {
    run: (text) => sha256(text),
    // Cases can be made up: `random` gives the same numbers on every run.
    *cases({ random }) {
      yield { name: "empty", input: "" };
      for (let i = 0; i < 20; i++)
        yield {
          input: Array.from({ length: Math.floor(random() * 40) }, () =>
            String.fromCodePoint(32 + Math.floor(random() * 900)),
          ).join(""),
        };
    },
  },
  refusal: {
    run: ({ code }) => {
      throw code ? new OrreryError(code, "refused", { reason: "example" }) : new TypeError("not an Orrery error");
    },
    cases: [
      { name: "coded", input: { code: "CONFIG_INVALID" } },
      { name: "plain", input: {} },
    ],
  },
};
