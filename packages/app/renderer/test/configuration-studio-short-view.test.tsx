// @vitest-environment happy-dom
/** #1362: the settings form's short view over the daemon's real schema description. */
import { afterEach, describe, expect, it, vi } from "vitest";
import { cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { useState, type JSX } from "react";
import { ConfigFormSchemaSchema } from "@orrery/protocol";
import { describeConfigFormSchema } from "../../../daemon/src/config-form-schema.js";
import { StructuredForm } from "../src/config/structured-form/structured-form.js";
import { projectEdits } from "../src/config/structured-form/collection-model.js";
import type { EditIntent, FieldError, FieldShape } from "../src/config/structured-form/contracts.js";
import { PRESENTATION, shapeSpellings } from "../src/config/structured-form/presentation.js";
import { configurationReferenceChoices } from "../src/config/reference-choices.js";
import {
  activeAfter,
  capabilitySetting,
  withAvailable,
  withCapabilityState,
} from "../src/config/structured-form/capability-checklist.js";
import { harness, type Harness } from "./harness.js";

const shape = ConfigFormSchemaSchema.parse(describeConfigFormSchema()).root as FieldShape;
const FIRST_RUN = {
  agents: [{ id: "claude", command: "claude-code-acp", roles: ["builder"] }],
  workspace: { provider: "local", root: "." },
};

let h: Harness | undefined;
afterEach(() => {
  cleanup();
  h?.dispose();
  h = undefined;
});

function renderShort(initial: unknown, errors: readonly FieldError[] = [], formShape: FieldShape = shape) {
  h = harness();
  const Providers = h.Providers;
  const onEdit = vi.fn<(edits: readonly EditIntent[]) => void>();
  const onShowRaw = vi.fn();
  const onOpenPermissions = vi.fn<(agentId: string) => void>();
  let current = initial;
  function Subject(): JSX.Element {
    const [value, setValue] = useState(initial);
    return (
      <StructuredForm
        shape={formShape}
        value={value}
        path={[]}
        label="Configuration"
        errors={errors}
        access={() => ({ allowed: true })}
        rowKey={(path, index) => `${path.join(".")}:${index}`}
        onEdit={(edits) => {
          onEdit(edits);
          current = projectEdits(value, edits);
          setValue(current);
        }}
        onShowRaw={onShowRaw}
        onOpenPermissions={onOpenPermissions}
        referenceChoices={(path) => configurationReferenceChoices(value, undefined, path)}
        presentation={PRESENTATION}
        spelling=""
      />
    );
  }
  render(
    <Providers>
      <Subject />
    </Providers>,
  );
  return { onEdit, onShowRaw, onOpenPermissions, current: () => current };
}

/** What a person can operate: fields, menus and buttons, outside the collapsed groups' own toggles. */
const controls = (): HTMLElement[] =>
  [...document.querySelectorAll<HTMLElement>("input, select, textarea, button")].filter(
    (element) => !element.classList.contains("orrery-config__disclosure"),
  );

const yamlKeys = new Set(
  shapeSpellings(shape)
    .map((spelling) =>
      spelling
        .split(/[.[\]*]+/)
        .filter(Boolean)
        .at(-1),
    )
    .filter((key): key is string => key !== undefined && /[a-z][A-Z]/.test(key)),
);

describe("the short settings view (#1362)", () => {
  it("shows a first-run workspace in about fifteen controls, none labelled with a YAML key", () => {
    renderShort(FIRST_RUN);
    expect(controls().length).toBeLessThanOrEqual(15);
    const labels = [...document.querySelectorAll("label, [role=group]")].map(
      (element) => element.getAttribute("aria-label") ?? element.firstChild?.textContent ?? "",
    );
    for (const label of labels) expect(yamlKeys.has(label.trim()), label).toBe(false);
    expect(screen.getByRole("group", { name: "Agents" })).toBeTruthy();
    expect(screen.getByRole("group", { name: "Where work happens" })).toBeTruthy();
    expect(screen.queryByText(/^Absent\./)).toBeNull();
    expect(screen.queryByText(/Value withheld/)).toBeNull();
  });

  it("folds the rest into named groups that open as disclosures", () => {
    renderShort(FIRST_RUN);
    const advanced = screen.getByRole("region", { name: "Advanced" });
    const tools = within(advanced).getByRole("button", { name: "Tools and skills" });
    expect(tools.getAttribute("aria-expanded")).toBe("false");
    expect(screen.queryByRole("group", { name: "Tools and skills" })).toBeNull();
    fireEvent.click(tools);
    expect(tools.getAttribute("aria-expanded")).toBe("true");
    const region = document.getElementById(tools.getAttribute("aria-controls") ?? "");
    expect(within(region!).getByRole("group", { name: "Tools and skills" })).toBeTruthy();
    fireEvent.click(tools);
    expect(screen.queryByRole("group", { name: "Tools and skills" })).toBeNull();
    // Edit YAML is under Advanced.
    fireEvent.click(within(advanced).getByRole("button", { name: "Edit YAML" }));
  });

  it("does not draw Hosts while only this computer is listed, nor Remote daemons while there are none", () => {
    renderShort({ ...FIRST_RUN, hosts: [{ id: "local", type: "local" }], remotes: [] });
    expect(screen.queryByRole("button", { name: "SSH hosts" })).toBeNull();
    expect(screen.queryByRole("button", { name: "Remote daemons" })).toBeNull();
    expect(screen.getByText(/SSH hosts and Remote daemons are added in Edit YAML/)).toBeTruthy();
    cleanup();
    renderShort({ ...FIRST_RUN, hosts: [{ id: "box", type: "ssh", host: "box.example" }] });
    expect(screen.getByRole("button", { name: "SSH hosts" })).toBeTruthy();
  });

  it("names values set only in the file, and keeps them through an edit", () => {
    const config = {
      ...FIRST_RUN,
      humanInput: { mode: "auto" },
      agents: [{ ...FIRST_RUN.agents[0], nativeToolHook: "experimental", cancelGraceMs: 5000 }],
    };
    const form = renderShort(config);
    expect(screen.getByText(/Also set in the file: Human input mode/)).toBeTruthy();
    const extras = screen.getByRole("button", { name: "More agent settings" });
    expect(screen.getByText("Includes settings set in the file only.")).toBeTruthy();
    fireEvent.click(extras);
    expect(screen.getByText(/Also set in the file: Native tool hook, Cancel grace/)).toBeTruthy();
    fireEvent.change(screen.getByLabelText(/^Command/), { target: { value: "claude-next" } });
    expect(form.onEdit).toHaveBeenLastCalledWith([
      { kind: "set", path: ["agents", 0, "command"], value: "claude-next" },
    ]);
    expect(form.current()).toMatchObject({
      humanInput: { mode: "auto" },
      agents: [{ command: "claude-next", nativeToolHook: "experimental", cancelGraceMs: 5000 }],
    });
  });

  it("opens the group holding a field with an error, and names an error on a file-only key", () => {
    renderShort(FIRST_RUN, [
      { path: ["limits", "maxAgentSessions"], message: "Must be positive." },
      { path: ["agents", 0, "cancelGraceMs"], message: "Must be a whole number." },
    ]);
    const limits = screen.getByRole("button", { name: "Concurrency limits" });
    expect(limits.getAttribute("aria-expanded")).toBe("true");
    const file = screen.getByRole("region", { name: "Errors in settings set in the file" });
    expect(within(file).getByText("Cancel grace (agents[0].cancelGraceMs): Must be a whole number.")).toBeTruthy();
    expect(within(file).getByRole("button", { name: "Show in Edit YAML" })).toBeTruthy();
  });

  it("edits an agent's roles as one comma-separated field", () => {
    const form = renderShort(FIRST_RUN);
    const roles = screen.getByLabelText<HTMLInputElement>(/^Roles/);
    expect(roles.value).toBe("builder");
    fireEvent.change(roles, { target: { value: "builder, " } });
    expect(roles.value).toBe("builder, ");
    expect(form.onEdit).not.toHaveBeenCalled();
    fireEvent.change(roles, { target: { value: "builder, reviewer" } });
    expect(form.onEdit).toHaveBeenLastCalledWith([
      { kind: "set", path: ["agents", 0, "roles"], value: ["builder", "reviewer"] },
    ]);
  });

  it("keeps the item editor for roles a comma field could not hold, so appending one keeps the others", () => {
    const form = renderShort({ ...FIRST_RUN, agents: [{ ...FIRST_RUN.agents[0], roles: ["qa,review", " lead"] }] });
    expect(screen.queryByText(/Separate with commas/)).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "Add role" }));
    expect(form.onEdit).toHaveBeenLastCalledWith([
      { kind: "insert", path: ["agents", 0, "roles"], index: 2, value: "" },
    ]);
    expect(form.current()).toMatchObject({ agents: [{ roles: ["qa,review", " lead", ""] }] });
  });

  it("shows durations in seconds and writes milliseconds", () => {
    const form = renderShort({ ...FIRST_RUN, agents: [{ ...FIRST_RUN.agents[0], turnTimeoutMs: 600_000 }] });
    fireEvent.click(screen.getByRole("button", { name: "More agent settings" }));
    const field = screen.getByLabelText<HTMLInputElement>(/^Turn time limit \(seconds\)/);
    expect(field.value).toBe("600");
    fireEvent.change(field, { target: { value: "30" } });
    expect(form.onEdit).toHaveBeenLastCalledWith([
      { kind: "set", path: ["agents", 0, "turnTimeoutMs"], value: 30_000 },
    ]);
  });

  it("offers workspace kinds in words and keeps Kepler out unless the file uses it", () => {
    renderShort(FIRST_RUN);
    const kind = screen.getByRole("button", { name: "Where work happens variant" });
    expect(kind.textContent).toBe("This folder");
    fireEvent.click(kind);
    expect(screen.getByRole("menuitem", { name: "A worktree per work item" })).toBeTruthy();
    expect(screen.queryByRole("menuitem", { name: "Kepler task" })).toBeNull();
  });
});

describe("one place per concept in the settings form (#1365)", () => {
  const CATALOG = {
    ...FIRST_RUN,
    capabilities: {
      mcpServers: { github: { command: "gh-mcp" }, files: { command: "fs-mcp" } },
      skills: { review: { path: "skills/review" } },
      workspace: { mcpServers: { enable: ["github"] } },
    },
  };

  it("reads and writes a scope's selection the way the resolver reads it", () => {
    expect(capabilitySetting({ enable: ["a"] }, "a")).toEqual({ state: "on", available: false });
    expect(capabilitySetting({ disable: ["a"] }, "a")).toEqual({ state: "off", available: false });
    expect(capabilitySetting({ replace: ["b"] }, "a")).toEqual({ state: "off", available: false });
    expect(capabilitySetting({ available: ["a"] }, "a")).toEqual({ state: "inherit", available: true });
    expect(capabilitySetting(undefined, "a")).toEqual({ state: "inherit", available: false });
    // On and open to workflows are separate: a valid selection may hold both.
    expect(capabilitySetting({ enable: ["a"], available: ["a"] }, "a")).toEqual({ state: "on", available: true });
    expect(withCapabilityState(undefined, "a", "on")).toEqual({ enable: ["a"] });
    expect(withCapabilityState({ enable: ["a"] }, "a", "off")).toEqual({ disable: ["a"] });
    expect(withCapabilityState({ enable: ["a"] }, "a", "inherit")).toBeUndefined();
    expect(withCapabilityState({ replace: ["a", "b"] }, "a", "off")).toEqual({ replace: ["b"] });
    expect(withCapabilityState({ replace: ["a"] }, "a", "off")).toEqual({ replace: [] });
    // Changing on/off keeps the workflow permission, except Off, which the resolver refuses beside it.
    expect(withCapabilityState({ available: ["a"] }, "a", "on")).toEqual({ available: ["a"], enable: ["a"] });
    expect(withCapabilityState({ enable: ["a"], available: ["a"] }, "a", "off")).toEqual({ disable: ["a"] });
    expect(withCapabilityState({ replace: ["a"], available: ["a"] }, "a", "off")).toEqual({
      replace: [],
      available: ["a"],
    });
    expect(withAvailable({ enable: ["b"], disable: [] }, "a", true)).toEqual({
      enable: ["b"],
      disable: [],
      available: ["a"],
    });
    expect(withAvailable({ disable: ["a"] }, "a", true)).toEqual({ available: ["a"] });
    expect(withAvailable({ enable: ["a"], available: ["a"] }, "a", false)).toEqual({ enable: ["a"] });
    // An agent's `available` leaves an entry the workspace turned on still on.
    expect(activeAfter({ available: ["a"] }, "a", true)).toBe(true);
  });

  it("shows a workspace-enabled tool as on for an agent whose scope only makes it available", () => {
    renderShort({
      ...CATALOG,
      agents: [{ ...FIRST_RUN.agents[0], capabilities: { mcpServers: { available: ["github"] } } }],
    });
    fireEvent.click(screen.getByRole("button", { name: "More agent settings" }));
    const scope = screen.getByRole("group", { name: "Tools and skills for this agent" });
    expect(within(scope).getByRole("button", { name: "MCP server github" }).textContent).toBe("As inherited (On)");
    expect(
      within(scope).getByRole("checkbox", { name: "Allow workflows to turn on MCP server github here" }),
    ).toHaveProperty("checked", true);
    expect(within(scope).getByRole("button", { name: "MCP server files" }).textContent).toBe("As inherited (Off)");
  });

  it("shows an entry both on and open to workflows as both, and keeps both through an edit", () => {
    const form = renderShort({
      ...CATALOG,
      capabilities: {
        ...CATALOG.capabilities,
        workspace: { mcpServers: { enable: ["github"], available: ["github"] } },
      },
    });
    fireEvent.click(screen.getByRole("button", { name: "Tools and skills" }));
    const scope = screen.getByRole("group", { name: "Every agent starts with" });
    expect(within(scope).getByRole("button", { name: "MCP server github" }).textContent).toBe("On");
    const open = within(scope).getByRole("checkbox", { name: "Allow workflows to turn on MCP server github here" });
    expect(open).toHaveProperty("checked", true);
    fireEvent.click(within(scope).getByRole("checkbox", { name: "Allow workflows to turn on skill review here" }));
    expect(form.onEdit).toHaveBeenLastCalledWith([
      { kind: "set", path: ["capabilities", "workspace", "skills"], value: { available: ["review"] } },
    ]);
    expect(form.current()).toMatchObject({
      capabilities: { workspace: { mcpServers: { enable: ["github"], available: ["github"] } } },
    });
  });

  it("draws one checklist per scope in place of its eight lists, writing the same keys", () => {
    const form = renderShort(CATALOG);
    fireEvent.click(screen.getByRole("button", { name: "Tools and skills" }));
    const scope = screen.getByRole("group", { name: "Every agent starts with" });
    expect(within(scope).queryByText(/only these|turn on$|turn off$/)).toBeNull();
    const github = within(scope).getByRole("button", { name: "MCP server github" });
    expect(github.textContent).toBe("On");
    expect(within(scope).getByRole("button", { name: "Skill review" }).textContent).toBe("As inherited (Off)");
    fireEvent.click(within(scope).getByRole("checkbox", { name: "Allow workflows to turn on MCP server files here" }));
    expect(form.onEdit).toHaveBeenLastCalledWith([
      {
        kind: "set",
        path: ["capabilities", "workspace", "mcpServers"],
        value: { enable: ["github"], available: ["files"] },
      },
    ]);
  });

  it("keeps a file nobody edited exactly as it was", () => {
    const form = renderShort(CATALOG);
    for (const name of ["Tools and skills", "Concurrency limits", "Role overrides", "More agent settings"])
      fireEvent.click(screen.getByRole("button", { name }));
    expect(form.onEdit).not.toHaveBeenCalled();
    expect(form.current()).toBe(CATALOG);
  });

  it("holds every session cap under Concurrency limits, and none in an agent's own settings", () => {
    const form = renderShort({
      ...FIRST_RUN,
      agents: [{ ...FIRST_RUN.agents[0], maxSessions: 2 }],
      hosts: [{ id: "box", type: "ssh", host: "box.example", maxSessions: 4 }],
    });
    fireEvent.click(screen.getByRole("button", { name: "More agent settings" }));
    expect(screen.queryByLabelText(/^Sessions at once/)).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "Concurrency limits" }));
    expect(
      screen.getByLabelText<HTMLInputElement>(/^Agent claude: sessions at once/, { selector: "input" }).value,
    ).toBe("2");
    expect(screen.getByLabelText<HTMLInputElement>(/^Host box: sessions at once/, { selector: "input" }).value).toBe(
      "4",
    );
    expect(screen.getByText(/under Planning policy/)).toBeTruthy();
    fireEvent.change(screen.getByLabelText(/^Agent claude: sessions at once/, { selector: "input" }), {
      target: { value: "3" },
    });
    expect(form.onEdit).toHaveBeenLastCalledWith([{ kind: "set", path: ["agents", 0, "maxSessions"], value: 3 }]);
  });

  it("chooses which agent fills each role beside the roles agents list", () => {
    const form = renderShort({
      ...FIRST_RUN,
      agents: [FIRST_RUN.agents[0], { id: "codex", command: "codex-acp", roles: ["builder", "reviewer"] }],
      roles: { planner: "codex" },
    });
    fireEvent.click(screen.getByRole("button", { name: "Role overrides" }));
    const builder = screen.getByLabelText<HTMLSelectElement>(/^builder/);
    expect(builder.value).toBe("");
    expect(builder.options[0]?.textContent).toBe("First listing it (claude)");
    expect(screen.getByLabelText<HTMLSelectElement>(/^planner/).value).toBe("codex");
    fireEvent.change(builder, { target: { value: "codex" } });
    expect(form.onEdit).toHaveBeenLastCalledWith([{ kind: "set", path: ["roles", "builder"], value: "codex" }]);
    fireEvent.change(screen.getByLabelText(/^planner/), { target: { value: "" } });
    expect(form.onEdit).toHaveBeenLastCalledWith([{ kind: "remove", path: ["roles", "planner"] }]);
  });

  it("links an agent's permissions to Agents instead of drawing them as fields (#1365)", () => {
    const form = renderShort(
      { ...FIRST_RUN, agents: [{ ...FIRST_RUN.agents[0], permissions: { default: "ask", rules: [] } }] },
      [{ path: ["agents", 0, "permissions", "default"], message: "Must be allow, ask or deny." }],
    );
    const extras = screen.getByRole("button", { name: "More agent settings" });
    if (extras.getAttribute("aria-expanded") !== "true") fireEvent.click(extras);
    const group = screen.getByRole("group", { name: "Permissions" });
    expect(within(group).queryByRole("combobox")).toBeNull();
    expect(within(group).getByText("agents[0].permissions.default: Must be allow, ask or deny.")).toBeTruthy();
    fireEvent.click(within(group).getByRole("button", { name: "Edit permissions for claude" }));
    expect(form.onOpenPermissions).toHaveBeenCalledWith("claude");
  });
});

/** The schema as a daemon from before #1367 describes it: no presentation on any node. */
function withoutPresentation(node: FieldShape): FieldShape {
  const { presentation: _dropped, ...rest } = node;
  switch (rest.kind) {
    case "object":
      return {
        ...rest,
        fields: Object.fromEntries(Object.entries(rest.fields).map(([k, f]) => [k, withoutPresentation(f)])),
      };
    case "array":
      return { ...rest, item: withoutPresentation(rest.item) };
    case "record":
      return { ...rest, value: withoutPresentation(rest.value) };
    case "union":
      return {
        ...rest,
        branches: Object.fromEntries(Object.entries(rest.branches).map(([k, b]) => [k, withoutPresentation(b)])),
      };
    default:
      return rest;
  }
}

/** Every label and control name on screen, in order. */
const drawn = (): string[] =>
  [...document.querySelectorAll<HTMLElement>("label, button, [aria-label]")].map(
    (element) => element.getAttribute("aria-label") ?? element.textContent ?? "",
  );

describe("presentation from the daemon (#1367)", () => {
  it("draws the same settings from the daemon's presentation as from the app's own table", () => {
    renderShort(FIRST_RUN);
    const fromDaemon = drawn();
    cleanup();
    renderShort(FIRST_RUN, [], withoutPresentation(shape));
    expect(drawn()).toEqual(fromDaemon);
    expect(fromDaemon.some((text) => text.startsWith("Command"))).toBe(true);
  });

  it("takes the daemon's label and tier over the app's, so the daemon names its own keys", () => {
    const renamed = structuredClone(shape);
    if (renamed.kind !== "object") throw new Error("Expected an object root.");
    const agents = renamed.fields.agents;
    if (agents?.kind !== "array") throw new Error("Expected the agents list.");
    const item = agents.item;
    const local = item.kind === "union" ? item.branches.local : item;
    if (local?.kind !== "object" || !local.fields.command?.presentation) throw new Error("Expected a command field.");
    // A clone of the daemon's answer, so its nodes are ours to change.
    Object.assign(local.fields.command, {
      presentation: { ...local.fields.command.presentation, label: "Launch command" },
    });
    Object.assign(local.fields.name!, {
      presentation: { ...local.fields.name!.presentation!, tier: "hidden", group: "agents" },
    });
    renderShort(FIRST_RUN, [], renamed);
    expect(screen.getByLabelText(/^Launch command/)).toBeTruthy();
    expect(screen.queryByLabelText(/^Display name/)).toBeNull();
  });

  it("draws an advanced group a newer daemon sends and this app does not know, named from its id", () => {
    const newer = structuredClone(shape);
    if (newer.kind !== "object") throw new Error("Expected an object root.");
    const moved = (key: string, group: string): void => {
      const node = newer.fields[key];
      if (!node?.presentation) throw new Error(`Expected ${key} to carry presentation.`);
      Object.assign(node, { presentation: { ...node.presentation, tier: "advanced", group } });
    };
    moved("secrets", "experimental-flags");
    // A group id that is also a property every object has is still only an id.
    moved("capabilities", "constructor");
    renderShort({ ...FIRST_RUN, secrets: { token: { env: "TOKEN" } } }, [], newer);
    const advanced = screen.getByRole("region", { name: "Advanced" });
    const flags = within(advanced).getByRole("button", { name: "Experimental flags" });
    expect(within(advanced).getByRole("button", { name: "Constructor" })).toBeTruthy();
    fireEvent.click(flags);
    expect(flags.getAttribute("aria-expanded")).toBe("true");
    expect(document.querySelector('[data-group="experimental-flags"]')?.textContent).toContain("Credentials");
  });
});
