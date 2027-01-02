/** What Settings says about a mistake in the configuration (#2686): its line and what was expected, never the file's text. */
import { parse } from "yaml";
import { describe, expect, it } from "vitest";
import { OrreryConfigSchema } from "@orrery/core";
import { describeConfigFormSchema } from "../src/config-form-schema.js";
import { validationErrors } from "../src/config-schema.js";
import { safeConfigurationErrors } from "../../app/renderer/src/config/configuration-adapter.js";
import { pathLabel } from "../../app/renderer/src/config/structured-form/collection-model.js";
import type { FieldShape } from "../../app/src/configuration-launch-contract.js";

/** The errors a daemon gives for `text`, as Edit YAML lists them. */
function listed(text: string): string[] {
  let parsed: unknown;
  let errors: { path: string; message: string }[] = [];
  try {
    parsed = parse(text);
    const result = OrreryConfigSchema.safeParse(parsed);
    if (!result.success) errors = validationErrors(result.error);
  } catch (error) {
    errors = [{ path: "", message: (error as Error).message }];
  }
  const shape = describeConfigFormSchema().root as FieldShape;
  return safeConfigurationErrors(shape, [parsed], errors, text).map(
    ({ path, message }) => `${path.length ? `${pathLabel(path)}: ` : ""}${message}`,
  );
}

describe("a mistake in the configuration", () => {
  it.each([
    [
      "roles: {a: b}\nagents: [{id: private",
      "Line 2, column 22: A list or a group is not closed, or not indented enough. Expected } or ].",
    ],
    ["agents:\n\t- id: private\n", "Line 2, column 1: A tab is used as indentation. Use spaces."],
    ["roles: {}\nroles: {}\n", "Line 2, column 1: The same key is written twice."],
    [
      "roles: {}\nexperimental:\n  private: true\n",
      "Line 3: In experimental: This name is not one that can be used here.",
    ],
    ["experimental:\n  hooks: private\n", "Line 2: In experimental: Expected true or false, but this is text."],
    [
      "memory:\n  consolidate:\n    maxBudgetUsd: 4000\n",
      "Line 3: In memory.consolidate.maxBudgetUsd: Expected at most 100.",
    ],
    ["memory:\n  admission: private\n", "Line 2: In memory.admission: Expected one of: ask, auto."],
    ["roles: {}\nagents:\n  - name: a\n    command: x\n", "agents[0].id: Line 3: This is missing. Expected text."],
    ["coordinator:\n  agent: private\n", "Line 2: In coordinator.agent: This names an entry that is not under agents."],
  ])("names the place and the reason in %j", (text, expected) => {
    expect(listed(text)).toContain(expected);
    expect(listed(text).join()).not.toContain("private");
  });

  it("gives no line that the file could have made up", () => {
    const text = "a.b: {}\na: {b: 3}\n";
    const [error] = safeConfigurationErrors(undefined, [], [{ path: "a.b", message: "Invalid input" }], text);
    expect(error).toEqual({ path: [], message: expect.stringMatching(/^Configuration validation refused/) });
  });

  it.each([
    ["candidate assets could not be loaded; inspect their syntax and references", "cannot be read"],
    ["recorded workflow version has different content; bump its version", "Give it a new version"],
    ["workflow graph or reference is invalid", "A workflow is not valid"],
  ])("explains what Apply refuses with %j", (message, said) => {
    expect(safeConfigurationErrors(undefined, [], [{ path: "workflows", message }])[0]!.message).toContain(said);
  });

  it("keeps back a message it does not know, also one that looks like a known one", () => {
    for (const message of [
      "private is not allowed",
      "private\n at line 3, column 4:",
      'Invalid option: expected one of "ask"|"auto", not private',
      "Invalid input: expected boolean, received private stuff",
    ])
      expect(safeConfigurationErrors(undefined, [], [{ path: "", message }])[0]!.message).toMatch(
        /^Configuration validation refused/,
      );
  });
});
