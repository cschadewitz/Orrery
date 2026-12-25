// @vitest-environment happy-dom
/** Real shell routing, persistent drafts, permission review and exact protected recovery wiring. */
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, describe, expect, it, vi, type Mock } from "vitest";
import type { OrreryBridge } from "../../src/bridge.js";
import type { GuidedLaunchSnapshot } from "../../src/guided-launch-bridge.js";
import type { LaunchReview, RetainedLaunch } from "../../src/configuration-launch-contract.js";
import type { DaemonTargetSnapshot } from "../../src/daemon-connection.js";
import type { DiagnosticsStatus } from "../../src/diagnostics-contract.js";
import { FIRST_RUN_SAMPLE, FIRST_RUN_SAMPLE_TASK } from "../../src/first-run-sample.js";
import { App } from "../src/App.js";
import { ConnectionBoundary } from "../src/daemon-connection/boundary.js";
import type { LaunchDraft } from "../src/guided-launch/contracts.js";
import { draftHasEdits } from "../src/guided-launch/launch-context.js";
import { CONFIGURED_ROOT } from "../src/guided-launch/production-bindings.js";
import { hasUpdateDrafts } from "../src/update-drafts.js";
import { launchUrl, resolveRoute } from "../src/route-table.js";
import { fakeBridge } from "./fake-bridge.js";
import { CONFIG_GET } from "./fixtures-config.js";
import { harness, renderChrome } from "./harness.js";
import { installDesignSystem, installSurfaceStyles, resolved } from "./themes.js";

/* These tests model a build that can collect diagnostics; Config draws none in one that cannot (#1356). */
const build = vi.hoisted(() => ({ diagnostics: true }));
vi.mock("../../src/diagnostics-contract.js", async (original) => {
  const actual = await original<typeof import("../../src/diagnostics-contract.js")>();
  return {
    ...actual,
    get DIAGNOSTICS_PRODUCTION_ENABLED() {
      return build.diagnostics;
    },
  };
});
const teardown: (() => void)[] = [];
afterEach(() => {
  cleanup();
  while (teardown.length) teardown.pop()?.();
});
function setup({
  disconnected = false,
  lose = false,
  prepared = false,
  sample = false,
  choices = false,
  requestInput = false,
  another = false,
  boundary = false,
  remote = false,
} = {}) {
  const workflowId = sample ? FIRST_RUN_SAMPLE.id : "safe-fixture";
  const workflowRevision = sample ? FIRST_RUN_SAMPLE.revision : "digest-1";
  const fake = fakeBridge({ deepLink: "orrery://config" });
  const bridge = fake.bridge;
  let target: DaemonTargetSnapshot = {
    epoch: 1,
    url: "http://localhost:7331",
    source: "bundled",
    environmentOverride: false,
    identity: {
      workspaceId: "11111111-1111-4111-8111-111111111111",
      instanceId: "22222222-2222-4222-8222-222222222222",
    },
  };
  const listeners = new Set<(value: DaemonTargetSnapshot) => void>();
  let operations = ["operator.admitRun", "operator.submitRequest", "operator.admission", "operator.reconcileAdmission"];
  bridge.daemonConnection = {
    read: () => target,
    subscribe: (fn) => {
      listeners.add(fn);
      return () => listeners.delete(fn);
    },
    show: vi.fn(),
    onShow: () => () => {},
    connect: async () => ({ ok: true }),
    cancel: () => {},
    activate: () => {},
  };
  const snapshot = (): GuidedLaunchSnapshot => ({
    target: { ...target.identity!, epoch: target.epoch },
    endpointId: "bundled:/synthetic/project",
    principalId: "operator",
    activeGeneration: "generation-1",
    operations,
    ...(choices
      ? {
          choices: [
            { id: "agent-1", kind: "agent", agentId: "agent-1", configGeneration: "generation-1" },
            { id: "build", kind: "role", agentId: "agent-1", configGeneration: "generation-1" },
            { id: "model-1", kind: "model", agentId: "agent-1", modelId: "model-1", configGeneration: "generation-1" },
            { id: "item-1", kind: "item-workflow", workflowId: "item-1", configGeneration: "generation-1" },
            { id: "pack-1", kind: "template-pack", templatePack: "pack-1", configGeneration: "generation-1" },
          ],
        }
      : {}),
    ...(remote
      ? {
          elsewhere: "lab (orrery@build-host)",
          workflowsReason: "This sign-in may not read this daemon's launch configuration.",
        }
      : {}),
    checkout: remote
      ? { state: "unavailable", reason: "Launch work only launches on this computer's own Orrery daemon." }
      : {
          state: "verified",
          target: { ...target.identity!, epoch: target.epoch },
          configGeneration: "generation-1",
          evidenceId: "root-1",
          profile: "prepared-local",
          repository: "/synthetic/project",
          cwd: "/synthetic/project",
          branch: "prepared",
          baseCommit: "fixture-base",
          asOf: "2026-10-08T00:00:00Z",
        },
    workflows:
      catalogMissing || remote
        ? []
        : [
            {
              id: workflowId,
              name: "Safe fixture",
              version: "1",
              revision: workflowRevision,
              inputSchema: {
                fields: {
                  task: { type: "string", required: true },
                  count: { type: "integer" },
                  enabled: { type: "boolean" },
                  token: { type: "string", sensitive: true },
                  ...(requestInput ? { request: { type: "object", required: true } } : {}),
                },
              },
            },
            ...(another
              ? [
                  {
                    id: "other-flow",
                    name: "Other flow",
                    version: "1",
                    revision: "digest-2",
                    inputSchema: { fields: {} },
                  },
                ]
              : []),
          ],
  });
  let retainedReview: LaunchReview | undefined;
  let catalogMissing = false;
  const intent = (): RetainedLaunch => ({
    intentId: "opaque-exact-intent",
    target: retainedReview?.target ?? snapshot().target,
    workflowId,
    mode: retainedReview?.command.mode ?? "direct",
    operationId: "operation-original",
    admissionId: "admission-original",
  });
  const response = () => ({
    kind: "retry" as const,
    receipt: {
      state: "resolved" as const,
      operationId: "operation-original",
      replayed: true,
      result: prepared
        ? { state: "prepared" as const, admissionId: "admission-original" }
        : {
            state: "accepted" as const,
            admissionId: "admission-original",
            ...(retainedReview?.command.mode === "request" ? { requestId: "request-original" } : {}),
            runId: "run-parent",
          },
    },
  });
  const guided = {
    snapshot: vi.fn(async () => ({ ok: true as const, result: snapshot() })),
    preflight: vi.fn<NonNullable<OrreryBridge["guidedLaunch"]>["preflight"]>(async (params) => ({
      ok: true,
      result: {
        checkout: snapshot().checkout,
        preflight: {
          target: params.target,
          workflowId,
          workflowVersion: "1",
          expectedWorkflowRevision: workflowRevision,
          expectedConfigGeneration: "generation-1",
          validation: { ok: true, errors: [], warnings: [] },
          inputSchema: snapshot().workflows[0]?.inputSchema ?? null,
          ...(choices
            ? {
                selections: [
                  {
                    nodeId: "build",
                    role: "build",
                    agent: { value: "agent-1", source: params.overrides?.roles?.build ? "override" : "configuration" },
                    model: { value: "model-1", source: params.overrides?.model ? "override" : "configuration" },
                    template: { value: "instruction-1", revision: "instruction-digest-1", source: "workflow" },
                  },
                ],
                itemWorkflow: {
                  value: "item-1",
                  source: params.overrides?.itemWorkflow ? "override" : "configuration",
                },
                templatePack: {
                  value: "pack-1",
                  source: params.overrides?.templatePack ? "override" : "configuration",
                },
              }
            : {}),
          asOf: "2026-10-08T00:00:00Z",
        },
      },
    })),
    submit: vi.fn<NonNullable<OrreryBridge["guidedLaunch"]>["submit"]>(async (review) => {
      retainedReview = structuredClone(review);
      if (lose) return { ok: false, error: { code: "AGENT_TRANSPORT", message: "private transport needle" } };
      return { ok: true, result: { intent: intent(), response: response() } };
    }),
    retained: vi.fn(async () => ({ ok: true as const, result: retainedReview ? [intent()] : [] })),
    resolve: vi.fn<NonNullable<OrreryBridge["guidedLaunch"]>["resolve"]>(async (review) => ({
      ok: true,
      result: JSON.stringify(review) === JSON.stringify(retainedReview) ? intent() : undefined,
    })),
    load: vi.fn<NonNullable<OrreryBridge["guidedLaunch"]>["load"]>(async () => ({
      ok: true,
      result: { intent: intent(), review: retainedReview! },
    })),
    recover: vi.fn<NonNullable<OrreryBridge["guidedLaunch"]>["recover"]>(async () => ({
      ok: true,
      result: response(),
    })),
    abandon: vi.fn(async () => ({ ok: true as const, result: { abandoned: false } })),
  } satisfies NonNullable<OrreryBridge["guidedLaunch"]>;
  bridge.guidedLaunch = guided;
  const status: DiagnosticsStatus = {
    enabled: false,
    productionEnabled: false,
    scopeVersion: 1,
    minutes: 5,
    code: "off",
    previous: false,
    tailLossPossible: true,
    cleanupPending: false,
    acknowledgedUnknown: false,
    olderUnknowns: false,
    payloadReservedBytes: 0,
    revision: 0,
  };
  const diagnostics = {
    status: vi.fn(async () => ({ ok: true as const, value: status })),
    subscribe: vi.fn(() => () => {}),
    setEnabled: vi.fn(async () => ({ ok: true as const, value: status })),
    setMinutes: async () => ({ ok: true as const, value: status }),
    prepareExport: vi.fn(async () => ({ ok: false as const, code: "unavailable" as const })),
    cancelExport: async () => ({ ok: true as const, value: status }),
    chooseDestination: async () => ({ ok: false as const, code: "unavailable" as const }),
    save: async () => ({ ok: false as const, code: "unavailable" as const }),
    discardPrevious: async () => ({ ok: true as const, value: status }),
    retryCleanup: async () => ({ ok: true as const, value: status }),
    acknowledgeUnknown: async () => ({ ok: true as const, value: status }),
  };
  bridge.diagnostics = diagnostics;
  fake.script({
    "config.get": () => ({
      ok: true,
      result: {
        ...CONFIG_GET,
        generation: {
          savedRevision: CONFIG_GET.config.revision,
          activeRevision: CONFIG_GET.config.revision,
          activeGeneration: "generation-1",
          state: "active",
          restartRequired: [],
        },
      },
    }),
  });
  if (disconnected) fake.connect({ ...fake.connection, state: "disconnected" });
  teardown.push(fake.install());
  const h = harness("darwin", bridge.preferences);
  teardown.push(h.dispose);
  if (boundary)
    render(
      <h.Providers>
        <ConnectionBoundary bridge={bridge.daemonConnection}>
          <App />
        </ConnectionBoundary>
      </h.Providers>,
    );
  else renderChrome(h);
  return {
    fake,
    h,
    guided,
    diagnostics,
    bridge,
    review: () => retainedReview,
    grants: (next: string[]) => {
      operations = next;
    },
    seed: (review: LaunchReview) => {
      retainedReview = review;
      catalogMissing = true;
    },
    reconnect: () => {
      target = {
        ...target,
        epoch: target.epoch + 1,
        identity: { ...target.identity!, instanceId: "33333333-3333-4333-8333-333333333333" },
      };
      act(() => listeners.forEach((fn) => fn(target)));
    },
  };
}
const railButton = (name: string): HTMLElement =>
  within(screen.getByRole("navigation", { name: "Surfaces" })).getByRole("button", { name });
const paletteLaunch = (f: { h: { keyboard: { list(): readonly { label: string; action(): void }[] } } }) =>
  act(() =>
    f.h.keyboard
      .list()
      .find((command) => command.label === "Launch or recover work")!
      .action(),
  );
/** Launch work's entry is on Runs (#1366): the rail to Runs, then the filter bar's button. */
async function openLaunch() {
  fireEvent.click(await screen.findByRole("button", { name: "Runs" }));
  fireEvent.click(await screen.findByRole("button", { name: "Launch work" }));
}
async function enter() {
  await openLaunch();
  await screen.findByRole("heading", { name: "Launch work" });
  fireEvent.click(screen.getByRole("button", { name: "Workflow" }));
  fireEvent.click(screen.getByRole("menuitem", { name: /Safe fixture/ }));
  fireEvent.change(screen.getByLabelText(/^task/), { target: { value: "Make a safe change" } });
}
async function preview() {
  fireEvent.click(screen.getByRole("button", { name: "Preview launch" }));
  await screen.findByRole("checkbox", { name: /I reviewed the configured permission policy/ });
}
describe("mounted guided launch route", () => {
  it("scrolls Launch work in its own pane, bounded by the window, with one scroller (#1366)", async () => {
    installDesignSystem();
    installSurfaceStyles();
    setup({ prepared: true });
    await openLaunch();
    await screen.findByRole("heading", { name: "Launch work" });
    const route = screen.getByLabelText("Launch work workspace");
    const pane = document.querySelector<HTMLElement>(".orrery-main")!;
    const scrolls = (el: Element) => ["auto", "scroll"].includes(resolved(el, "overflow-y"));
    // The route is the scroller, and it takes the pane's height rather than growing past it.
    expect(scrolls(route)).toBe(true);
    expect(["0", "0px"]).toContain(resolved(route, "min-height"));
    expect(resolved(route, "flex-grow")).toBe("1");
    for (let box = route.parentElement; box && box !== pane; box = box.parentElement)
      expect(resolved(box, "min-height"), box.className).not.toBe("auto");
    // Nothing inside it scrolls on its own, so the wheel always moves the whole page.
    expect([...route.querySelectorAll("*")].filter(scrolls).map((el) => el.className)).toEqual([]);
  });

  it("never replaces an unsent draft with work in it from a Launch link, and asks first (#1373)", async () => {
    const f = setup({ prepared: true, another: true });
    await enter();
    act(() => f.fake.link(launchUrl("other-flow")));
    const offer = await screen.findByRole("group", { name: "Launch link" });
    expect(offer.textContent).toContain("Start a new launch of other-flow instead?");
    expect(screen.getByLabelText<HTMLInputElement>(/^task/).value).toBe("Make a safe change");
    fireEvent.click(screen.getByRole("button", { name: "Keep my draft" }));
    expect(screen.queryByRole("group", { name: "Launch link" })).toBeNull();
    expect(screen.getByLabelText<HTMLInputElement>(/^task/).value).toBe("Make a safe change");

    // Following the link again asks again, and this time it starts over with its workflow.
    act(() => f.fake.link(launchUrl("other-flow")));
    fireEvent.click(await screen.findByRole("button", { name: "Start a launch of other-flow" }));
    await waitFor(() => expect(screen.queryByLabelText(/^task/)).toBeNull());
    expect(screen.queryByRole("group", { name: "Launch link" })).toBeNull();
  });

  it("chooses a Launch link's workflow at once when the unsent draft is empty (#1373)", async () => {
    const f = setup({ prepared: true, another: true });
    await screen.findByRole("region", { name: "Local diagnostics" });
    act(() => f.fake.link(launchUrl("safe-fixture")));
    expect(await screen.findByLabelText(/^task/)).toBeTruthy();
    expect(screen.queryByRole("group", { name: "Launch link" })).toBeNull();
  });

  it("uses authorized Request selectors and reviews exact provenance without exposing a service-owned Request input", async () => {
    const f = setup({ choices: true, requestInput: true });
    await enter();
    fireEvent.click(screen.getByRole("button", { name: "Launch mode" }));
    fireEvent.click(screen.getByRole("menuitem", { name: "Submit a Request" }));
    expect(screen.queryByLabelText(/^request\b/)).toBeNull();
    expect(screen.getByText(/submission service supplies the declared Request input/)).toBeTruthy();
    fireEvent.change(screen.getByLabelText(/^Request title/), { target: { value: "Reviewed title" } });
    fireEvent.change(screen.getByLabelText(/^Request body/), { target: { value: "Reviewed body" } });
    for (const [label, id] of [
      ["Agent for build", "agent-1"],
      ["Model for agent-1", "model-1"],
      ["Item workflow", "item-1"],
      ["Prompt template pack", "pack-1"],
    ]) {
      fireEvent.click(screen.getByRole("button", { name: label! }));
      fireEvent.click(screen.getByRole("menuitem", { name: id! }));
    }
    await preview();
    expect(f.guided.preflight.mock.calls.at(-1)?.[0]).toMatchObject({
      purpose: "request",
      request: { title: "Reviewed title", body: "Reviewed body" },
      expectedConfigGeneration: "generation-1",
      expectedWorkflowRevision: "digest-1",
      vars: { task: "Make a safe change" },
      overrides: {
        roles: { build: "agent-1" },
        model: { "agent-1": "model-1" },
        itemWorkflow: "item-1",
        templatePack: "pack-1",
      },
    });
    expect(screen.getByText(/build: agent agent-1 \(override\)/)).toBeTruthy();
    expect(screen.getByText(/build: instruction instruction-1 \/ instruction-digest-1/)).toBeTruthy();
    expect(screen.getByText(/Cwd \/synthetic\/project \/ branch prepared/)).toBeTruthy();
    fireEvent.click(screen.getByRole("checkbox", { name: /I reviewed/ }));
    fireEvent.click(screen.getByRole("button", { name: "Launch" }));
    await waitFor(() => expect(f.guided.submit).toHaveBeenCalledTimes(1));
    expect(f.review()?.selectionProvenance?.selections?.[0]?.agent).toEqual({ value: "agent-1", source: "override" });
    expect(f.review()?.command.params.vars).not.toHaveProperty("request");
  });
  it("selects the exact smoke-check task without launching and still requires explicit permission review", async () => {
    const f = setup({ sample: true, prepared: true });
    await openLaunch();
    await screen.findByRole("heading", { name: "Launch work" });
    const choose = screen.getByRole("button", { name: "Choose harmless launch smoke check" });
    await waitFor(() => expect(choose.getAttribute("aria-disabled")).toBeNull());
    fireEvent.click(choose);
    expect(screen.getByLabelText<HTMLInputElement>(/^task/).value).toBe(FIRST_RUN_SAMPLE_TASK);
    expect(f.guided.preflight).not.toHaveBeenCalled();
    expect(f.guided.submit).not.toHaveBeenCalled();
    await preview();
    expect(f.guided.preflight.mock.calls[0]![0]).toMatchObject({
      purpose: "workflow",
      workflowId: FIRST_RUN_SAMPLE.id,
      vars: { task: FIRST_RUN_SAMPLE_TASK },
    });
    fireEvent.click(screen.getByRole("button", { name: "Launch" }));
    expect(f.guided.submit).not.toHaveBeenCalled();
    fireEvent.click(screen.getByRole("checkbox", { name: /I reviewed/ }));
    fireEvent.click(screen.getByRole("button", { name: "Launch" }));
    await waitFor(() => expect(f.guided.submit).toHaveBeenCalledTimes(1));
    expect(f.review()).toMatchObject({
      workflowId: FIRST_RUN_SAMPLE.id,
      workflowVersion: FIRST_RUN_SAMPLE.version,
      expectedWorkflowRevision: FIRST_RUN_SAMPLE.revision,
      command: { mode: "direct", params: { vars: { task: FIRST_RUN_SAMPLE_TASK } } },
    });
    expect(
      screen.getByRole("button", { name: "Choose harmless launch smoke check" }).getAttribute("aria-disabled"),
    ).toBe("true");
  });
  it("keeps typed drafts protected across Settings/launch navigation, with per-preview permission review", async () => {
    const f = setup({ prepared: true });
    await screen.findByRole("region", { name: "Local diagnostics" });
    await enter();
    // Launch work stands in Runs' place (#1366): Settings and its sections are not drawn under it.
    expect(screen.queryByRole("region", { name: "Local diagnostics" })).toBeNull();
    fireEvent.change(screen.getByLabelText(/^count/), { target: { value: "0" } });
    fireEvent.change(screen.getByLabelText(/^enabled/), { target: { value: "false" } });
    expect(hasUpdateDrafts()).toBe(true);
    expect(screen.getByRole("button", { name: "Save protected draft" }).getAttribute("aria-disabled")).toBe("true");
    expect(screen.getByRole("button", { name: "Restore protected launch" }).getAttribute("aria-disabled")).toBe("true");
    fireEvent.click(screen.getByRole("button", { name: "Workflow" }));
    fireEvent.keyDown(document.activeElement ?? window, { key: "Escape", code: "Escape" });
    expect(screen.queryByRole("menu")).toBeNull();
    expect(screen.getByRole("heading", { name: "Launch work" })).toBeTruthy();
    fireEvent.keyDown(document.activeElement ?? window, { key: "Escape", code: "Escape" });
    await screen.findByRole("button", { name: "Launch work" });
    await waitFor(() => expect(document.activeElement).toBe(screen.getByRole("button", { name: "Launch work" })));
    // Closed, it returns to where it was opened: Runs, whose list is back.
    expect(screen.getByRole("searchbox", { name: "Filter runs" })).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "Launch work" }));
    await screen.findByRole("heading", { name: "Launch work" });
    expect(screen.getByLabelText<HTMLInputElement>(/^task/).value).toBe("Make a safe change");
    expect(screen.getByLabelText<HTMLInputElement>(/^count/).value).toBe("0");
    fireEvent.click(screen.getByRole("button", { name: "Runs" }));
    await waitFor(() => expect(screen.queryByRole("heading", { name: "Launch work" })).toBeNull());
    expect(hasUpdateDrafts()).toBe(true);
    act(() =>
      f.h.keyboard
        .list()
        .find((row) => row.label === "Launch or recover work")!
        .action(),
    );
    await screen.findByRole("heading", { name: "Launch work" });
    expect(screen.getByLabelText<HTMLInputElement>(/^task/).value).toBe("Make a safe change");
    await waitFor(() =>
      expect(screen.getByRole("button", { name: "Preview launch" }).getAttribute("aria-disabled")).toBeNull(),
    );
    await preview();
    fireEvent.click(screen.getByRole("button", { name: "Launch" }));
    expect(f.guided.submit).not.toHaveBeenCalled();
    fireEvent.click(screen.getByRole("checkbox", { name: /I reviewed/ }));
    await preview();
    expect(screen.getByRole<HTMLInputElement>("checkbox", { name: /I reviewed/ }).checked).toBe(false);
    fireEvent.click(screen.getByRole("checkbox", { name: /I reviewed/ }));
    fireEvent.click(screen.getByRole("button", { name: "Launch" }));
    await waitFor(() => expect(f.guided.submit).toHaveBeenCalledTimes(1));
    expect(f.review()?.command.params.vars).toEqual({ task: "Make a safe change", count: 0, enabled: false });
    expect(f.review()?.command.params).not.toHaveProperty("idempotencyKey");
    await screen.findByText(/Admission admission-original \/ prepared/);
    expect(hasUpdateDrafts()).toBe(true);
    expect(screen.getByRole("heading", { name: "Launch work" })).toBeTruthy();
    expect(f.diagnostics.setEnabled).not.toHaveBeenCalled();
    expect(f.diagnostics.prepareExport).not.toHaveBeenCalled();
  });
  it.each<[string, () => void]>([
    ["only opened", () => {}],
    [
      "opened with a workflow chosen",
      () => {
        fireEvent.click(screen.getByRole("button", { name: "Workflow" }));
        fireEvent.click(screen.getByRole("menuitem", { name: /Safe fixture/ }));
      },
    ],
    [
      "opened with new work started",
      () => fireEvent.click(screen.getByRole("button", { name: "Start explicit new work" })),
    ],
  ])("reconnects after a server restart without a question when the form was %s (#2426)", async (_, touch) => {
    const f = setup({ boundary: true });
    await openLaunch();
    await screen.findByRole("heading", { name: "Launch work" });
    await screen.findByRole("button", { name: "Workflow" });
    touch();
    const activate = vi.spyOn(f.bridge.daemonConnection!, "activate");
    f.reconnect();
    await waitFor(() => expect(activate).toHaveBeenCalledWith(2));
    expect(screen.queryByRole("dialog", { name: "Daemon changed" })).toBeNull();
  });
  it("asks before a server restart discards a launch form with real edits (#2426)", async () => {
    const f = setup({ boundary: true });
    await enter();
    const activate = vi.spyOn(f.bridge.daemonConnection!, "activate");
    f.reconnect();
    expect(await screen.findByRole("dialog", { name: "Daemon changed" })).toBeTruthy();
    expect(screen.getByLabelText<HTMLInputElement>(/^task/).value).toBe("Make a safe change");
    expect(activate).not.toHaveBeenCalled();
  });
  it("keeps a deliberately chosen launch mode until the person discards it (#2426)", async () => {
    const f = setup({ boundary: true });
    await openLaunch();
    fireEvent.click(await screen.findByRole("button", { name: "Launch mode" }));
    fireEvent.click(screen.getByRole("menuitem", { name: "Submit a Request" }));
    const activate = vi.spyOn(f.bridge.daemonConnection!, "activate");
    f.reconnect();
    expect(await screen.findByRole("dialog", { name: "Daemon changed" })).toBeTruthy();
    expect(screen.getByLabelText(/^Request title/)).toBeTruthy();
    expect(activate).not.toHaveBeenCalled();
  });
  // The app offers one workspace root today, so another cannot be picked in the mounted form.
  it("counts another workspace root as an edit, and the starting mode, root and workflow as none (#2426)", () => {
    const draft = {
      mode: "direct",
      rootId: CONFIGURED_ROOT,
      workflowId: "safe-fixture",
      vars: {},
      title: "",
      body: "",
    };
    expect(draftHasEdits(draft as LaunchDraft, {})).toBe(false);
    expect(draftHasEdits({ ...draft, rootId: "other-project" } as LaunchDraft, {})).toBe(true);
  });
  it("binds Request title/body to the guarded Request command and navigates from its distinct accepted receipt", async () => {
    const f = setup();
    await enter();
    fireEvent.click(screen.getByRole("button", { name: "Launch mode" }));
    fireEvent.click(screen.getByRole("menuitem", { name: "Submit a Request" }));
    fireEvent.change(screen.getByLabelText(/^Request title/), { target: { value: "Reviewed task" } });
    fireEvent.change(screen.getByLabelText(/^Request body/), { target: { value: "Specific instructions" } });
    await preview();
    fireEvent.click(screen.getByRole("checkbox", { name: /I reviewed/ }));
    fireEvent.click(screen.getByRole("button", { name: "Launch" }));
    await waitFor(() => expect(f.guided.submit).toHaveBeenCalledTimes(1));
    expect(f.review()?.command).toMatchObject({
      mode: "request",
      params: { title: "Reviewed task", body: "Specific instructions", workflowVersion: "1" },
    });
    await waitFor(() => expect(screen.queryByRole("heading", { name: "Launch work" })).toBeNull());
    expect(
      f.fake.calls.some(
        (call) => call.method === "runs.get" && (call.params as { runId?: string }).runId === "run-parent",
      ),
    ).toBe(true);
    expect(hasUpdateDrafts()).toBe(false);
    act(() =>
      f.h.keyboard
        .list()
        .find((command) => command.label === "Launch or recover work")!
        .action(),
    );
    await screen.findByRole("heading", { name: "Launch work" });
    await screen.findByText("Configuration or connection changed. Review the draft again.", { selector: "span" });
    expect(hasUpdateDrafts()).toBe(false);
    fireEvent.click(screen.getByRole("button", { name: "Launch" }));
    expect(f.guided.submit).toHaveBeenCalledTimes(1);
  });
  it("retains invalid typed editor text and its error across Close and palette navigation", async () => {
    const f = setup();
    await enter();
    fireEvent.change(screen.getByLabelText(/^count/), { target: { value: "unfinished-json" } });
    expect(screen.getByLabelText<HTMLInputElement>(/^count/).getAttribute("aria-invalid")).toBe("true");
    fireEvent.click(screen.getByRole("button", { name: "Close" }));
    await screen.findByRole("button", { name: "Launch work" });
    act(() =>
      f.h.keyboard
        .list()
        .find((command) => command.label === "Launch or recover work")!
        .action(),
    );
    await screen.findByRole("heading", { name: "Launch work" });
    const count = screen.getByLabelText<HTMLInputElement>(/^count/);
    expect(count.value).toBe("unfinished-json");
    expect(count.getAttribute("aria-invalid")).toBe("true");
    expect(screen.getByRole("button", { name: "Preview launch" }).getAttribute("aria-disabled")).toBe("true");
    expect(f.guided.preflight).not.toHaveBeenCalled();
    expect(f.guided.submit).not.toHaveBeenCalled();
  });
  it("recovers exact lost acknowledgement through main lookup after target review, without a second submission", async () => {
    const f = setup({ lose: true });
    await enter();
    await preview();
    fireEvent.click(screen.getByRole("checkbox", { name: /I reviewed/ }));
    fireEvent.click(screen.getByRole("button", { name: "Launch" }));
    await screen.findByRole("button", { name: "Recover original launch" });
    expect(document.body.textContent).not.toContain("private transport needle");
    f.reconnect();
    await waitFor(() => expect(f.guided.snapshot).toHaveBeenCalledTimes(2));
    fireEvent.click(screen.getByRole("button", { name: "Review target" }));
    fireEvent.click(screen.getByRole("button", { name: "Recover original launch" }));
    await waitFor(() => expect(f.guided.resolve).toHaveBeenCalledTimes(1));
    expect(f.guided.resolve.mock.calls[0]![0]).toEqual(f.review());
    expect(f.guided.submit).toHaveBeenCalledTimes(1);
    await waitFor(() =>
      expect(f.guided.recover).toHaveBeenCalledWith({ id: "opaque-exact-intent", action: "reconcile" }),
    );
    await waitFor(() => expect(screen.queryByRole("heading", { name: "Launch work" })).toBeNull());
    expect(
      f.fake.calls.some(
        (call) => call.method === "runs.get" && (call.params as { runId?: string }).runId === "run-parent",
      ),
    ).toBe(true);
  });
  it("restores an explicitly selected protected command when its workflow is absent, masking values and requiring acknowledged abandonment", async () => {
    const f = setup({ prepared: true });
    const source = (await f.guided.snapshot()).result;
    const params = {
      workflowId: "safe-fixture",
      workflowVersion: "1",
      expectedWorkflowRevision: "digest-old",
      expectedConfigGeneration: "generation-old",
      vars: { task: "protected task needle", token: "protected secret needle" },
    };
    f.seed({
      target: source.target,
      draftSequence: 7,
      workflowId: params.workflowId,
      workflowVersion: params.workflowVersion,
      expectedWorkflowRevision: params.expectedWorkflowRevision,
      expectedConfigGeneration: params.expectedConfigGeneration,
      checkout: source.checkout,
      command: { mode: "direct", params },
    });
    await openLaunch();
    await screen.findByRole("heading", { name: "Launch work" });
    fireEvent.click(screen.getByRole("button", { name: "Protected launch to restore" }));
    fireEvent.click(await screen.findByRole("menuitem", { name: /safe-fixture/ }));
    fireEvent.click(screen.getByRole("button", { name: "Restore protected launch" }));
    await screen.findByRole("button", { name: "Recover original launch" });
    expect(f.guided.load).toHaveBeenCalledWith("opaque-exact-intent");
    for (const needle of ["protected task needle", "protected secret needle"])
      expect(document.body.textContent).not.toContain(needle);
    fireEvent.click(screen.getByRole("button", { name: "Start explicit new work" }));
    await waitFor(() => expect(f.guided.abandon).toHaveBeenCalledWith("opaque-exact-intent"));
    expect(screen.getByRole("button", { name: "Recover original launch" })).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "Recover original launch" }));
    await waitFor(() =>
      expect(f.guided.recover).toHaveBeenCalledWith({ id: "opaque-exact-intent", action: "reconcile" }),
    );
    expect(f.guided.submit).not.toHaveBeenCalled();
    expect(f.guided.preflight).not.toHaveBeenCalled();
  });
  it("inspects an original retained launch with recovery-only authority", async () => {
    const f = setup({ prepared: true });
    await enter();
    await preview();
    fireEvent.click(screen.getByRole("checkbox", { name: /I reviewed/ }));
    fireEvent.click(screen.getByRole("button", { name: "Launch" }));
    await screen.findByText(/Admission admission-original \/ prepared/);
    f.grants(["operator.admission"]);
    fireEvent.click(screen.getAllByRole("button", { name: "Read current launch context" })[0]!);
    await waitFor(() => expect(f.guided.snapshot).toHaveBeenCalledTimes(2));
    fireEvent.click(screen.getByRole("button", { name: "Recover original launch" }));
    await waitFor(() =>
      expect(f.guided.recover).toHaveBeenCalledWith({ id: "opaque-exact-intent", action: "inspect" }),
    );
    expect(f.guided.submit).toHaveBeenCalledTimes(1);
    expect(hasUpdateDrafts()).toBe(true);
  });
  it("opens from the palette anywhere and returns to that surface when closed (#1366)", async () => {
    const f = setup({ prepared: true });
    await screen.findByRole("region", { name: "Local diagnostics" });
    act(() =>
      f.h.keyboard
        .list()
        .find((command) => command.label === "Launch or recover work")!
        .action(),
    );
    await screen.findByRole("heading", { name: "Launch work" });
    expect(screen.queryByRole("region", { name: "Local diagnostics" })).toBeNull();
    fireEvent.click(await screen.findByRole("button", { name: "Close" }));
    // Back on Settings, where it was opened from, not on Runs.
    await screen.findByRole("region", { name: "Local diagnostics" });
    expect(screen.queryByRole("heading", { name: "Launch work" })).toBeNull();
    expect(screen.queryByRole("searchbox", { name: "Filter runs" })).toBeNull();
    // Settings has no Launch work button, so focus lands on its rail button, not on the document.
    await waitFor(() => expect(document.activeElement).toBe(railButton("Settings")));
  });
  it("dismissed with Escape after a palette open, focus returns to a control on the surface it came from (#1366)", async () => {
    const f = setup({ prepared: true });
    await screen.findByRole("region", { name: "Local diagnostics" });
    paletteLaunch(f);
    await screen.findByRole("heading", { name: "Launch work" });
    fireEvent.keyDown(document.activeElement ?? window, { key: "Escape", code: "Escape" });
    await waitFor(() => expect(screen.queryByRole("heading", { name: "Launch work" })).toBeNull());
    await screen.findByRole("region", { name: "Local diagnostics" });
    await waitFor(() => expect(document.activeElement).toBe(railButton("Settings")));
    expect(document.activeElement).not.toBe(document.body);
  });
  it("forgets a Launch work left by the rail: Runs, Launch, another surface, palette Launch, Close (#1366)", async () => {
    const f = setup({ prepared: true });
    await openLaunch();
    await screen.findByRole("heading", { name: "Launch work" });
    fireEvent.click(railButton("Agents"));
    await waitFor(() => expect(screen.queryByRole("heading", { name: "Launch work" })).toBeNull());
    paletteLaunch(f);
    await screen.findByRole("heading", { name: "Launch work" });
    fireEvent.click(await screen.findByRole("button", { name: "Close" }));
    // Agents, where this Launch work was opened, not Runs, where the first one was.
    await waitFor(() => expect(railButton("Agents").getAttribute("aria-current")).toBe("page"));
    expect(screen.queryByRole("searchbox", { name: "Filter runs" })).toBeNull();
    await waitFor(() => expect(document.activeElement).toBe(railButton("Agents")));
  });
  it("on another daemon, says it only launches here and hands over the palette's start (#2425)", async () => {
    const f = setup({ remote: true });
    f.bridge.admissionIntents = {
      start: async (workflowId) => f.bridge.runs.start({ workflowId }),
      list: async () => ({ ok: true, result: [] }),
      abandon: async () => ({ ok: true, result: { abandoned: false } }),
    };
    await openLaunch();
    await screen.findByText("Launch work only launches on this computer's own daemon");
    expect(screen.getByText(/You are connected to lab \(orrery@build-host\)/)).toBeTruthy();
    expect(screen.getByText("This sign-in may not read this daemon's launch configuration.")).toBeTruthy();
    // The reason is text on the page, and each disabled button carries it too.
    expect(screen.getByText(/^Preview and Launch are not available\. Launch work only launches/)).toBeTruthy();
    for (const name of ["Preview launch", "Launch"]) {
      const button = screen.getByRole("button", { name });
      expect(button.getAttribute("aria-disabled")).toBe("true");
      expect(button.title).toContain("only launches on this computer's own Orrery daemon");
    }
    // The empty workflow menu opens and says why, rather than opening on nothing.
    fireEvent.click(screen.getByRole("button", { name: "Workflow" }));
    expect(screen.getByRole("menu", { name: "Workflow" }).textContent).toContain("This sign-in may not read");
    fireEvent.keyDown(document.activeElement ?? window, { key: "Escape", code: "Escape" });

    fireEvent.click(screen.getByRole("button", { name: "Start from the palette" }));
    const palette = await screen.findByRole("dialog", { name: "Command palette" });
    const query = within(palette).getByRole<HTMLInputElement>("combobox", { name: "Command palette" });
    expect(query.value).toBe("Start or recover a run");
    fireEvent.keyDown(query, { key: "Enter" });
    const menu = await screen.findByRole("menu", { name: "Which workflow?" });
    fireEvent.click(within(menu).getAllByRole("menuitem")[0]!);
    await waitFor(() => expect(f.fake.calls.some((call) => call.method === "runs.start")).toBe(true));
  });
  it("says what is still missing before a local launch: a workflow, a preview, the permission review (#2425)", async () => {
    setup({ prepared: true });
    await openLaunch();
    await screen.findByRole("heading", { name: "Launch work" });
    expect(screen.queryByText("Launch work only launches on this computer's own daemon")).toBeNull();
    expect(screen.getByText(/^Preview and Launch are not available\. Choose a supported workflow/)).toBeTruthy();
    await enter();
    expect(screen.getByText(/^Launch is not available yet\. Preview the exact command/)).toBeTruthy();
    await preview();
    expect(screen.getByText(/^Launch is not available yet\. Confirm the permission review/)).toBeTruthy();
    fireEvent.click(screen.getByRole("checkbox", { name: /I reviewed/ }));
    expect(screen.queryByText(/not available/)).toBeNull();
  });
  it("offers setup and palette navigation before handshake without enabling capture or launch", async () => {
    const f = setup({ disconnected: true });
    const row = f.h.keyboard.list().find((command) => command.label === "Launch or recover work")!;
    act(() => row.action());
    await screen.findByText(/Connect a writable local daemon/);
    expect(f.guided.snapshot).not.toHaveBeenCalled();
    expect(f.guided.submit).not.toHaveBeenCalled();
    fireEvent.click(screen.getByRole("button", { name: "Connection settings" }));
    expect(f.bridge.daemonConnection?.show).toHaveBeenCalled();
    expect(f.diagnostics.setEnabled).not.toHaveBeenCalled();
    expect(resolveRoute(launchUrl())).toEqual({ kind: "launch", surface: "runs" });
    expect(resolveRoute("orrery://launch/arbitrary")).toBeUndefined();
  });
});

/**
 * #1177 asked whether the Launch work page depends on which of two overlapping reads wins when
 * the keyring refuses the journal. It does not, and this pins it: the refusal only ever comes
 * from `retained()`, which a read asks for after its own snapshot has built the controller, and
 * a read that has been overtaken changes nothing. So the page is the one the surviving read
 * renders when nothing overlaps it. (The flake itself was the native suite's prompt answerer;
 * see `test/native-linux/session.ts`.)
 */
describe("a refused keyring across overlapping reads (#1177)", () => {
  const GUIDANCE =
    "Secure run-intent storage is unavailable, so Orrery cannot read its retained launches. An earlier launch may still exist; do not start new work.";
  type Bridge = NonNullable<OrreryBridge["guidedLaunch"]>;
  /** `read` starts another read; the others answer the nth snapshot or retained call, in the order asked. */
  type Step = "read" | `snapshot ${1 | 2}` | `retained ${1 | 2}`;
  /** One read, alone. */
  const ONCE: Step[] = ["snapshot 1", "retained 1"];
  /** A second read after the first has finished: the controller says its context was read again. */
  const TWICE: Step[] = [...ONCE, "read", "snapshot 2", "retained 2"];
  async function play(steps: readonly Step[]) {
    const f = setup({ sample: true });
    const answer = f.guided.snapshot.getMockImplementation()!;
    const waiting = { snapshot: [] as (() => void)[], retained: [] as (() => void)[] };
    f.guided.snapshot.mockImplementation(
      () => new Promise((resolve) => waiting.snapshot.push(() => void answer().then(resolve))),
    );
    (f.guided.retained as Mock<Bridge["retained"]>).mockImplementation(
      () =>
        new Promise((resolve) =>
          waiting.retained.push(() =>
            resolve({
              ok: false,
              error: {
                code: "PROTECTED_STORAGE",
                message: GUIDANCE,
                details: { reason: "keyring-locked", stage: "unconfirmed" },
              },
            }),
          ),
        ),
    );
    await openLaunch();
    for (const step of steps) {
      if (step === "read") {
        fireEvent.click(screen.getAllByRole("button", { name: "Read current launch context" })[0]!);
        continue;
      }
      const [call, nth] = step.split(" ") as ["snapshot" | "retained", string];
      await waitFor(() => expect(waiting[call].length).toBeGreaterThanOrEqual(Number(nth)));
      await act(async () => waiting[call][Number(nth) - 1]!());
    }
    await screen.findByText(GUIDANCE);
    const page = screen.getByLabelText("Launch work workspace");
    const rendered = {
      region: screen.queryByRole("region", { name: "Guided launch" }) !== null,
      text: page.textContent,
      buttons: [...page.querySelectorAll("button")].map(
        (button) =>
          `${button.textContent}${button.disabled || button.getAttribute("aria-disabled") === "true" ? " (disabled)" : ""}`,
      ),
    };
    cleanup();
    while (teardown.length) teardown.pop()?.();
    return rendered;
  }
  it("shows the Guided launch region with the recovery guidance, and offers no launch", async () => {
    const page = await play(ONCE);
    expect(page.region).toBe(true);
    expect(page.text).toContain(GUIDANCE);
    expect(page.text).not.toContain("No run was submitted");
    expect(page.text).not.toContain("could not verify this target");
    expect(page.buttons).toContain("Launch (disabled)");
  });
  it.each<[string, Step[], Step[]]>([
    [
      "the first read's refusal lands before the second read's snapshot",
      ["snapshot 1", "read", "retained 1", "snapshot 2", "retained 2"],
      TWICE,
    ],
    [
      "the second read's snapshot lands before the first read's refusal",
      ["snapshot 1", "read", "snapshot 2", "retained 1", "retained 2"],
      TWICE,
    ],
    [
      "the second read's refusal lands before the first read's",
      ["snapshot 1", "read", "snapshot 2", "retained 2", "retained 1"],
      TWICE,
    ],
    ["both snapshots are out and the first answers first", ["read", "snapshot 1", "snapshot 2", "retained 1"], ONCE],
    ["both snapshots are out and the second answers first", ["read", "snapshot 2", "retained 1", "snapshot 1"], ONCE],
  ])("renders the page of the surviving read when %s", async (_order, steps, alone) => {
    const expected = await play(alone);
    expect(expected.region).toBe(true);
    expect(await play(steps)).toEqual(expected);
  });
});
