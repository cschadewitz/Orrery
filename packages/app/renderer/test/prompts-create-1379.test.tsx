// @vitest-environment happy-dom
/**
 * A new prompt template from the app (#1379): the Prompts tab's empty state and New template
 * button, the sheet that says where the file goes and adds the templates path when none covers
 * it, the daemon's refusal shown as it says it, and the new draft listed and saved through the
 * editor's reviewed Save with an exclusive create. Also the route and palette entry.
 */
import { useState } from "react";
import { cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { ConfigGetResult, TemplateCatalog } from "@orrery/protocol";
import type { TemplateBridge } from "../../src/template-bridge.js";
import { ConfigProvider } from "../src/config/config-context.js";
import { describeRoute, newPromptUrl, promptsUrl, resolveRoute } from "../src/route-table.js";
import { PromptsSurface } from "../src/template-authoring/prompts-surface.js";
import { deriveTemplateId, templateIdProblem } from "../src/template-authoring/new-template-sheet.js";
import { fakeBridge } from "./fake-bridge.js";
import { CONFIG_GET } from "./fixtures-config.js";
import { harness, stubMatchMedia } from "./harness.js";

const disposers: (() => void)[] = [];
afterEach(() => {
  cleanup();
  while (disposers.length) disposers.pop()?.();
});

const EMPTY = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";
const skeleton = (id: string, name: string) =>
  `---\nid: ${JSON.stringify(id)}\nname: ${JSON.stringify(name)}\nversion: "1"\nrequires: []\n---\nDescribe the step.\n`;

function mount(options: { covered?: boolean; methods?: string[]; refuse?: string; route?: "new" } = {}) {
  stubMatchMedia(1440);
  const fake = fakeBridge();
  const target = { workspaceId: "workspace", instanceId: "daemon" };
  fake.bridge.daemonConnection = {
    read: () => ({
      epoch: 1,
      identity: target,
      url: "http://localhost:7001",
      source: "bundled",
      environmentOverride: false,
    }),
    subscribe: () => () => {},
    show: () => {},
    onShow: () => () => {},
    connect: async () => ({ ok: true }),
    cancel: () => {},
    activate: () => {},
  };
  fake.connect({
    ...fake.connection,
    methods: options.methods ?? [
      "config.get",
      "config.set",
      "config.apply",
      "templates.get",
      "templates.validate",
      "templates.preview",
      "templates.save",
      "templates.publish",
      "templates.create",
    ],
  });
  let revision = "rev-1";
  let patterns: string[] | undefined = options.covered ? ["templates/**/*.md"] : [];
  const data = (): ConfigGetResult => ({
    ...CONFIG_GET,
    config: {
      ...CONFIG_GET.config,
      revision,
      parsed: { ...(CONFIG_GET.config.parsed as Record<string, unknown>), templates: patterns },
    },
    generation: {
      savedRevision: revision,
      activeRevision: revision,
      activeGeneration: "generation-1",
      state: "active",
      restartRequired: [],
    },
  });
  fake.script({ "config.get": () => ({ ok: true, result: data() }) });
  const order: string[] = [];
  const set = vi.fn(async () => {
    order.push("config.set");
    revision = "rev-2";
    patterns = ["templates/**/*.md"];
    return { ok: true as const, result: { document: { revision }, generation: { activeGeneration: "generation-1" } } };
  });
  const apply = vi.fn(async () => {
    order.push("config.apply");
    return {
      ok: true as const,
      result: {
        outcome: "applied",
        status: {
          savedRevision: revision,
          activeGeneration: "generation-1",
          activeRevision: revision,
          state: "active",
          restartRequired: [],
        },
        validation: { errors: [] },
      },
    };
  });
  let catalog = (): TemplateCatalog => ({
    target,
    catalogRevision: `catalog-${revision}`,
    contextRevision: "context-1",
    configRevision: revision,
    generation: "generation-1",
    assets: [],
    assignments: [],
    workflows: [],
    errors: [],
    createTarget: patterns?.length
      ? { folder: "templates", covered: true }
      : { folder: "templates", covered: false, pattern: "templates/**/*.md" },
  });
  const calls: { method: string; params: unknown }[] = [];
  fake.bridge.templates = {
    call: async (method: string, params: unknown) => {
      calls.push({ method, params });
      order.push(method);
      if (method === "templates.get") return { ok: true, result: catalog() };
      if (method === "templates.create") {
        if (options.refuse) return { ok: false, error: { code: "CONFIG_INVALID", message: options.refuse } };
        const { id, name } = params as { id: string; name: string };
        return { ok: true, result: { key: `key:${id}`, path: `templates/${id}.md`, text: skeleton(id, name) } };
      }
      if (method === "templates.validate")
        return {
          ok: true,
          result: {
            candidateRevision: "candidate-1",
            errors: [],
            compatibility: "compatible",
            changes: ["One new template source will be created at templates/security-review.md."],
          },
        };
      if (method === "templates.save") {
        const candidate = (params as { candidate: { key: string; text: string } }).candidate;
        const before = catalog;
        catalog = () => ({
          ...before(),
          catalogRevision: "catalog-saved",
          assets: [
            {
              key: candidate.key,
              id: "security-review",
              version: "1",
              revision: "source-1",
              requires: [],
              partials: [],
              usedBy: [],
              source: { state: "available", text: candidate.text },
            },
          ],
        });
        return { ok: true, result: { status: "saved", candidateRevision: "candidate-1", snapshot: catalog() } };
      }
      throw new Error(`Unexpected method ${method}`);
    },
  } as TemplateBridge;
  disposers.push(fake.install());
  Object.assign(fake.bridge.config, { set, apply });
  const h = harness();
  disposers.push(h.dispose);
  const opened: string[] = [];
  function Route() {
    const [url, setUrl] = useState(options.route === "new" ? newPromptUrl() : promptsUrl());
    const route = resolveRoute(url);
    if (route?.kind !== "prompts") return null;
    return (
      <PromptsSurface
        templateId={route.templateId}
        createRequest={route.create ? route : undefined}
        onOpen={(next) => {
          opened.push(next);
          setUrl(next);
        }}
      />
    );
  }
  render(
    <h.Providers>
      <ConfigProvider>
        <Route />
      </ConfigProvider>
    </h.Providers>,
  );
  return { calls, order, set, apply, opened };
}

describe("the new template route and ids", () => {
  it("opens the sheet from orrery://prompts?new", () => {
    expect(resolveRoute(newPromptUrl())).toEqual({ kind: "prompts", surface: "workflows", create: true });
    expect(describeRoute({ kind: "prompts", surface: "workflows", create: true })).toEqual({
      type: "prompt template",
      id: "new prompt template",
    });
  });
  it("derives an id from a name and names what is wrong with one", () => {
    expect(deriveTemplateId("Security Review")).toBe("security-review");
    expect(deriveTemplateId("Review / Café checks!")).toBe("review/cafe-checks");
    expect(templateIdProblem("", new Set())).toBe("Give the template an id.");
    expect(templateIdProblem("../up", new Set())).toBe(
      "Use letters, digits, hyphens and underscores, with a slash between folder names.",
    );
    expect(templateIdProblem("sdlc/review", new Set(["sdlc/review"]))).toBe(
      "A template with the id sdlc/review already exists.",
    );
    expect(templateIdProblem("review/security", new Set())).toBeUndefined();
  });
});

describe("a new prompt template (#1379)", () => {
  it("on an empty catalog adds the templates path, creates, lists and saves the first template", async () => {
    const f = mount();
    expect(await screen.findByText("No prompt templates yet")).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "New prompt template" }));
    const dialog = await screen.findByRole("dialog", { name: "New prompt template" });
    expect(dialog.textContent).toContain("templates/**/*.md");
    expect(within(dialog).getByRole<HTMLInputElement>("checkbox").checked).toBe(true);
    fireEvent.change(within(dialog).getByRole("textbox", { name: /Name/ }), {
      target: { value: "Security review" },
    });
    expect(within(dialog).getByRole<HTMLInputElement>("textbox", { name: /Id/ }).value).toBe("security-review");
    expect(dialog.textContent).toContain("Saved as templates/security-review.md when you save it.");
    fireEvent.click(within(dialog).getByRole("button", { name: "Create prompt template" }));
    await waitFor(() => expect(f.opened).toContain(promptsUrl("security-review")));
    expect(f.set).toHaveBeenCalledWith({
      document: "config",
      expectedRevision: "rev-1",
      edits: [{ kind: "insert", path: ["templates"], index: 0, value: "templates/**/*.md" }],
    });
    // The folder is added and activated, the catalog read again, and only then the template derived.
    const create = f.order.indexOf("templates.create");
    expect(f.order.indexOf("config.apply")).toBeLessThan(create);
    expect(f.order.lastIndexOf("templates.get", create)).toBeGreaterThan(f.order.indexOf("config.apply"));
    expect(f.calls.find((call) => call.method === "templates.create")?.params).toEqual({
      target: { workspaceId: "workspace", instanceId: "daemon" },
      expectedCatalogRevision: "catalog-rev-2",
      expectedConfigGeneration: "generation-1",
      id: "security-review",
      name: "Security review",
    });

    // Listed as a draft among the prompt templates and open in the editor.
    const list = screen.getByRole("navigation", { name: "Prompt templates" });
    expect(within(list).getByRole("button", { name: /security-review/ }).textContent).toContain("draft");
    const source = await screen.findByRole<HTMLTextAreaElement>("textbox", { name: /^Prompt template text/ });
    expect(source.value).toBe(skeleton("security-review", "Security review"));
    fireEvent.change(source, { target: { value: source.value + "Check for secrets.\n" } });
    fireEvent.click(screen.getByRole("button", { name: "Validate and review" }));
    await waitFor(() =>
      expect(screen.getByRole("button", { name: "Save and apply" }).getAttribute("aria-disabled")).not.toBe("true"),
    );
    fireEvent.click(screen.getByRole("button", { name: "Save and apply" }));
    await waitFor(() => expect(f.calls.some((call) => call.method === "templates.save")).toBe(true));
    expect(f.calls.find((call) => call.method === "templates.save")?.params).toMatchObject({
      candidate: {
        key: "key:security-review",
        expectedSourceRevision: EMPTY,
        text: skeleton("security-review", "Security review") + "Check for secrets.\n",
      },
    });
  });

  it("shows the daemon's refusal as it says it and keeps the sheet open", async () => {
    const message = "Template ID security-review already exists in templates/old.md. Choose another ID.";
    mount({ covered: true, refuse: message, route: "new" });
    const dialog = await screen.findByRole("dialog", { name: "New prompt template" });
    expect(within(dialog).queryByRole("checkbox")).toBeNull();
    fireEvent.change(within(dialog).getByRole("textbox", { name: /Name/ }), {
      target: { value: "Security review" },
    });
    fireEvent.click(within(dialog).getByRole("button", { name: "Create prompt template" }));
    expect((await within(dialog).findByRole("alert")).textContent).toBe(message);
    expect(screen.getByRole("dialog", { name: "New prompt template" })).toBeTruthy();
  });

  it("offers nothing to create where the daemon does not serve templates.create", async () => {
    mount({
      methods: ["config.get", "templates.get", "templates.validate", "templates.preview", "templates.save"],
    });
    expect(await screen.findByText("No prompt templates yet")).toBeTruthy();
    expect(screen.queryByRole("button", { name: "New prompt template" })).toBeNull();
  });
});
