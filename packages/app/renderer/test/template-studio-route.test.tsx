// @vitest-environment happy-dom
/**
 * Production mounting on the Prompts tab (#1380) retains drafts, fences current source authority
 * and keeps Save separate from Apply. Config no longer offers a Templates view, and there is no
 * assignment form that writes a workflow file around the draft system.
 */
import { useState } from "react";
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, describe, expect, it } from "vitest";
import type { TemplateCatalog, ConfigGetResult } from "@orrery/protocol";
import type { TemplateBridge } from "../../src/template-bridge.js";
import { ConfigProvider } from "../src/config/config-context.js";
import { currentEditorTarget } from "../src/config/configuration-adapter.js";
import { TemplateAdapter } from "../src/template-authoring/adapter.js";
import { ConfigSurface } from "../src/config/config-surface.js";
import { PromptsSurface } from "../src/template-authoring/prompts-surface.js";
import { fakeBridge } from "./fake-bridge.js";
import { CONFIG_GET } from "./fixtures-config.js";
import { harness, stubMatchMedia } from "./harness.js";
import { setTheme } from "./themes.js";
const disposers: (() => void)[] = [];
afterEach(() => {
  cleanup();
  while (disposers.length) disposers.pop()?.();
});
const source = "---\nid: sdlc/review # preserved\nrequires: [spec]\n---\nReview {{artifacts.spec.content}}\n";
function mount(
  holdSave = false,
  falseAssignment = false,
  errors: TemplateCatalog["errors"] = [],
  readOnly = false,
  templateId?: string,
  text = source,
  fromStep?: { workflowId: string; nodeId: string },
  workflowDrafts?: (method: string, params: { workflowId: string }) => unknown,
) {
  const opened: string[] = [];
  stubMatchMedia(1440);
  const fake = fakeBridge();
  const target = { workspaceId: "workspace", instanceId: "daemon" };
  let epoch = 1;
  const targetListeners = new Set<() => void>();
  fake.bridge.daemonConnection = {
    read: () => ({
      epoch,
      identity: target,
      url: "http://localhost:7001",
      source: "bundled",
      environmentOverride: false,
    }),
    subscribe: (listener: () => void) => {
      targetListeners.add(listener);
      return () => void targetListeners.delete(listener);
    },
    show: () => {},
    onShow: () => () => {},
    connect: async () => ({ ok: true }),
    cancel: () => {},
    activate: () => {},
  } as unknown as NonNullable<typeof fake.bridge.daemonConnection>;
  const methods = [
    "config.get",
    "config.set",
    "config.apply",
    "templates.get",
    "templates.validate",
    "templates.preview",
    "templates.save",
    "templates.publish",
    "templates.assign",
    "templates.history",
    ...(workflowDrafts ? ["workflowDrafts.get"] : []),
  ];
  fake.connect({
    ...fake.connection,
    // A granted connection, so a step's context is read (#1525 review).
    ...(workflowDrafts ? { authority: 1 } : {}),
    methods: readOnly
      ? methods.filter((method) =>
          ["config.get", "templates.get", "templates.preview", "templates.history"].includes(method),
        )
      : methods,
  });
  const data: ConfigGetResult = {
    ...CONFIG_GET,
    generation: {
      savedRevision: CONFIG_GET.config.revision,
      activeRevision: CONFIG_GET.config.revision,
      activeGeneration: "generation-1",
      state: "active",
      restartRequired: [],
    },
  };
  fake.script({ "config.get": () => ({ ok: true, result: data }) });
  let catalog: TemplateCatalog = {
    target,
    catalogRevision: "catalog-1",
    contextRevision: "context-1",
    configRevision: data.config.revision,
    generation: "generation-1",
    assets: [
      {
        key: "review",
        id: "sdlc/review",
        version: "1",
        revision: "source-1",
        requires: ["spec"],
        partials: [],
        usedBy: [],
        source: { state: "available", text },
      },
    ],
    assignments: [
      {
        key: "workflow:review",
        workflowId: "review-work",
        nodeId: "review",
        revision: "workflow-1",
        templateId: "sdlc/review",
      },
    ],
    workflows: [{ id: "review-work", version: "1" }],
    errors,
  };
  const calls: { method: string; params: unknown }[] = [];
  let release: (() => void) | undefined;
  let denyReads = false;
  /** What the daemon's Apply validation finds wrong with the saved catalog, when anything. */
  let applyErrors: { path: string; message: string }[] = [];
  fake.bridge.templates = {
    call: async (method: string, params: unknown) => {
      calls.push({ method, params });
      if (method === "templates.get")
        return denyReads
          ? { ok: false, error: { code: "AUTH_FORBIDDEN", message: "Refused" } }
          : { ok: true, result: catalog };
      if (method === "templates.preview")
        return {
          ok: true,
          result: {
            requestedId: "sdlc/review",
            resolvedId: "sdlc/review",
            fallback: false,
            partialIds: [],
            text: "Fixture prompt from current catalog",
          },
        };
      if (method === "templates.validate")
        return {
          ok: true,
          result: {
            candidateRevision: "candidate-1",
            errors: [],
            compatibility: "compatible",
            changes: ["One source changed; values withheld."],
          },
        };
      if (method === "templates.save") {
        const candidate = (params as { candidate: { text: string } }).candidate;
        catalog = {
          ...catalog,
          catalogRevision: "catalog-2",
          assets: catalog.assets.map((asset) => ({
            ...asset,
            revision: "source-2",
            source: { state: "available", text: candidate.text },
          })),
        };
        // Real source changes use config.changed even when config-file revision stays unchanged.
        fake.notify({
          kind: "notification",
          method: "config.changed",
          params: {
            subscriptionId: "sub-1",
            document: "config",
            path: data.config.path,
            revision: data.config.revision,
            at: "2026-10-09T03:00:00Z",
            kind: "saved",
          },
        });
        if (holdSave)
          await new Promise<void>((done) => {
            release = done;
          });
        return { ok: true, result: { status: "saved", candidateRevision: "candidate-1", snapshot: catalog } };
      }
      if (method === "templates.publish") {
        const validateOnly = (params as { validateOnly?: boolean }).validateOnly;
        if (validateOnly && applyErrors.length)
          return {
            ok: true,
            result: {
              outcome: "invalid",
              status: {
                savedRevision: data.config.revision,
                activeRevision: data.config.revision,
                activeGeneration: catalog.generation,
                state: "active",
                restartRequired: [],
              },
              validation: { errors: applyErrors },
            },
          };
        return {
          ok: true,
          result: {
            outcome: validateOnly ? "validated" : "applied",
            status: {
              savedRevision: data.config.revision,
              activeRevision: data.config.revision,
              activeGeneration: validateOnly ? catalog.generation : "generation-2",
              state: "active",
              restartRequired: [],
            },
            validation: { errors: [] },
          },
        };
      }
      if (method === "templates.assign") {
        const command = params as { validateOnly?: boolean; templateId: string; version: string };
        if (command.validateOnly || falseAssignment)
          return { ok: true, result: { written: false, candidateRevision: "assignment-2", snapshot: catalog } };
        catalog = {
          ...catalog,
          catalogRevision: "assigned-catalog",
          contextRevision: "assigned-context",
          assignments: catalog.assignments.map((choice) => ({
            ...choice,
            revision: "assignment-2",
            templateId: command.templateId,
          })),
          workflows: catalog.workflows.map((workflow) => ({ ...workflow, version: command.version })),
        };
        return { ok: true, result: { written: true, candidateRevision: "assignment-2", snapshot: catalog } };
      }
      throw new Error("Unexpected method");
    },
  } as TemplateBridge;
  if (workflowDrafts)
    (fake.bridge as unknown as { workflowDrafts: unknown }).workflowDrafts = {
      call: async (method: string, params: { workflowId: string }) => workflowDrafts(method, params),
    };
  disposers.push(fake.install());
  const h = harness();
  disposers.push(h.dispose);
  function Navigation() {
    const [view, show] = useState<"prompts" | "runs" | "config">("prompts");
    return (
      <>
        <button onClick={() => show(view === "prompts" ? "runs" : "prompts")}>
          {view === "prompts" ? "Go to Runs" : "Back to Prompts"}
        </button>
        <button onClick={() => show("config")}>Go to Config</button>
        {view === "prompts" ? (
          <PromptsSurface templateId={templateId} fromStep={fromStep} onOpen={(url) => opened.push(url)} />
        ) : view === "config" ? (
          <ConfigSurface connection="live" />
        ) : (
          <p>Runs</p>
        )}
      </>
    );
  }
  render(
    <h.Providers>
      <ConfigProvider>
        <Navigation />
      </ConfigProvider>
    </h.Providers>,
  );
  const withdraw = () => {
    denyReads = true;
    fake.connect({ ...fake.connection, methods: ["config.get"] });
  };
  const external = (changeGeneration = false) => {
    catalog = {
      ...catalog,
      catalogRevision: "external",
      ...(changeGeneration ? { generation: "generation-2" } : {}),
      assets: catalog.assets.map((asset) => ({
        ...asset,
        revision: "external-source",
        source: { state: "available", text: source + "External change\n" },
      })),
    };
    fake.notify({
      kind: "notification",
      method: "config.changed",
      params: {
        subscriptionId: "sub-1",
        document: "config",
        path: data.config.path,
        revision: data.config.revision,
        at: "2026-10-09T03:01:00Z",
        kind: "saved",
      },
    });
  };
  const refuseApply = (errors: { path: string; message: string }[]) => {
    applyErrors = errors;
  };
  return {
    calls,
    withdraw,
    external,
    opened,
    refuseApply,
    release: () => release?.(),
    fake,
    retarget: () => {
      epoch += 1;
      for (const listener of targetListeners) listener();
    },
    regrant: () => fake.connect({ ...fake.connection, authority: (fake.connection.authority ?? 0) + 1 }),
  };
}
const edit = async () => {
  const control = await screen.findByRole<HTMLTextAreaElement>("textbox", { name: /^Prompt template text/ });
  await waitFor(() => expect(control.value).toBe(source));
  fireEvent.change(control, { target: { value: source + "Retained instruction\n" } });
  return control;
};
it("refreshes clean read-only sources and previews using the current catalog revision and generation", async () => {
  const f = mount(false, false, [], true);
  const control = await screen.findByRole<HTMLTextAreaElement>("textbox", { name: /^Prompt template text/ });
  await waitFor(() => expect(control.value).toBe(source));
  act(() => f.external(true));
  await waitFor(() => expect(control.value).toBe(source + "External change\n"));
  expect(control.readOnly).toBe(true);
  expect(screen.getByRole("button", { name: "Save and apply" }).getAttribute("aria-disabled")).toBe("true");
  fireEvent.click(screen.getByRole("button", { name: "Preview prompt" }));
  expect(await screen.findByLabelText("Rendered prompt")).toHaveProperty(
    "textContent",
    "Fixture prompt from current catalog",
  );
  expect(f.calls.find((call) => call.method === "templates.preview")?.params).toMatchObject({
    expectedCatalogRevision: "external",
    expectedConfigGeneration: "generation-2",
  });
});

it("renders authoritative saved catalog diagnostics through the production adapter", async () => {
  mount(false, false, [{ code: "compatibility", message: "Saved pack changes the base instruction contract." }]);
  expect(await screen.findByText("Saved pack changes the base instruction contract.")).toBeTruthy();
});

for (const theme of ["light", "dark"] as const)
  describe(`template studio in ${theme}`, () => {
    it("saves and applies a reviewed change in one confirmation (#1380)", async () => {
      const f = mount();
      setTheme(theme);
      await edit();
      // One review...
      fireEvent.click(screen.getByRole("button", { name: "Validate and review" }));
      const save = screen.getByRole<HTMLButtonElement>("button", { name: "Save and apply" });
      await waitFor(() => expect(save.getAttribute("aria-disabled")).not.toBe("true"));
      expect(f.calls.some((call) => call.method === "templates.save")).toBe(false);
      // ...and one confirmation: the exact reviewed source is saved, validated for Apply and applied.
      fireEvent.click(save);
      await waitFor(() => expect(screen.getByText(/^Saved\. Applied: future launches use it\./)).toBeTruthy());
      expect(screen.getByText("0 changed sources")).toBeTruthy();
      const order = f.calls
        .filter((call) => call.method === "templates.save" || call.method === "templates.publish")
        .map((call) =>
          call.method === "templates.publish"
            ? `publish:${String((call.params as { validateOnly?: boolean }).validateOnly ?? false)}`
            : call.method,
        );
      expect(order).toEqual(["templates.save", "publish:true", "publish:false"]);
      expect(document.querySelectorAll("[aria-live]").length).toBe(0);
    });
  });
it("says why a saved change was not applied, and applies it once fixed (#1380)", async () => {
  const f = mount();
  await edit();
  f.refuseApply([{ path: "templates", message: "Template 'build' requires an unknown partial 'missing'." }]);
  fireEvent.click(screen.getByRole("button", { name: "Validate and review" }));
  const save = screen.getByRole<HTMLButtonElement>("button", { name: "Save and apply" });
  await waitFor(() => expect(save.getAttribute("aria-disabled")).not.toBe("true"));
  fireEvent.click(save);
  await waitFor(() =>
    expect(
      screen.getByText(
        "Saved. Not applied: templates: Template 'build' requires an unknown partial 'missing'. Review the saved templates, then Apply all saved templates.",
      ),
    ).toBeTruthy(),
  );
  expect(f.calls.filter((call) => call.method === "templates.publish")).toHaveLength(1);
  f.refuseApply([]);
  fireEvent.click(screen.getByRole("button", { name: "Apply all saved templates" }));
  await waitFor(() => expect(screen.getByText(/^Applied: future launches use it\./)).toBeTruthy());
  expect(f.calls.filter((call) => call.method === "templates.publish")).toHaveLength(3);
});
it("applies only the catalog its save acknowledged: a refresh in between sends no Apply (#1465 review)", async () => {
  const f = mount();
  await screen.findByRole("textbox", { name: /^Prompt template text/ });
  const target = currentEditorTarget(window.orrery)!;
  const adapter = new TemplateAdapter(target, window.orrery, window.orrery.templates!);
  await adapter.read();
  const candidate = {
    target,
    expectedRevision: "catalog-1",
    expectedGeneration: "generation-1",
    sequence: 1,
    edits: [{ key: "review", text: source + "Saved sentence\n" }],
  };
  const review = await adapter.validate(candidate);
  const saved = await adapter.publish(candidate, review.candidateRevision);
  if (saved.status !== "saved") throw new Error("not saved");
  const receipt = saved.snapshot;
  expect(receipt).toMatchObject({ revision: "catalog-2", generation: "generation-1" });
  expect(receipt.configRevision).toBeDefined();
  // A refresh replaces the catalog the adapter holds before the same press reaches Apply.
  act(() => f.external());
  await adapter.read();
  const publishes = () => f.calls.filter((call) => call.method === "templates.publish").length;
  await expect(adapter.reviewPublication(receipt)).rejects.toThrow(/changed before Apply/);
  expect(publishes()).toBe(0);
  // The source stays saved; an explicit Apply of the catalog now held still works.
  await adapter.reviewPublication();
  expect((await adapter.applyPublication()).outcome).toBe("applied");
  expect(publishes()).toBe(2);
});
it("inserts a variable at the cursor from the Insert variable menu (#1380)", async () => {
  mount();
  const control = await screen.findByRole<HTMLTextAreaElement>("textbox", { name: /^Prompt template text/ });
  await waitFor(() => expect(control.value).toBe(source));
  const at = source.indexOf("Review ") + "Review ".length;
  control.setSelectionRange(at, at);
  fireEvent.click(screen.getByRole("button", { name: "Insert variable" }));
  const menu = screen.getByRole("menu", { name: "Insert variable" });
  // The artifact this template requires comes first.
  expect(within(menu).getAllByRole("menuitem")[0]!.textContent).toContain("The spec artifact");
  fireEvent.click(within(menu).getByRole("menuitem", { name: /Work item title/ }));
  await waitFor(() => expect(control.value).toBe(source.slice(0, at) + "{{ workItem.title }}" + source.slice(at)));
  expect(screen.getByText("1 changed source")).toBeTruthy();
});
describe("Insert variable opened from a step (#1380)", () => {
  const step = {
    type: "agent",
    template: "sdlc/review",
    inputs: [{ kind: "design", as: "design" }],
    vars: { strict: true },
    produces: [{ kind: "review", path: "review.md" }],
  };
  const menuLabels = async () => {
    fireEvent.click(await screen.findByRole("button", { name: "Insert variable" }));
    const menu = screen.getByRole("menu", { name: "Insert variable" });
    return {
      menu,
      labels: within(menu)
        .getAllByRole("menuitem")
        .map((item) => item.textContent ?? ""),
    };
  };

  it("offers the step's draft inputs, variables and outputs after the required artifacts", async () => {
    const drafts: string[] = [];
    mount(
      false,
      false,
      [],
      false,
      "sdlc/review",
      source,
      { workflowId: "review-work", nodeId: "review" },
      (method, params) => {
        drafts.push(`${method} ${params.workflowId}`);
        return {
          ok: true,
          result: { draft: { document: { id: "review-work", nodes: { review: step } } }, editable: true },
        };
      },
    );
    const control = await screen.findByRole<HTMLTextAreaElement>("textbox", { name: /^Prompt template text/ });
    await waitFor(() => expect(control.value).toBe(source));
    await waitFor(() => expect(drafts).toEqual(["workflowDrafts.get review-work"]));
    const { menu, labels } = await menuLabels();
    expect(labels[0]).toContain("The spec artifact");
    expect(labels[1]).toContain("The design input of review");
    expect(labels.some((label) => label.includes("The strict variable"))).toBe(true);
    expect(labels.some((label) => label.includes("The outputs review is asked for"))).toBe(true);
    expect(menu.textContent).toContain("Includes what step review of review-work reads.");
    const at = control.value.length;
    control.setSelectionRange(at, at);
    fireEvent.click(within(menu).getByRole("menuitem", { name: /The design input of review/ }));
    await waitFor(() => expect(control.value).toBe(source + "{{ inputs.design.content }}"));
  });

  const fromStep = { workflowId: "review-work", nodeId: "review" };
  /** What Insert variable offers from the step, after the menu is opened and closed again. */
  const offered = async () => {
    const { menu, labels } = await menuLabels();
    fireEvent.keyDown(menu, { key: "Escape" });
    return labels.filter((label) => / input of review/.test(label));
  };

  it("never stands the published workflow in for a draft read that was refused", async () => {
    const published: string[] = [];
    const f = mount(false, false, [], false, "sdlc/review", source, fromStep, () => ({
      ok: false,
      error: { code: "AUTH_FORBIDDEN", message: "Refused" },
    }));
    f.fake.script({
      "workflows.get": ({ id }: { id: string }) => {
        published.push(id);
        return { ok: false, error: { code: "WORKFLOW_NOT_FOUND", message: "none" } };
      },
    });
    await screen.findByRole("textbox", { name: /^Prompt template text/ });
    await act(async () => {});
    expect(await offered()).toEqual([]);
    expect(published).toEqual([]);
  });

  it("reads the published workflow when there is no draft", async () => {
    const f = mount(false, false, [], false, "sdlc/review", source, fromStep, () => ({
      ok: true,
      result: { draft: null, editable: true },
    }));
    f.fake.script({
      "workflows.get": () => ({
        ok: true,
        result: {
          workflow: {
            id: "review-work",
            name: "Review",
            version: "1",
            start: "review",
            nodes: [{ id: "review", type: "agent", fields: { inputs: [{ kind: "x", as: "published" }] } }],
            edges: [],
          },
          asOf: "2026-12-02T10:00:00Z",
        },
      }),
    });
    await screen.findByRole("textbox", { name: /^Prompt template text/ });
    await waitFor(async () => expect(await offered()).toEqual([expect.stringContaining("The published input")]));
  });
});
it("inserts at the caret the textarea shows in a CRLF source, keeping CRLF (#1473 review)", async () => {
  const crlf = source.replace(/\n/g, "\r\n");
  const f = mount(false, false, [], false, undefined, crlf);
  const control = await screen.findByRole<HTMLTextAreaElement>("textbox", { name: /^Prompt template text/ });
  // A browser's textarea shows the CRLF source as LF and counts offsets in it; happy-dom keeps
  // CRLF, so the textarea is given a browser's view here.
  const shown = source;
  const at = shown.indexOf("Review ") + "Review ".length;
  const end = shown.indexOf("}}", at) + 2;
  const browser = (value: string) => value.replace(/\r\n/g, "\n");
  const native = Object.getOwnPropertyDescriptor(Object.getPrototypeOf(control), "value")!;
  Object.defineProperty(control, "value", {
    configurable: true,
    get: () => browser(native.get!.call(control) as string),
    set: (value: string) => native.set!.call(control, value),
  });
  Object.defineProperty(control, "selectionStart", { configurable: true, get: () => at });
  Object.defineProperty(control, "selectionEnd", { configurable: true, get: () => end });
  fireEvent.click(screen.getByRole("button", { name: "Insert variable" }));
  fireEvent.click(
    within(screen.getByRole("menu", { name: "Insert variable" })).getByRole("menuitem", { name: /Work item title/ }),
  );
  const rawAt = crlf.indexOf("Review ") + "Review ".length;
  const rawEnd = crlf.indexOf("}}", rawAt) + 2;
  const expected = crlf.slice(0, rawAt) + "{{ workItem.title }}" + crlf.slice(rawEnd);
  await waitFor(() => expect(control.value).toBe(expected.replace(/\r\n/g, "\n")));
  // Saved as CRLF: the edit the review sends is the raw source with only the selection replaced.
  fireEvent.click(screen.getByRole("button", { name: "Validate and review" }));
  await waitFor(() => expect(f.calls.some((call) => call.method === "templates.validate")).toBe(true));
  const validated = f.calls.find((call) => call.method === "templates.validate")!.params as { text: string };
  expect(validated.text).toBe(expected);
});
it("offers no Insert variable on a source it cannot edit", async () => {
  mount(false, false, [], true);
  await screen.findByRole("textbox", { name: /^Prompt template text/ });
  expect(screen.queryByRole("button", { name: "Insert variable" })).toBeNull();
});
it("retains the template source through navigation and hides it when source authority is withdrawn", async () => {
  const f = mount();
  await edit();
  fireEvent.click(screen.getByRole("button", { name: "Go to Runs" }));
  fireEvent.click(screen.getByRole("button", { name: "Back to Prompts" }));
  expect(screen.getByRole<HTMLTextAreaElement>("textbox", { name: /^Prompt template text/ }).value).toContain(
    "Retained instruction",
  );
  act(() => f.withdraw());
  await waitFor(() =>
    expect(screen.getByRole<HTMLTextAreaElement>("textbox", { name: /^Prompt template text/ }).value).toBe(""),
  );
  expect(screen.queryByText(/Retained instruction/)).toBeNull();
});
it("keeps an exact pending source echo alive until Save acknowledges", async () => {
  const f = mount(true);
  await edit();
  fireEvent.click(screen.getByRole("button", { name: "Validate and review" }));
  const save = screen.getByRole<HTMLButtonElement>("button", { name: "Save and apply" });
  await waitFor(() => expect(save.getAttribute("aria-disabled")).not.toBe("true"));
  fireEvent.click(save);
  await waitFor(() => expect(f.calls.some((call) => call.method === "templates.save")).toBe(true));
  await act(async () => {
    await new Promise((resolve) => setTimeout(resolve, 0));
  });
  expect(screen.queryByText(/Reconcile this draft/)).toBeNull();
  await act(async () => {
    f.release();
  });
  await waitFor(() => expect(screen.getByText("0 changed sources")).toBeTruthy());
});
it("observes same-config-revision external source changes and offers explicit replacement reconciliation", async () => {
  const f = mount();
  await edit();
  act(() => f.external());
  await waitFor(() => expect(screen.getByText(/Review current sources and the retained replacement/)).toBeTruthy());
  fireEvent.click(screen.getByRole("button", { name: "Retain replacement text on current sources" }));
  await waitFor(() => expect(screen.getByText(/Retained source rebased explicitly/)).toBeTruthy());
  expect(screen.getByRole<HTMLButtonElement>("button", { name: "Save and apply" }).getAttribute("aria-disabled")).toBe(
    "true",
  );
});
it("lives on the Prompts tab: Config has no Templates view, and no assignment form writes a workflow file", async () => {
  const f = mount();
  await screen.findByRole<HTMLTextAreaElement>("textbox", { name: /^Prompt template text/ });
  // The list groups the catalog and marks the one on screen.
  const list = screen.getByRole("navigation", { name: "Prompt templates" });
  expect(list.querySelector('[aria-current="page"]')?.textContent).toContain("sdlc/review");
  expect(screen.queryByRole("combobox", { name: /^Workflow node/ })).toBeNull();
  expect(screen.queryByRole("button", { name: /template assignment/ })).toBeNull();
  fireEvent.click(screen.getByRole("button", { name: "Go to Config" }));
  await screen.findByRole("group", { name: "View" });
  expect(screen.queryByRole("button", { name: "Templates" })).toBeNull();
  expect(f.calls.some((call) => call.method === "templates.assign")).toBe(false);
});

it("says a linked template is missing rather than opening another template's source (#1440 review)", async () => {
  const f = mount(false, false, [], false, "sdlc/ghost");
  expect(await screen.findByText("No prompt template sdlc/ghost")).toBeTruthy();
  // Nothing is selected, and no source is open for editing under the stale link.
  expect(screen.queryByRole("textbox", { name: /^Prompt template text/ })).toBeNull();
  expect(
    screen.getByRole("navigation", { name: "Prompt templates" }).querySelector('[aria-current="page"]'),
  ).toBeNull();
  fireEvent.click(screen.getByRole("button", { name: "Show all prompt templates" }));
  expect(f.opened).toEqual(["orrery://prompts"]);
});

it("opens the template a link names", async () => {
  mount(false, false, [], false, "sdlc/review");
  const control = await screen.findByRole<HTMLTextAreaElement>("textbox", { name: /^Prompt template text/ });
  await waitFor(() => expect(control.value).toBe(source));
});
