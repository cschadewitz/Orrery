/** #2376: a 0.10 daemon's `hello.capabilities` must parse in the clients already released. */
import { describe, expect, it } from "vitest";
import { announcedCapabilities, DAEMON_CAPABILITIES, HelloResultSchema, PROTOCOL_VERSION } from "../src/index.js";

/**
 * `DAEMON_CAPABILITIES` as v0.8.2 and v0.9.1 shipped it, which their `hello` parses as a closed
 * list. A released client cannot change: never edit this.
 */
const RELEASED = [
  "operator.discover",
  "operator.page",
  "operator.config",
  "operator.preflight",
  "operator.artifact",
  "operator.hostResources",
  "operator.submitRequest",
  "operator.admitRun",
  "operator.admission",
  "operator.reconcileAdmission",
  "operator.cancel",
  "operator.answer",
  "operator.continueRun",
  "operator.continuation",
  "operator.reconcileContinuation",
  "operator.revise",
  "inputs.live",
  "inputs.revise",
  "inputs.revisionPending",
  "inputs.replaceRevision",
  "runs.read",
  "runs.subscribe",
  "runs.admit",
  "admissions.get",
  "admissions.reconcile",
  "runs.continue",
  "continuations.get",
  "continuations.reconcile",
  "runs.control",
  "plan.read",
  "plan.write",
  "workflows.validateInputs",
];
const hello = (capabilities: unknown) => ({ protocol: PROTOCOL_VERSION, orreryVersion: "0.10.0", capabilities });

describe("hello.capabilities and released clients (#2376)", () => {
  it("announces only names every released client knows", () => {
    expect(announcedCapabilities(DAEMON_CAPABILITIES)).toEqual(RELEASED);
  });

  it("drops a name it does not know instead of failing the handshake", () => {
    const read = HelloResultSchema.parse(hello(["runs.read", "something.new", "operator.commandStatus"]));
    expect(read.capabilities).toEqual(["runs.read", "operator.commandStatus"]);
  });

  it("still refuses a list that is not one of names", () => {
    for (const capabilities of [undefined, null, "runs.read", {}, [1], ["runs.read", null]])
      expect(HelloResultSchema.safeParse(hello(capabilities)).success).toBe(false);
  });
});
