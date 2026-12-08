/** describeError and describeErrorForClient: what a thrown value becomes in events and in client replies. */
import { describe, expect, it } from "vitest";
import { describeError, describeErrorForClient, OrreryError } from "../src/errors.js";

describe.each([
  ["describeError", describeError],
  ["describeErrorForClient", describeErrorForClient],
])("%s", (_name, describeFn) => {
  it("keeps an OrreryError's code, message and details", () => {
    const error = new OrreryError("RUN_STATE", "changed", { runId: "r1" });
    expect(describeFn(error)).toEqual(error.toJSON());
  });

  it("keeps only an Error's message, never its stack", () => {
    const shape = describeFn(new Error("body too large"));
    expect(shape).toEqual({ code: "INTERNAL", message: "body too large" });
    expect(JSON.stringify(shape)).not.toContain("    at ");
  });
});

describe("a thrown non-Error value", () => {
  it("keeps its text for steps and events (the engine scrubs it)", () => {
    expect(describeError("provider call failed")).toEqual({ code: "INTERNAL", message: "provider call failed" });
  });

  it("is named only by its kind in a client reply", () => {
    expect(describeErrorForClient("secret text")).toEqual({ code: "INTERNAL", message: "Unexpected string thrown" });
    expect(describeErrorForClient({ toString: () => "secret" })).toEqual({
      code: "INTERNAL",
      message: "Unexpected object thrown",
    });
    expect(describeErrorForClient(undefined)).toEqual({ code: "INTERNAL", message: "Unexpected undefined thrown" });
  });
});
