// @vitest-environment happy-dom
/** #1362: the settings form's short view over the daemon's real schema description. */
import { afterEach, describe, expect, it, vi } from "vitest";
import { cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { useState, type JSX } from "react";
import { ConfigFormSchemaSchema } from "@orca/protocol";
import { describeConfigFormSchema } from "../../../daemon/src/config-form-schema.js";
import { StructuredForm } from "../src/config/structured-form/structured-form.js";
import { projectEdits } from "../src/config/structured-form/collection-model.js";
import type { EditIntent, FieldError, FieldShape } from "../src/config/structured-form/contracts.js";
import { PRESENTATION, shapeSpellings } from "../src/config/structured-form/presentation.js";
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

function renderShort(initial: unknown, errors: readonly FieldError[] = []) {
  h = harness();
  const Providers = h.Providers;
  const onEdit = vi.fn<(edits: readonly EditIntent[]) => void>();
  const onShowRaw = vi.fn();
  let current = initial;
  function Subject(): JSX.Element {
    const [value, setValue] = useState(initial);
    return (
      <StructuredForm
        shape={shape}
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
  return { onEdit, onShowRaw, current: () => current };
}

/** What a person can operate: fields, menus and buttons, outside the collapsed groups' own toggles. */
const controls = (): HTMLElement[] =>
  [...document.querySelectorAll<HTMLElement>("input, select, textarea, button")].filter(
    (element) => !element.classList.contains("orca-config__disclosure"),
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
    expect(screen.queryByRole("button", { name: "Hosts" })).toBeNull();
    expect(screen.queryByRole("button", { name: "Remote daemons" })).toBeNull();
    expect(screen.getByText(/Hosts and Remote daemons are added in Edit YAML/)).toBeTruthy();
    cleanup();
    renderShort({ ...FIRST_RUN, hosts: [{ id: "box", type: "ssh", host: "box.example" }] });
    expect(screen.getByRole("button", { name: "Hosts" })).toBeTruthy();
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
