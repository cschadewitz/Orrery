/** What Settings shows of a refused configuration (#2603): the start problem whole, anything else redacted. */
import { describe, expect, it } from "vitest";
import { START_PROBLEM } from "@orrery/protocol";
import { safeConfigurationErrors } from "../src/config/configuration-adapter.js";

describe("errors of a refused configuration", () => {
  it("shows why a daemon could not start, with the workflow's name", () => {
    const message = `${START_PROBLEM}workflow "review" uses the experimental feature "debate", which is off`;
    expect(safeConfigurationErrors(undefined, [], [{ path: "", message }])).toEqual([{ path: [], message }]);
  });

  it("still keeps every other message back, also one that only quotes the start problem", () => {
    const [plain, quoted] = safeConfigurationErrors(
      undefined,
      [],
      [
        { path: "agents", message: "secret-value is not allowed" },
        { path: "agents", message: `secret-value: ${START_PROBLEM}` },
      ],
    );
    for (const error of [plain, quoted]) expect(error?.message).not.toContain("secret-value");
  });
});
