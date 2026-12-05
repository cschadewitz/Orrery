// @vitest-environment happy-dom
/**
 * Deleting a prompt template from the app (#1378): the Prompts list's Delete, the sheet's
 * review (the file, and the steps and templates that use it), a delete sent with exactly the
 * reviewed guards, and the catalog it acknowledged applied in the same press. The daemon half
 * is in `packages/daemon/test/template-authoring-service.test.ts`.
 */
import { useState } from "react";
import { cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, describe, expect, it } from "vitest";
import type { ConfigGetResult, TemplateCatalog, TemplateDeleteResult } from "@orrery/protocol";
import type { TemplateBridge } from "../../src/template-bridge.js";
import { ConfigProvider } from "../src/config/config-context.js";
import { promptsUrl, resolveRoute } from "../src/route-table.js";
import { PromptsSurface } from "../src/template-authoring/prompts-surface.js";
import { templateDeleteBlockers, templateUseLabel } from "../src/template-authoring/delete-template-sheet.js";
import { fakeBridge } from "./fake-bridge.js";
import { CONFIG_GET } from "./fixtures-config.js";
import { harness, stubMatchMedia } from "./harness.js";

const disposers: (() => void)[] = [];
afterEach(() => {
  cleanup();
  while (disposers.length) disposers.pop()?.();
});

const asset = (id: string, usedBy: string[] = []): TemplateCatalog["assets"][number] => ({
  key: `key:${id}`,
  id,
  version: "1",
  revision: `source-${id}`,
  requires: [],
  partials: [],
  usedBy,
  source: { state: "available", text: `---\nid: ${id}\nversion: "1"\n---\nBody of ${id}.\n` },
});

function mount(
  options: {
    methods?: string[];
    review?: Partial<TemplateDeleteResult>;
    stale?: boolean;
    /** Hold each key's review open until the test lets it through. */
    hold?: Map<string, Promise<void>>;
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
      "templates.delete",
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
      if (method === "templates.delete") {
        if (params.validateOnly === true) await options.hold?.get(String(params.key));
        if (params.validateOnly !== true) {
          if (options.stale) return { ok: false, error: { code: "CONFIG_STALE", message: "stale" } };
          assets = assets.filter((item) => item.key !== params.key);
          catalogRevision = "catalog-2";
        }
        return {
          ok: true,
          result: {
            written: params.validateOnly !== true,
            path: `templates/${String(params.key).slice("key:".length)}.md`,
            usedBy: [],
            unchecked: [],
            ...options.review,
            snapshot: catalog(),
          },
        };
      }
      if (method === "templates.publish")
        return {
          ok: true,
          result: {
            outcome: params.validateOnly === true ? "validated" : "applied",
            status: {
              savedRevision: "rev-1",
              activeGeneration: params.validateOnly === true ? "generation-1" : "generation-2",
              activeRevision: "rev-1",
              state: "active",
              restartRequired: [],
            },
            validation: { errors: [] },
          },
        };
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
  const writes = () => calls.filter((c) => c.method === "templates.delete" && c.params.validateOnly !== true);
  return { calls, writes, opened };
}

describe("what holds a template delete back", () => {
  it("names each use and each source it could not check", () => {
    expect(templateUseLabel("sdlc:plan")).toBe("Step plan of sdlc");
    expect(templateUseLabel("template:intro")).toBe("The template intro");
    expect(
      templateDeleteBlockers({
        written: false,
        path: "templates/review.md",
        usedBy: ["sdlc:plan", "template:intro"],
        unchecked: ["workflows/broken.yaml"],
        snapshot: {} as never,
      }),
    ).toEqual([
      "Step plan of sdlc uses it. Point it at another template first.",
      "The template intro uses it. Point it at another template first.",
      "workflows/broken.yaml could not be read, so it cannot be checked for uses.",
    ]);
  });
});

describe("deleting a prompt template (#1378)", () => {
  it("is absent where the daemon does not serve templates.delete", async () => {
    mount({ methods: ["config.get", "templates.get", "templates.save", "templates.publish"] });
    await screen.findByRole("navigation", { name: "Prompt templates" });
    expect(screen.queryByRole("button", { name: "Delete review" })).toBeNull();
  });

  it("deletes with the reviewed guards, applies the acknowledged catalog, and returns to the list", async () => {
    const f = mount();
    fireEvent.click(await screen.findByRole("button", { name: "Delete review" }));
    const dialog = await screen.findByRole("dialog", { name: "Delete review" });
    await within(dialog).findByText(/Deletes templates\/review.md/);
    expect(f.calls.find((c) => c.method === "templates.delete")?.params).toEqual({
      target: { workspaceId: "workspace", instanceId: "daemon" },
      expectedCatalogRevision: "catalog-1",
      expectedConfigGeneration: "generation-1",
      key: "key:review",
      expectedSourceRevision: "source-review",
      validateOnly: true,
    });
    fireEvent.click(within(dialog).getByRole("button", { name: "Delete template" }));
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
    expect(f.writes().map((c) => c.params)).toEqual([
      {
        target: { workspaceId: "workspace", instanceId: "daemon" },
        expectedCatalogRevision: "catalog-1",
        expectedConfigGeneration: "generation-1",
        key: "key:review",
        expectedSourceRevision: "source-review",
      },
    ]);
    // Applied against the catalog the delete acknowledged.
    const publishes = f.calls.filter((c) => c.method === "templates.publish");
    expect(publishes.map((c) => c.params.expectedCatalogRevision)).toEqual(["catalog-2", "catalog-2"]);
    expect(f.opened.at(-1)).toBe(promptsUrl());
    await waitFor(() => expect(screen.queryByText("review", { selector: ".orrery-tree-row__name" })).toBeNull());
  });

  it("holds the delete back while something uses the template, naming it", async () => {
    const f = mount({ review: { usedBy: ["sdlc:plan"] } });
    fireEvent.click(await screen.findByRole("button", { name: "Delete review" }));
    const dialog = await screen.findByRole("dialog", { name: "Delete review" });
    await within(dialog).findByText(/Step plan of sdlc uses it/);
    fireEvent.click(within(dialog).getByRole("button", { name: "Delete template" }));
    expect(f.writes()).toEqual([]);
  });

  it("asks for a new review when the catalog changed, and never sends a review twice", async () => {
    const f = mount({ stale: true });
    fireEvent.click(await screen.findByRole("button", { name: "Delete review" }));
    const dialog = await screen.findByRole("dialog", { name: "Delete review" });
    await within(dialog).findByText(/Deletes templates\/review.md/);
    fireEvent.click(within(dialog).getByRole("button", { name: "Delete template" }));
    await within(dialog).findByText(/changed since this review/);
    fireEvent.click(within(dialog).getByRole("button", { name: "Delete template" }));
    expect(f.writes()).toHaveLength(1);
    expect(f.calls.some((c) => c.method === "templates.publish")).toBe(false);
  });

  it("confirms only its own review, though another template's review finishes later", async () => {
    let release = () => {};
    const hold = new Map([["key:review", new Promise<void>((resolve) => (release = resolve))]]);
    const f = mount({ hold });
    // The first sheet's review is still in flight when it is closed.
    fireEvent.click(await screen.findByRole("button", { name: "Delete review" }));
    let dialog = await screen.findByRole("dialog", { name: "Delete review" });
    fireEvent.click(within(dialog).getByRole("button", { name: "Cancel" }));
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
    fireEvent.click(await screen.findByText("intro", { selector: ".orrery-tree-row__name" }));
    fireEvent.click(await screen.findByRole("button", { name: "Delete intro" }));
    dialog = await screen.findByRole("dialog", { name: "Delete intro" });
    await within(dialog).findByText(/Deletes templates\/intro.md/);
    // The older review of another template completes after this one.
    release();
    await waitFor(() =>
      expect(f.calls.filter((c) => c.method === "templates.delete" && c.params.validateOnly === true)).toHaveLength(2),
    );
    await new Promise((resolve) => setTimeout(resolve, 20));
    fireEvent.click(within(dialog).getByRole("button", { name: "Delete template" }));
    await waitFor(() => expect(f.writes()).toHaveLength(1));
    expect(f.writes()[0]!.params.key).toBe("key:intro");
    expect(f.writes()[0]!.params.expectedSourceRevision).toBe("source-intro");
  });
});
