// @vitest-environment happy-dom
/**
 * The prompt an agent step sends, in the inspector (#1380): it is the dry run's own prompt for
 * that step, with what the engine appends, so it equals what the dry run records.
 */
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { act, cleanup, fireEvent, screen, waitFor, within } from "@testing-library/react";
import type { WorkflowDraftDryRunResult } from "@orrery/protocol";
import { harness, installBridge, renderChrome, stubMatchMedia } from "./harness.js";
import { draftBridge, type Doc } from "./fixtures-workflow-drafts.js";

const teardown: (() => void)[] = [];
beforeEach(() => stubMatchMedia(1440));
afterEach(() => {
  cleanup();
  while (teardown.length) teardown.pop()?.();
});

const FLOW: Doc = {
  id: "ai-sdlc",
  name: "Build",
  version: "1",
  start: "start",
  nodes: {
    start: { type: "start" },
    build: { type: "agent", agent: { role: "builder" }, template: "sdlc/build" },
    review: { type: "agent", agent: { role: "reviewer" }, prompt: "Review it." },
    gate: { type: "gate", question: "Ship it?", options: ["ship", "hold"] },
    done: { type: "end" },
  },
  edges: [
    { from: "start", to: "build" },
    { from: "build", to: "review" },
    { from: "review", to: "gate" },
    { from: "gate", to: "done" },
  ],
};

const BUILD_PROMPT = "Build the thing.\n\n## Deliverables\n\n- **code** at `dry-run:/code`";

function answer(revision: number, params: Record<string, unknown>): WorkflowDraftDryRunResult {
  return {
    runId: "run-dry",
    run: {
      id: "run-dry",
      name: "ai-sdlc",
      workflowId: "ai-sdlc",
      workflowVersion: "1+dryrun.0123456789abcdef",
      status: "succeeded",
      outcome: "success",
      createdAt: "2026-12-02T12:00:00.000Z",
      dryRun: { definitionRevision: "sha256:def", draftRevision: revision },
    },
    report: {
      runId: "run-dry",
      status: "completed",
      outcome: "success",
      dryRun: {
        definitionRevision: "sha256:def",
        draftRevision: revision,
        fixtures: "sha256:f",
        capabilities: "sha256:c",
      },
      runs: [{ runId: "run-dry", workflowId: "ai-sdlc", status: "completed" }],
      choices: [],
      untakenOptions: [],
      untakenEdges: [],
      unreachedNodes: [],
      assumptions: [],
      failures: [],
      limits: "Simulated with fixtures: no agent, tool, integration or person took part.",
    },
    simulatedPrompts: {
      prompts: [
        { runId: "run-dry", nodeId: "build", text: BUILD_PROMPT },
        // A child run's step of the same name is not this step.
        { runId: "run-child", nodeId: "review", text: "Child review." },
        ...(params.fixtures && (params.fixtures as { agents?: unknown }).agents
          ? [{ runId: "run-dry", nodeId: "review", text: "Review it, with fixtures." }]
          : []),
      ],
      omitted: 0,
    },
    asOf: "2026-12-02T12:00:01.000Z",
  };
}

async function openEditor() {
  const fake = installBridge({ deepLink: "orrery://workflow/ai-sdlc" });
  teardown.push(fake.install());
  const drafts = draftBridge(fake, { base: FLOW, dryRun: answer });
  let epoch = 1;
  fake.bridge.daemonConnection = {
    read: () => ({ epoch, url: "http://localhost:6722", source: "saved", environmentOverride: false }),
    subscribe: () => () => {},
    onShow: () => () => {},
    show: () => {},
    cancel: () => {},
    activate: () => {},
    connect: async () => ({ ok: true }),
  } as unknown as NonNullable<typeof fake.bridge.daemonConnection>;
  const h = harness();
  teardown.push(h.dispose);
  renderChrome(h);
  fireEvent.click(await screen.findByRole("button", { name: "Edit" }));
  await screen.findByRole("listbox", { name: "ai-sdlc draft graph" });
  await act(async () => {});
  return Object.assign(drafts, {
    retarget: () => (epoch += 1),
    regrant: () => fake.connect({ ...fake.connection, authority: (fake.connection.authority ?? 0) + 1 }),
  });
}

const select = (id: string) =>
  fireEvent.click(
    within(screen.getByRole("list", { name: "Nodes, in file order" })).getByRole("button", {
      name: new RegExp(` ${id}$`),
    }),
  );
const inspector = () => screen.getByRole("complementary", { name: "Inspector" });

describe("an agent step's prompt in the inspector (#1380)", () => {
  it("shows the dry run's prompt for the step, equal to what the dry run recorded", async () => {
    const drafts = await openEditor();
    select("build");
    expect(within(inspector()).getByText(/Run a dry run to see the exact prompt this step sends/)).toBeTruthy();
    fireEvent.click(within(inspector()).getByRole("button", { name: "Preview with a dry run" }));
    const shown = await within(inspector()).findByRole("region", { name: "Prompt for build" });

    const call = drafts.calls.find((c) => c.method === "workflowDrafts.dryRun");
    expect(call?.params).toEqual({ workflowId: "ai-sdlc", expectedRevision: 0, fixtures: {} });
    expect(shown.textContent).toBe(BUILD_PROMPT);

    // The dry run panel shows the same text for the same step.
    fireEvent.click(screen.getByRole("button", { name: "Dry run" }));
    const panel = await screen.findByRole("region", { name: "Dry run" });
    expect(within(panel).getByRole("region", { name: "Simulated prompt for build" }).textContent).toBe(
      shown.textContent,
    );
  });

  it("says when the dry run did not reach a step, and never shows a child run's prompt as the step's", async () => {
    await openEditor();
    select("build");
    fireEvent.click(within(inspector()).getByRole("button", { name: "Preview with a dry run" }));
    await within(inspector()).findByRole("region", { name: "Prompt for build" });
    select("review");
    expect(within(inspector()).getByText("The dry run did not reach this step.")).toBeTruthy();
    expect(within(inspector()).queryByRole("region", { name: "Prompt for review" })).toBeNull();
  });

  it("marks the prompt as before the latest edits once the draft moves on", async () => {
    await openEditor();
    select("build");
    fireEvent.click(within(inspector()).getByRole("button", { name: "Preview with a dry run" }));
    await within(inspector()).findByRole("region", { name: "Prompt for build" });
    fireEvent.click(screen.getByRole("button", { name: "Tidy layout" }));
    await waitFor(() => expect(within(inspector()).getByText(/before the latest edits/)).toBeTruthy());
    expect(within(inspector()).getByRole("button", { name: "Preview with a dry run" })).toBeTruthy();
  });

  it("shows nothing for a step that is not an agent", async () => {
    await openEditor();
    select("done");
    expect(within(inspector()).queryByText("Prompt this step sends")).toBeNull();
  });

  it("reuses the dry run's fixtures across revisions, and none once the draft's scope moves", async () => {
    const drafts = await openEditor();
    const dryCalls = () => drafts.calls.filter((c) => c.method === "workflowDrafts.dryRun").map((c) => c.params);
    fireEvent.click(screen.getByRole("button", { name: "Dry run" }));
    const panel = await screen.findByRole("region", { name: "Dry run" });
    fireEvent.click(within(panel).getByRole("button", { name: /What gate answers in the dry run/ }));
    fireEvent.click(await screen.findByRole("menuitem", { name: "hold" }));
    fireEvent.click(within(panel).getByRole("button", { name: "Run a dry run" }));
    await waitFor(() => expect(dryCalls()).toHaveLength(1));
    const synthetic = { choices: { gate: "hold" } };
    expect(dryCalls()[0]!.fixtures).toEqual(synthetic);

    // A later revision of the same draft, owner, target and grant keeps them.
    fireEvent.click(screen.getByRole("button", { name: "Tidy layout" }));
    select("build");
    await waitFor(() => expect(within(inspector()).getByText(/before the latest edits/)).toBeTruthy());
    fireEvent.click(within(inspector()).getByRole("button", { name: "Preview with a dry run" }));
    await waitFor(() => expect(dryCalls()).toHaveLength(2));
    expect(dryCalls()[1]).toEqual({ workflowId: "ai-sdlc", expectedRevision: 1, fixtures: synthetic });

    // Access lost and given back on the same target: the old fixtures are not reused.
    await act(async () => drafts.regrant());
    select("build");
    fireEvent.click(await within(inspector()).findByRole("button", { name: "Preview with a dry run" }));
    await waitFor(() => expect(dryCalls()).toHaveLength(3));
    expect(dryCalls()[2]!.fixtures).toEqual({});
  });

  it("does not reuse fixtures given to another daemon target", async () => {
    const drafts = await openEditor();
    const dryCalls = () => drafts.calls.filter((c) => c.method === "workflowDrafts.dryRun").map((c) => c.params);
    fireEvent.click(screen.getByRole("button", { name: "Dry run" }));
    const panel = await screen.findByRole("region", { name: "Dry run" });
    fireEvent.click(within(panel).getByRole("button", { name: /What gate answers in the dry run/ }));
    fireEvent.click(await screen.findByRole("menuitem", { name: "ship" }));
    fireEvent.click(within(panel).getByRole("button", { name: "Run a dry run" }));
    await waitFor(() => expect(dryCalls()).toHaveLength(1));
    drafts.retarget();
    select("build");
    fireEvent.click(within(inspector()).getByRole("button", { name: /Preview with a dry run|Run the dry run again/ }));
    await waitFor(() => expect(dryCalls()).toHaveLength(2));
    expect(dryCalls()[1]!.fixtures).toEqual({});
  });
});
