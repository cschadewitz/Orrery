// @vitest-environment happy-dom
/**
 * Renaming a prompt template from the app (#1606): the Prompts list's Rename, the sheet's
 * review for the typed id (where the file goes, what is rewritten, drafts left alone), a rename
 * sent with exactly the reviewed guards and token, and the list moving to the new id. The daemon
 * half is in `packages/daemon/test/template-rename-1606.test.ts`.
 */
import { useState } from "react";
import { cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, describe, expect, it } from "vitest";
import type { ConfigApplyResult, ConfigGetResult, TemplateCatalog, TemplateRenameResult } from "@orrery/protocol";
import type { TemplateBridge } from "../../src/template-bridge.js";
import { ConfigProvider } from "../src/config/config-context.js";
import { promptsUrl, resolveRoute } from "../src/route-table.js";
import { PromptsSurface } from "../src/template-authoring/prompts-surface.js";
import { templateRenameBlockers, templateRenameUpdateLabel } from "../src/template-authoring/rename-template-sheet.js";
import { fakeBridge } from "./fake-bridge.js";
import { CONFIG_GET } from "./fixtures-config.js";
import { harness, stubMatchMedia } from "./harness.js";

const disposers: (() => void)[] = [];
afterEach(() => {
  cleanup();
  while (disposers.length) disposers.pop()?.();
});

const TOKEN = "a".repeat(64);
const asset = (id: string): TemplateCatalog["assets"][number] => ({
  key: `key:${id}`,
  id,
  version: "1",
  revision: `source-${id}`,
  requires: [],
  partials: [],
  usedBy: [],
  source: { state: "available", text: `---\nid: ${id}\nversion: "1"\n---\nBody of ${id}.\n` },
});

function mount(
  options: {
    methods?: string[];
    review?: Partial<TemplateRenameResult>;
    stale?: boolean;
    apply?: ConfigApplyResult["outcome"];
    refuse?: boolean;
  } = {},
) {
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
      "templates.get",
      "templates.validate",
      "templates.preview",
      "templates.save",
      "templates.publish",
      "templates.rename",
    ],
  });
  const config = (): ConfigGetResult => ({
    ...CONFIG_GET,
    config: { ...CONFIG_GET.config, revision: "rev-1" },
    generation: {
      savedRevision: "rev-1",
      activeRevision: "rev-1",
      activeGeneration: "generation-1",
      state: "active",
      restartRequired: [],
    },
  });
  fake.script({ "config.get": () => ({ ok: true, result: config() }) });
  let assets = [asset("review"), asset("intro")];
  let catalogRevision = "catalog-1";
  const catalog = (): TemplateCatalog => ({
    target,
    catalogRevision,
    contextRevision: "context-1",
    configRevision: "rev-1",
    generation: "generation-1",
    assets,
    assignments: [],
    workflows: [],
    errors: [],
  });
  const calls: { method: string; params: Record<string, unknown> }[] = [];
  fake.bridge.templates = {
    call: async (method: string, raw: unknown) => {
      const params = raw as Record<string, unknown>;
      calls.push({ method, params });
      if (method === "templates.get") return { ok: true, result: catalog() };
      if (method === "templates.rename") {
        const id = String(params.key).slice("key:".length);
        const newId = String(params.newId);
        const write = params.validateOnly !== true;
        if (options.refuse)
          return {
            ok: false,
            error: { code: "CONFIG_INVALID", message: `A file is already at templates/${newId}.md.` },
          };
        if (write) {
          if (options.stale) return { ok: false, error: { code: "CONFIG_STALE", message: "stale" } };
          assets = assets.map((item) => (item.key === params.key ? { ...asset(newId), key: `key:${newId}` } : item));
          catalogRevision = "catalog-2";
        }
        return {
          ok: true,
          result: {
            renamed: write,
            id,
            newId,
            path: `templates/${id}.md`,
            newPath: `templates/${newId}.md`,
            updates: ["ship:build", "template:outer", "text:ship:ask"],
            unchecked: [],
            drafts: [],
            reviewToken: TOKEN,
            ...options.review,
            ...(write
              ? {
                  apply: {
                    outcome: options.apply ?? "applied",
                    status: {
                      savedRevision: "rev-1",
                      activeGeneration: "generation-2",
                      activeRevision: "rev-1",
                      state: "active",
                      restartRequired: [],
                    },
                    validation: { errors: [] },
                  },
                }
              : {}),
            snapshot: catalog(),
          },
        };
      }
      throw new Error(`Unexpected method ${method}`);
    },
  } as TemplateBridge;
  disposers.push(fake.install());
  const h = harness();
  disposers.push(h.dispose);
  const opened: string[] = [];
  function Route() {
    const [url, setUrl] = useState(promptsUrl("review"));
    const route = resolveRoute(url);
    if (route?.kind !== "prompts") return null;
    return (
      <PromptsSurface
        templateId={route.templateId}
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
  const writes = () => calls.filter((c) => c.method === "templates.rename" && c.params.validateOnly !== true);
  const reviews = () => calls.filter((c) => c.method === "templates.rename" && c.params.validateOnly === true);
  return { calls, writes, reviews, opened };
}

async function open(id = "review") {
  fireEvent.click(await screen.findByRole("button", { name: `Rename ${id}` }));
  const dialog = await screen.findByRole("dialog", { name: `Rename ${id}` });
  return { dialog, input: within(dialog).getByRole("textbox", { name: /New id/ }) };
}

describe("what a template rename rewrites and what holds it back", () => {
  it("names each update and each source it could not check", () => {
    expect(templateRenameUpdateLabel("sdlc:plan")).toBe("Step plan of sdlc");
    expect(templateRenameUpdateLabel("template:intro")).toBe("The template intro");
    expect(templateRenameUpdateLabel("text:sdlc:ask")).toBe("An include in the text of step ask of sdlc");
    expect(templateRenameUpdateLabel("text:odd")).toBe("odd");
    expect(templateRenameBlockers({ unchecked: ["workflows/broken.yaml"] } as TemplateRenameResult)).toEqual([
      "workflows/broken.yaml could not be read, so it cannot be checked for uses.",
    ]);
  });
});

describe("renaming a prompt template (#1606)", () => {
  it("is absent where the daemon does not serve templates.rename", async () => {
    mount({ methods: ["config.get", "templates.get", "templates.save", "templates.publish"] });
    await screen.findByRole("navigation", { name: "Prompt templates" });
    expect(screen.queryByRole("button", { name: "Rename review" })).toBeNull();
  });

  it("reviews the typed id, renames with the reviewed guards and token, and opens the new id", async () => {
    const f = mount();
    const { dialog, input } = await open();
    expect(within(dialog).getByRole("button", { name: "Review" }).getAttribute("aria-disabled")).toBe("true");
    fireEvent.change(input, { target: { value: "critique" } });
    fireEvent.click(within(dialog).getByRole("button", { name: "Review" }));
    await within(dialog).findByText(/Saves it as templates\/critique.md instead of templates\/review.md/);
    within(dialog).getByText("Step build of ship");
    within(dialog).getByText("The template outer");
    within(dialog).getByText("An include in the text of step ask of ship");
    expect(f.reviews().map((c) => c.params)).toEqual([
      {
        target: { workspaceId: "workspace", instanceId: "daemon" },
        expectedCatalogRevision: "catalog-1",
        expectedConfigGeneration: "generation-1",
        key: "key:review",
        expectedSourceRevision: "source-review",
        newId: "critique",
        validateOnly: true,
      },
    ]);
    fireEvent.click(within(dialog).getByRole("button", { name: "Rename template" }));
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
    expect(f.writes().map((c) => c.params)).toEqual([
      {
        target: { workspaceId: "workspace", instanceId: "daemon" },
        expectedCatalogRevision: "catalog-1",
        expectedConfigGeneration: "generation-1",
        key: "key:review",
        expectedSourceRevision: "source-review",
        newId: "critique",
        reviewToken: TOKEN,
      },
    ]);
    // The daemon activated the rename; the app does not apply again.
    expect(f.calls.some((c) => c.method === "templates.publish")).toBe(false);
    expect(f.opened.at(-1)).toBe(promptsUrl("critique"));
  });

  it("drops the review when the id changes, so a rename is never sent for another id", async () => {
    const f = mount();
    const { dialog, input } = await open();
    fireEvent.change(input, { target: { value: "critique" } });
    fireEvent.submit(input.closest("form")!);
    await within(dialog).findByText(/Saves it as/);
    fireEvent.change(input, { target: { value: "intro" } });
    expect(within(dialog).queryByRole("button", { name: "Rename template" })).toBeNull();
    within(dialog).getByText("A template with the id intro already exists.");
    fireEvent.change(input, { target: { value: "other" } });
    expect(within(dialog).queryByRole("button", { name: "Rename template" })).toBeNull();
    expect(f.writes()).toEqual([]);
  });

  it("keeps the file when the daemon does, lists drafts, and holds back what it could not check", async () => {
    const f = mount({
      review: { newPath: "templates/review.md", updates: [], drafts: ["ship"], unchecked: ["workflows/broken.yaml"] },
    });
    const { dialog, input } = await open();
    fireEvent.change(input, { target: { value: "critique" } });
    fireEvent.click(within(dialog).getByRole("button", { name: "Review" }));
    await within(dialog).findByText(/Keeps it in templates\/review.md with the new id/);
    within(dialog).getByText("ship");
    within(dialog).getByText(/workflows\/broken.yaml could not be read/);
    expect(within(dialog).queryByText("Nothing else uses it.")).toBeNull();
    fireEvent.click(within(dialog).getByRole("button", { name: "Rename template" }));
    expect(f.writes()).toEqual([]);
  });

  it("says nothing else uses it when the review rewrites nothing", async () => {
    mount({ review: { updates: [] } });
    const { dialog, input } = await open();
    fireEvent.change(input, { target: { value: "critique" } });
    fireEvent.click(within(dialog).getByRole("button", { name: "Review" }));
    await within(dialog).findByText("Nothing else uses it.");
  });

  it("asks for a new review when the catalog changed, and never sends a review twice", async () => {
    const f = mount({ stale: true });
    const { dialog, input } = await open();
    fireEvent.change(input, { target: { value: "critique" } });
    fireEvent.click(within(dialog).getByRole("button", { name: "Review" }));
    await within(dialog).findByText(/Saves it as/);
    fireEvent.click(within(dialog).getByRole("button", { name: "Rename template" }));
    await within(dialog).findByText(/changed since this review/);
    fireEvent.click(within(dialog).getByRole("button", { name: "Rename template" }));
    expect(f.writes()).toHaveLength(1);
    fireEvent.click(within(dialog).getByRole("button", { name: "Review again" }));
    await waitFor(() => expect(f.reviews()).toHaveLength(2));
  });

  it("says when the renamed catalog waits for a restart, then opens the new id", async () => {
    const f = mount({ apply: "restart-required" });
    const { dialog, input } = await open();
    fireEvent.change(input, { target: { value: "critique" } });
    fireEvent.click(within(dialog).getByRole("button", { name: "Review" }));
    await within(dialog).findByText(/Saves it as/);
    fireEvent.click(within(dialog).getByRole("button", { name: "Rename template" }));
    await within(dialog).findByText(/Renamed review to critique. It applies to launches once the daemon restarts./);
    fireEvent.click(within(dialog).getByRole("button", { name: "Close" }));
    expect(f.opened.at(-1)).toBe(promptsUrl("critique"));
  });

  it("shows a refused review and lets it be asked again", async () => {
    const f = mount({ refuse: true });
    const { dialog, input } = await open();
    fireEvent.change(input, { target: { value: "critique" } });
    fireEvent.click(within(dialog).getByRole("button", { name: "Review" }));
    await within(dialog).findByText("A file is already at templates/critique.md.");
    fireEvent.click(within(dialog).getByRole("button", { name: "Review again" }));
    await waitFor(() => expect(f.reviews()).toHaveLength(2));
    expect(f.writes()).toEqual([]);
  });

  it("refuses an id that is not one before asking for a review", async () => {
    const f = mount();
    const { dialog, input } = await open();
    fireEvent.change(input, { target: { value: "x/../y" } });
    within(dialog).getByText(/Use letters, digits/);
    expect(f.reviews()).toEqual([]);
  });
});
