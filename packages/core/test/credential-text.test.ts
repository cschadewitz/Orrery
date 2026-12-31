import { describe, expect, it } from "vitest";
import { credentialSpans, redactCredentials } from "../src/index.js";

/** What the recognizer means, as the one expression it replaced: right on short text, slow on long. */
const REFERENCE =
  /(?:sk-(?:proj-)?[A-Za-z0-9_-]{16,}|gh[pousr]_[A-Za-z0-9_]{16,}|github_pat_[A-Za-z0-9_]{16,}|xox[baprs]-[A-Za-z0-9-]{10,}|eyJ[A-Za-z0-9_-]+\.eyJ[A-Za-z0-9_-]+\.[A-Za-z0-9_-]+)/g;

describe("recognizable credentials in text", () => {
  it.each([
    ["a token among words", "use eyJhbGci.eyJzdWIi.c2ln now", "use [REDACTED] now"],
    ["a token glued to a word", "xeyJhbGci.eyJzdWIi.c2ln", "x[REDACTED]"],
    ["a token after another part", "a.eyJhbGci.eyJzdWIi.c2ln", "a.[REDACTED]"],
    ["a token that starts at the second part", "eyJa.eyJb.eyJc.d", "[REDACTED].d"],
    ["a first part that only looks like one", "eyJ.eyJb.eyJc.d", "eyJ.[REDACTED]"],
    ["two parts only", "eyJhbGci.eyJzdWIi", "eyJhbGci.eyJzdWIi"],
    ["a provider key", "key sk-abcdefghijklmnop0123", "key [REDACTED]"],
  ])("%s", (_name, text, expected) => {
    expect(redactCredentials(text)).toBe(expected);
  });

  it("finds exactly what the single expression finds", () => {
    const pieces = ["eyJ", "eyJ", ".", ".", "a", "-", " ", "sk-", "ghp_", "xoxb-", "github_pat_", "0123456789abcdef"];
    let seed = 1;
    const next = () => (seed = (seed * 48271) % 2147483647);
    for (let round = 0; round < 20_000; round++) {
      const text = Array.from({ length: 1 + (next() % 14) }, () => pieces[next() % pieces.length]).join("");
      const expected = [...text.matchAll(REFERENCE)].map((m) => ({ start: m.index, end: m.index + m[0].length }));
      expect(credentialSpans(text), text).toEqual(expected);
    }
  });

  it.each([
    ["one long part", "eyJ".repeat(87_000)],
    ["a long second part", `eyJa.${"eyJ".repeat(87_000)}`],
    ["many short parts", "eyJa.".repeat(52_000)],
  ])("reads %s in one pass", (_name, text) => {
    const started = performance.now();
    credentialSpans(text);
    // The single expression took over ten seconds on the first two.
    expect(performance.now() - started).toBeLessThan(1_000);
  });
});
