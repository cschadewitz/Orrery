/** #1362: every key the daemon describes has a person's label, a tier and a group in the app's table. */
import { describe, expect, it } from "vitest";
import { ConfigFormSchemaSchema } from "@orrery/protocol";
import { describeConfigFormSchema } from "../../../daemon/src/config-form-schema.js";
import type { FieldShape } from "../src/config/structured-form/contracts.js";
import {
  PRESENTATION,
  PRESENTATION_GROUPS,
  needsOwnPresentation,
  presentationFor,
  shapeSpellings,
  spellingOf,
} from "../src/config/structured-form/presentation.js";

const root = ConfigFormSchemaSchema.parse(describeConfigFormSchema()).root as FieldShape;
const spellings = shapeSpellings(root);

describe("settings presentation table (#1362)", () => {
  it("classifies every schema key, so a new key fails here until it has a label and a tier", () => {
    const missing = spellings.filter((spelling) => needsOwnPresentation(spelling) && !PRESENTATION[spelling]);
    expect(missing).toEqual([]);
  });

  it("names no key the schema does not describe", () => {
    const known = new Set(spellings);
    expect(Object.keys(PRESENTATION).filter((spelling) => !known.has(spelling))).toEqual([]);
  });

  it("gives every advanced and hidden key a group, and no default key one", () => {
    for (const [spelling, entry] of Object.entries(PRESENTATION)) {
      if (entry.tier === "default") expect(entry.group, spelling).toBeUndefined();
      else expect(entry.group !== undefined && Object.hasOwn(PRESENTATION_GROUPS, entry.group), spelling).toBe(true);
    }
  });

  it("labels keys in words, never with the YAML key itself", () => {
    for (const [spelling, entry] of Object.entries(PRESENTATION)) {
      const key =
        spelling
          .split(/[.[\]*]+/)
          .filter(Boolean)
          .at(-1) ?? "";
      if (/[A-Z]/.test(key)) expect(entry.label, spelling).not.toBe(key);
      expect(entry.label, spelling).toMatch(/^[A-Z]/);
    }
  });

  it("keeps the keys the issue names in the file only", () => {
    for (const spelling of [
      "version",
      "admissionRetry",
      "plugins",
      "humanInput",
      "storeDir",
      "agents[].nativeToolHook",
      "agents[].codexExecGate",
      "agents[].diagnostics",
      "agents[].diagnostics.toolCalls",
      "agents[].cancelGraceMs",
      "agents[].mcpServers",
      "agents[].mcpServers[].command",
      "review.plainRules.experimental",
      "workspace.taskDir",
      "hosts[].sshBinary",
      "hosts[].remoteShell",
      "hosts[].connectTimeoutMs",
      "capabilities.skills.*.digest",
    ])
      expect(presentationFor(spelling)?.tier, spelling).toBe("hidden");
  });

  it("draws about fifteen keys by default for one agent and a workspace", () => {
    const defaults = spellings.filter(
      (spelling) => presentationFor(spelling)?.tier === "default" && !spelling.endsWith("[]"),
    );
    expect(defaults.length).toBeLessThanOrEqual(15);
  });

  it("resolves document paths, arrays, records and variants to their spelling", () => {
    expect(spellingOf(root, ["agents", 3, "command"])).toBe("agents[].command");
    expect(spellingOf(root, ["secrets", "github-token", "name"])).toBe("secrets.*.name");
    expect(spellingOf(root, ["workspace", "baseBranch"])).toBe("workspace.baseBranch");
    expect(spellingOf(root, ["agents", 0, "nope"])).toBeUndefined();
    expect(presentationFor("agents[]")?.label).toBe("Agents");
    expect(presentationFor("agents[].mcpServers[].env.*")?.tier).toBe("hidden");
  });
});
