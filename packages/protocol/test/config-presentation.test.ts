import { describe, expect, it } from "vitest";
import {
  CONFIG_PRESENTATION,
  ConfigFieldShapeSchema,
  withConfigPresentation,
  type ConfigFieldShape,
} from "../src/index.js";

const meta = { acceptsAbsent: true, acceptsNull: false, visibility: "non-secret", default: { state: "none" } } as const;
const scalar = (path: string): ConfigFieldShape => ({
  ...meta,
  kind: "scalar",
  field: { path, type: "string", required: false },
});

describe("the presentation the daemon sends on the form schema (#1367)", () => {
  const root: ConfigFieldShape = {
    ...meta,
    kind: "object",
    fields: {
      agents: {
        ...meta,
        kind: "array",
        item: {
          ...meta,
          kind: "union",
          discriminator: "type",
          branches: {
            local: { ...meta, kind: "object", fields: { command: scalar("agents[].command") } },
          },
        },
      },
      roles: { ...meta, kind: "record", value: scalar("roles") },
    },
  };
  const presented = withConfigPresentation(root);

  it("puts each key's own entry on its node, in the shape the protocol accepts", () => {
    expect(ConfigFieldShapeSchema.parse(presented)).toEqual(presented);
    if (presented.kind !== "object") throw new Error("Expected an object root.");
    const agents = presented.fields.agents!;
    expect(agents.presentation).toEqual({
      label: CONFIG_PRESENTATION.agents!.label,
      tier: CONFIG_PRESENTATION.agents!.tier,
      ...(CONFIG_PRESENTATION.agents!.group ? { group: CONFIG_PRESENTATION.agents!.group } : {}),
      help: CONFIG_PRESENTATION.agents!.help,
    });
    // A variant's fields are spelled as the union's own, so `command` finds `agents[].command`.
    if (agents.kind !== "array" || agents.item.kind !== "union") throw new Error("Expected a union item.");
    const local = agents.item.branches.local!;
    if (local.kind !== "object") throw new Error("Expected an object branch.");
    expect(local.fields.command!.presentation?.label).toBe("Command");
  });

  it("leaves the root, array items, record values and branches without one of their own", () => {
    expect(presented.presentation).toBeUndefined();
    if (presented.kind !== "object") throw new Error("Expected an object root.");
    const agents = presented.fields.agents!;
    if (agents.kind !== "array" || agents.item.kind !== "union") throw new Error("Expected a union item.");
    expect(agents.item.presentation).toBeUndefined();
    expect(agents.item.branches.local!.presentation).toBeUndefined();
    const roles = presented.fields.roles!;
    if (roles.kind !== "record") throw new Error("Expected a record.");
    expect(roles.value.presentation).toBeUndefined();
  });

  it("sends no client hint such as a control, only what every client can draw", () => {
    if (presented.kind !== "object") throw new Error("Expected an object root.");
    for (const node of Object.values(presented.fields))
      expect(Object.keys(node.presentation ?? {}).sort()).toEqual(expect.arrayContaining(["label", "tier"]));
    expect(JSON.stringify(presented)).not.toContain('"control"');
    expect(JSON.stringify(presented)).not.toContain('"drawnIn"');
  });
});
