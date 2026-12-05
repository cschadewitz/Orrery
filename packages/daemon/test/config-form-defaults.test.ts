/** The audited literal defaults (#1363): each still equals core's own default, and only non-secret fields show one. */
import { describe, expect, it } from "vitest";
import { z } from "zod";
import { OrreryConfigSchema } from "@orrery/core";
import type { ConfigFieldShape } from "@orrery/protocol";
import { AUDITED_CONFIG_DEFAULTS } from "../src/config-form-defaults.js";
import { describeConfigFormSchema, describeFormNode } from "../src/config-form-schema.js";
import { configFieldVisibility } from "../src/config-form-visibility.js";

interface ZodNode {
  def: {
    type: string;
    innerType?: ZodNode;
    shape?: Record<string, ZodNode>;
    element?: ZodNode;
    options?: ZodNode[];
    defaultValue?: unknown;
  };
}

/** Every default core declares at `path`, read through Zod's getter: a test may run it, the daemon never does. */
function coreDefaults(node: ZodNode, segments: readonly string[]): unknown[] {
  let current = node;
  const found: unknown[] = [];
  for (;;) {
    if (current.def.type === "default") found.push(current.def.defaultValue);
    if (!["optional", "nullable", "default"].includes(current.def.type) || !current.def.innerType) break;
    current = current.def.innerType;
  }
  if (segments.length === 0) return found.slice(0, 1);
  const [head, ...rest] = segments;
  if (current.def.type === "union")
    return (current.def.options ?? []).flatMap((option) => coreDefaults(option, segments));
  if (head === "[]" && current.def.element) return coreDefaults(current.def.element, rest);
  const child = current.def.shape?.[head!];
  return child ? coreDefaults(child, rest) : [];
}

const split = (path: string) => path.replace(/\[\]/g, ".[]").split(".");

/** The described default of every field, by the walker's path spelling. */
function describedDefaults(): Map<string, ConfigFieldShape["default"]> {
  const out = new Map<string, ConfigFieldShape["default"]>();
  const walk = (node: ConfigFieldShape, path: string): void => {
    const seen = out.get(path);
    if (!seen || seen.state === "none") out.set(path, node.default);
    if (node.kind === "object")
      for (const [key, child] of Object.entries(node.fields)) walk(child, path ? `${path}.${key}` : key);
    if (node.kind === "array") walk(node.item, `${path}[]`);
    if (node.kind === "record") walk(node.value, `${path}.<key>`);
    if (node.kind === "union") for (const branch of Object.values(node.branches)) walk(branch, path);
  };
  walk(describeConfigFormSchema().root, "");
  return out;
}

describe("audited configuration defaults (#1363)", () => {
  it.each(Object.entries(AUDITED_CONFIG_DEFAULTS))("%s equals core's own default", (path, value) => {
    const declared = coreDefaults(OrreryConfigSchema as unknown as ZodNode, split(path));
    expect(declared.length).toBeGreaterThan(0);
    for (const each of declared) expect(each).toEqual(value);
  });

  it.each(Object.keys(AUDITED_CONFIG_DEFAULTS))("%s is a non-secret field the form shows a default for", (path) => {
    expect(configFieldVisibility(path)).toBe("non-secret");
    expect(describedDefaults().get(path)).toEqual({ state: "available", value: AUDITED_CONFIG_DEFAULTS[path] });
  });

  it("withholds every other default, including every field that may carry a credential", () => {
    for (const [path, state] of describedDefaults()) {
      if (Object.hasOwn(AUDITED_CONFIG_DEFAULTS, path)) continue;
      expect(state.state, path).not.toBe("available");
      if (configFieldVisibility(path) !== "non-secret") expect(state.state, path).not.toBe("available");
    }
    expect(describedDefaults().get("agents[].args")).toEqual({ state: "withheld" });
    expect(describedDefaults().get("hosts[].remoteShell")).toEqual({ state: "withheld" });
  });

  it("reads the table, never the schema: a factory at an audited path is not run and its value never shows", () => {
    let calls = 0;
    const schema = z.string().default(() => {
      calls += 1;
      return "from the factory";
    });
    expect(describeFormNode(schema, "storeDir").default).toEqual({ state: "available", value: ".orrery" });
    expect(calls).toBe(0);
  });

  it("hands out a copy, so a client-side mutation cannot change the next description", () => {
    const first = describedDefaults().get("workflows");
    if (first?.state !== "available") throw new Error("expected a default");
    (first.value as string[]).push("changed");
    expect(describedDefaults().get("workflows")).toEqual({
      state: "available",
      value: ["workflows/**/*.yaml", "workflows/**/*.yml"],
    });
  });
});
