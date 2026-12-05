/**
 * The Config surface's arithmetic, with no DOM: the two spellings of a path, the draft diff
 * and the effective policy's order.
 *
 * These are the claims that a screen test would make badly. "The sidecar's rules come after
 * the config's" is a sentence about a list, and asserting it through a rendered document
 * would be asserting it through three layers of markup that have their own reasons to
 * change.
 */
import { describe, expect, it } from "vitest";
import {
  POLICY_LAYERS,
  agentPolicies,
  changeLabel,
  describeRule,
  lineOfPath,
  normalizePath,
  patchFrom,
  rowsFrom,
  valueAt,
} from "../src/config/config-model.js";
import { CONFIG_GET, CONFIG_TEXT } from "./fixtures-config.js";

describe("paths", () => {
  it("has one spelling for an index, whichever spelling arrived", () => {
    // The schema writes `agents[].id`; a daemon error may say `hosts.1.type`. A form keyed
    // one way would put the other's errors on no field at all.
    expect(normalizePath("hosts.1.type")).toBe("hosts[1].type");
    expect(normalizePath("hosts[1].type")).toBe("hosts[1].type");
    expect(normalizePath("storeDir")).toBe("storeDir");
  });

  it("reads a value out of a parsed document, and answers undefined for a key that is not there", () => {
    const parsed = CONFIG_GET.config.parsed;
    expect(valueAt(parsed, "storeDir")).toBe(".orrery");
    expect(valueAt(parsed, "agents[0].id")).toBe("claude");
    expect(valueAt(parsed, "agents[1].id")).toBeUndefined();
    expect(valueAt(parsed, "humanInput.mode")).toBeUndefined();
  });
});

describe("the draft", () => {
  const parsed = CONFIG_GET.config.parsed;

  it("is the edits that still differ from the file", () => {
    const draft = new Map<string, unknown>([
      ["agents[0].command", "claude-code-next"],
      // Typed and typed back: not a change, and not something to send.
      ["storeDir", ".orrery"],
    ]);
    expect(patchFrom(draft, parsed)).toEqual([{ path: "agents[0].command", value: "claude-code-next" }]);
  });

  it("deletes a key rather than writing null when a field is cleared", () => {
    const draft = new Map<string, unknown>([["storeDir", undefined]]);
    // No `value` at all: `ConfigPatchEntry` reads an omitted value as "remove this key",
    // which is what a cleared optional field wants — the default back, not a null.
    expect(patchFrom(draft, parsed)).toEqual([{ path: "storeDir" }]);
  });

  it("counts writes, not keystrokes", () => {
    expect(changeLabel(1)).toBe("1\u00a0change");
    expect(changeLabel(3)).toBe("3\u00a0changes");
  });
});

describe("the effective permission policy", () => {
  it("keeps the daemon's evaluation order and names the document each rule came from", () => {
    const [policy, ...rest] = agentPolicies(CONFIG_GET.effective);
    expect(rest).toEqual([]);
    expect(policy!.agentId).toBe("claude");
    // Configured rules first, then the sidecar's: that is `layerPermissionPolicies`' order
    // and first-match-wins is what makes it the real precedence (ADR 0009).
    expect(policy!.rows.map((row) => [row.order, row.source])).toEqual([
      [1, "config"],
      [2, "sidecar"],
      [3, "sidecar"],
      // The third layer keeps its own word: it is not a document and nothing can edit it.
      [4, "default"],
    ]);
    // Provenance rides on the sidecar rows only.
    expect(policy!.rows[0]!.addedAt).toBeUndefined();
    expect(policy!.rows[1]!.grantedFor).toBe("Edit src/index.ts");
    // The fallthrough is configuration's; the sidecar cannot carry one.
    expect(policy!.default).toBe("allow");
  });

  it("keeps Orrery's defaults out of the config's rules, and groups them as their own layer", () => {
    const [policy] = agentPolicies(CONFIG_GET.effective);
    // The floor is not the config: a rule nobody wrote must not be reported as one a
    // person wrote (#140, and the bug ADR 0009's correction names).
    expect(rowsFrom(policy!, "config").map((row) => row.order)).toEqual([1]);
    expect(rowsFrom(policy!, "sidecar").map((row) => row.order)).toEqual([2, 3]);
    expect(rowsFrom(policy!, "default").map((row) => row.order)).toEqual([4]);
    // A default rule has no file and so no provenance to carry.
    expect(rowsFrom(policy!, "default")[0]!.grantedFor).toBeUndefined();
    // The layers are declared in evaluation order, so grouping by them reorders nothing.
    expect(POLICY_LAYERS.map((layer) => layer.source)).toEqual(["config", "sidecar", "default"]);
    expect(POLICY_LAYERS.filter((layer) => layer.editable).map((layer) => layer.source)).toEqual(["sidecar"]);
  });

  it("says what a rule matches in words, and says so when it narrows nothing", () => {
    expect(describeRule({ match: { kind: "edit", pathPrefix: "src" }, decision: "allow", source: "permissions" })).toBe(
      "allow edit under src",
    );
    expect(describeRule({ match: {}, decision: "ask", source: "config" })).toBe("ask any tool call");
  });
});

describe("the raw view's highlight", () => {
  it("finds the line a key is written on", () => {
    expect(lineOfPath(CONFIG_TEXT, "storeDir")).toBe(2);
    expect(lineOfPath(CONFIG_TEXT, "agents[0].command")).toBe(7);
  });

  it("answers nothing for a key the file does not contain, rather than guessing line 1", () => {
    expect(lineOfPath(CONFIG_TEXT, "humanInput.mode")).toBeUndefined();
  });
});
