// @vitest-environment happy-dom
/** #1364: an agent's arguments and environment are editable in the form without being echoed back. */
import { afterEach, describe, expect, it, vi } from "vitest";
import { cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { useState, type JSX } from "react";
import { ConfigFormSchemaSchema } from "@orrery/protocol";
import { parse as parseYaml } from "yaml";
import { describeConfigFormSchema } from "../../../daemon/src/config-form-schema.js";
import { lowerConfigEdits } from "../../../daemon/src/config-collection-edits.js";
import { LITERAL_REFUSED, StructuredForm } from "../src/config/structured-form/structured-form.js";
import { argumentCount, argumentLines } from "../src/config/structured-form/agent-arguments.js";
import { projectEdits } from "../src/config/structured-form/collection-model.js";
import type { EditAccess, EditIntent, FieldShape } from "../src/config/structured-form/contracts.js";
import { PRESENTATION } from "../src/config/structured-form/presentation.js";
import { configurationReferenceChoices } from "../src/config/reference-choices.js";
import { configurationChanges } from "../src/config/configuration-adapter.js";
import { harness, type Harness } from "./harness.js";

const shape = ConfigFormSchemaSchema.parse(describeConfigFormSchema()).root as FieldShape;
const TOKEN = "sk-live-0123456789";
const LITERAL = "literal-value-42";
const WORKSPACE = { provider: "local", root: "." };

let h: Harness | undefined;
afterEach(() => {
  cleanup();
  h?.dispose();
  h = undefined;
});

function renderForm(
  initial: unknown,
  access: (edits: readonly EditIntent[]) => EditAccess = () => ({ allowed: true }),
) {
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
        errors={[]}
        access={access}
        rowKey={(path, index) => `${path.join(".")}:${index}`}
        onEdit={(edits) => {
          onEdit(edits);
          current = projectEdits(value, edits);
          setValue(current);
        }}
        onShowRaw={onShowRaw}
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
  return { onEdit, onShowRaw, current: () => current };
}

/** Every value a person could read on screen: text and the values of fields. */
const onScreen = (): string =>
  [
    document.body.textContent ?? "",
    ...[...document.querySelectorAll<HTMLInputElement | HTMLTextAreaElement>("input, textarea")].map((el) => el.value),
  ].join("\n");

const argumentsGroup = (): HTMLElement => screen.getByRole("group", { name: "Arguments" });

describe("an agent's arguments in the settings form (#1364)", () => {
  it("creates a Gemini CLI agent from the form alone", () => {
    const form = renderForm({ agents: [], workspace: WORKSPACE });
    fireEvent.click(screen.getByRole("button", { name: "Add agent" }));
    fireEvent.change(screen.getByLabelText(/^Agent id/), { target: { value: "gemini" } });
    fireEvent.change(screen.getByLabelText(/^Command/), { target: { value: "gemini" } });
    fireEvent.change(within(argumentsGroup()).getByLabelText(/^New argument/), { target: { value: "--acp" } });
    fireEvent.click(within(argumentsGroup()).getByRole("button", { name: "Add argument" }));
    expect(form.current()).toMatchObject({ agents: [{ id: "gemini", command: "gemini", args: ["--acp"] }] });
    // The daemon lowers the same edits onto the file (its save is covered in the daemon's
    // configuration-studio integration test).
    const edits = form.onEdit.mock.calls.flatMap(([batch]) => batch);
    const text = lowerConfigEdits(
      "agents: []\nworkspace:\n  provider: local\n  root: .\n",
      structuredClone(edits) as never,
    );
    expect(parseYaml(text)).toMatchObject({ agents: [{ id: "gemini", command: "gemini", args: ["--acp"] }] });
  });

  it("shows how many arguments are set, and their values only after a reveal for that agent", () => {
    renderForm({
      agents: [
        { id: "codex", command: "codex-acp", args: ["--token", TOKEN] },
        { id: "other", command: "other-acp", args: ["--other-secret-flag"] },
      ],
      workspace: WORKSPACE,
    });
    const [first, second] = screen.getAllByRole("group", { name: "Arguments" });
    expect(within(first!).getByText(/^2\sarguments set\. Values are not shown\.$/)).toBeTruthy();
    expect(within(second!).getByText(/^1\sargument set\. Its value is not shown\.$/)).toBeTruthy();
    expect(onScreen()).not.toContain(TOKEN);
    expect(onScreen()).not.toContain("--other-secret-flag");
    // The short view no longer lists them as set only in the file.
    expect(screen.queryByText(/Also set in the file: .*Arguments/)).toBeNull();
    const show = within(first!).getByRole("button", { name: "Show arguments" });
    expect(show.getAttribute("aria-expanded")).toBe("false");
    fireEvent.click(show);
    expect(within(first!).getByLabelText<HTMLInputElement>(/^Argument 2/).value).toBe(TOKEN);
    // Revealing one agent's arguments reveals no other agent's.
    expect(onScreen()).not.toContain("--other-secret-flag");
    fireEvent.click(within(first!).getByRole("button", { name: "Hide arguments" }));
    expect(onScreen()).not.toContain(TOKEN);
  });

  it("adds, replaces, edits, removes and clears without reading the values first", () => {
    const form = renderForm({ agents: [{ id: "a", command: "agent", args: ["--old", TOKEN] }], workspace: WORKSPACE });
    const group = argumentsGroup();
    fireEvent.change(within(group).getByLabelText(/^New argument/), { target: { value: "--verbose" } });
    fireEvent.click(within(group).getByRole("button", { name: "Add argument" }));
    expect(form.onEdit).toHaveBeenLastCalledWith([
      { kind: "insert", path: ["agents", 0, "args"], index: 2, value: "--verbose" },
    ]);
    expect(within(group).getByLabelText<HTMLInputElement>(/^New argument/).value).toBe("");
    fireEvent.click(within(group).getByRole("button", { name: "Replace all arguments" }));
    fireEvent.change(within(group).getByLabelText(/^New arguments/), { target: { value: "--acp\n\n--model x\r\n" } });
    fireEvent.click(within(group).getByRole("button", { name: "Replace" }));
    expect(form.onEdit).toHaveBeenLastCalledWith([
      { kind: "set", path: ["agents", 0, "args"], value: ["--acp", "--model x"] },
    ]);
    expect(within(group).queryByLabelText(/^New arguments/)).toBeNull();
    fireEvent.click(within(group).getByRole("button", { name: "Show arguments" }));
    fireEvent.change(within(group).getByLabelText(/^Argument 2/), { target: { value: "--model y" } });
    expect(form.onEdit).toHaveBeenLastCalledWith([{ kind: "set", path: ["agents", 0, "args", 1], value: "--model y" }]);
    fireEvent.click(within(group).getByRole("button", { name: "Remove argument 1" }));
    expect(form.onEdit).toHaveBeenLastCalledWith([{ kind: "remove", path: ["agents", 0, "args", 0] }]);
    fireEvent.click(within(group).getByRole("button", { name: "Clear arguments" }));
    expect(form.onEdit).toHaveBeenLastCalledWith([{ kind: "remove", path: ["agents", 0, "args"] }]);
    expect(form.current()).toMatchObject({ agents: [{ id: "a" }] });
    expect((form.current() as { agents: object[] }).agents[0]).not.toHaveProperty("args");
  });

  it("starts a list on an agent that has none, and cancels a replacement without an edit", () => {
    const form = renderForm({ agents: [{ id: "a", command: "agent" }], workspace: WORKSPACE });
    const group = argumentsGroup();
    expect(within(group).getByText("No arguments.")).toBeTruthy();
    expect(within(group).queryByRole("button", { name: "Show arguments" })).toBeNull();
    expect(within(group).getByRole("button", { name: "Add argument" }).getAttribute("aria-disabled")).toBe("true");
    fireEvent.click(within(group).getByRole("button", { name: "Replace all arguments" }));
    fireEvent.click(within(group).getByRole("button", { name: "Cancel" }));
    expect(form.onEdit).not.toHaveBeenCalled();
    fireEvent.change(within(group).getByLabelText(/^New argument/), { target: { value: "--acp" } });
    fireEvent.click(within(group).getByRole("button", { name: "Add argument" }));
    expect(form.onEdit).toHaveBeenLastCalledWith([{ kind: "set", path: ["agents", 0, "args"], value: ["--acp"] }]);
  });

  it("disables every write when the edit is not allowed, and sends nothing", () => {
    const form = renderForm({ agents: [{ id: "a", command: "agent", args: ["--x"] }], workspace: WORKSPACE }, () => ({
      allowed: false,
      reason: "Read only.",
    }));
    const group = argumentsGroup();
    fireEvent.change(within(group).getByLabelText(/^New argument/), { target: { value: "--acp" } });
    const add = within(group).getByRole("button", { name: "Add argument" });
    expect(add.getAttribute("aria-disabled")).toBe("true");
    expect(add.getAttribute("title")).toBe("Read only.");
    expect(within(group).getByRole("button", { name: "Clear arguments" }).getAttribute("aria-disabled")).toBe("true");
    fireEvent.click(add);
    expect(form.onEdit).not.toHaveBeenCalled();
  });

  it("points arguments it cannot edit to Edit YAML", () => {
    const form = renderForm({ agents: [{ id: "a", command: "agent", args: "--not-a-list" }], workspace: WORKSPACE });
    const group = argumentsGroup();
    expect(within(group).getByText(/cannot edit/)).toBeTruthy();
    expect(onScreen()).not.toContain("--not-a-list");
    fireEvent.click(within(group).getByRole("button", { name: "Edit YAML" }));
    expect(form.onShowRaw).toHaveBeenCalled();
  });

  it("words counts and splits lines without trimming what was typed", () => {
    expect(argumentCount(undefined)).toBe("No arguments.");
    expect(argumentCount([])).toBe("No arguments.");
    expect(argumentLines(" a \n\nb")).toEqual([" a ", "b"]);
  });
});

describe("an agent's environment in the settings form (#1364)", () => {
  const config = {
    secrets: { gem: { host: "local", provider: "env", name: "GEMINI_KEY" } },
    agents: [
      { id: "gemini", command: "gemini", args: ["--acp"], env: { GEMINI_API_KEY: { secret: "gem" }, MODE: LITERAL } },
    ],
    workspace: WORKSPACE,
  };

  it("shows variable names, never a literal value, and binds new variables to declared secrets only", () => {
    const form = renderForm(config);
    fireEvent.click(screen.getByRole("button", { name: "More agent settings" }));
    const env = screen.getByRole("group", { name: "Environment" });
    expect(within(env).getByText("GEMINI_API_KEY")).toBeTruthy();
    expect(within(env).getByText("MODE")).toBeTruthy();
    expect(within(env).getByText(/Literal value withheld/)).toBeTruthy();
    expect(onScreen()).not.toContain(LITERAL);
    const name = within(env).getByLabelText(/^New Environment variable(?! secret)/);
    fireEvent.change(name, { target: { value: "TOKEN=abc" } });
    expect(within(env).getAllByText(LITERAL_REFUSED).length).toBeGreaterThan(1);
    expect(within(env).getByRole("button", { name: "Add Environment variable" }).getAttribute("aria-disabled")).toBe(
      "true",
    );
    fireEvent.change(name, { target: { value: "OTHER_KEY" } });
    const secret = within(env).getByLabelText(/^New Environment variable secret/);
    expect([...secret.querySelectorAll("option")].map((option) => option.textContent)).toEqual([
      "Choose secret",
      "gem",
    ]);
    fireEvent.change(secret, { target: { value: "gem" } });
    fireEvent.click(within(env).getByRole("button", { name: "Add Environment variable" }));
    expect(form.onEdit).toHaveBeenLastCalledWith([
      { kind: "set", path: ["agents", 0, "env", "OTHER_KEY"], value: { secret: "gem" } },
    ]);
  });

  it("never puts a variable name the form refuses in the page, and routes it to Edit YAML", () => {
    const malformed = "TOKEN=sk-malformed-key-123";
    const form = renderForm({
      ...config,
      agents: [{ ...config.agents[0], env: { [malformed]: "x", GOOD_NAME: { secret: "gem" } } }],
    });
    fireEvent.click(screen.getByRole("button", { name: "More agent settings" }));
    const env = screen.getByRole("group", { name: "Environment" });
    expect(within(env).getByText("GOOD_NAME")).toBeTruthy();
    expect(within(env).getByText("Variable not shown")).toBeTruthy();
    expect(document.body.innerHTML).not.toContain("sk-malformed-key-123");
    expect(onScreen()).not.toContain("sk-malformed-key-123");
    expect(form.onShowRaw).not.toHaveBeenCalled();
    fireEvent.click(within(env).getByRole("button", { name: "Edit YAML" }));
    expect(form.onShowRaw).toHaveBeenCalledWith(["agents", 0, "env"]);
  });

  it("offers the declared secrets for an agent's variable and nothing for other paths", () => {
    expect(configurationReferenceChoices(config, undefined, ["agents", 0, "env", "X", "secret"])).toEqual(["gem"]);
    expect(configurationReferenceChoices({ agents: [] }, undefined, ["agents", 0, "env", "X", "secret"])).toEqual([]);
    expect(configurationReferenceChoices(config, undefined, ["agents", 0, "env", "X"])).toBeUndefined();
  });
});

describe("review summaries after an argument or variable change (#1364)", () => {
  it("name the changed keys and withhold every value", () => {
    const before = { agents: [{ id: "a", command: "agent", args: ["--old"], env: { MODE: "one" } }] };
    const after = {
      agents: [{ id: "a", command: "agent", args: ["--old", TOKEN], env: { MODE: LITERAL, KEY: { secret: "s" } } }],
    };
    const changes = configurationChanges(shape, before, after);
    expect(changes.length).toBeGreaterThan(0);
    for (const change of changes) expect(change.valueDisplay).toBe("withheld");
    const serialized = JSON.stringify(changes);
    for (const value of [TOKEN, LITERAL, "--old", "one", '"s"']) expect(serialized).not.toContain(value);
    // An array is summarised whole, so the change is named at the agents list.
    expect(changes).toEqual([{ path: ["agents"], kind: "changed", valueDisplay: "withheld" }]);
  });
});
