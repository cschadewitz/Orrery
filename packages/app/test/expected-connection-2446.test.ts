/**
 * A call that names the connection its sheet was opened on is let through on exactly that one
 * (#2446): not on another daemon, another grant, a copy of the same workspace, or none.
 */
import { describe, expect, it } from "vitest";
import { DaemonClientError } from "../src/client/daemon-client.js";
import { assertExpectedConnection } from "../src/main/expected-connection.js";
import type { UiConnectionFacts } from "../src/main/ui-binding.js";
import { uiConnectionBinding } from "../src/ui-connection-binding.js";

const NOW: UiConnectionFacts = {
  epoch: 3,
  authority: 7,
  identity: { workspaceId: "workspace", instanceId: "daemon" },
};
const OPENED = uiConnectionBinding(NOW.epoch, NOW.authority, NOW.identity)!;
const check = (now: UiConnectionFacts, expected: unknown) => () => assertExpectedConnection(() => now, expected);

describe("a call that names its connection", () => {
  it("passes on that connection, and a call that names none is not checked", () => {
    expect(check(NOW, OPENED)).not.toThrow();
    expect(check({ epoch: 3, authority: undefined }, undefined)).not.toThrow();
  });

  it.each<[string, UiConnectionFacts, unknown]>([
    ["another target", { ...NOW, epoch: 4 }, OPENED],
    ["another grant", { ...NOW, authority: 8 }, OPENED],
    ["no grant", { ...NOW, authority: undefined }, OPENED],
    [
      "another daemon on the same workspace id",
      { ...NOW, identity: { workspaceId: "workspace", instanceId: "x" } },
      OPENED,
    ],
    ["a malformed one", NOW, { epoch: 3 }],
    ["null", NOW, null],
  ])("is refused on %s", (_, now, expected) => {
    let thrown: unknown;
    try {
      check(now, expected)();
    } catch (error) {
      thrown = error;
    }
    expect(thrown).toBeInstanceOf(DaemonClientError);
    expect((thrown as DaemonClientError).error.code).toBe("CONNECTION_STALE");
  });
});
