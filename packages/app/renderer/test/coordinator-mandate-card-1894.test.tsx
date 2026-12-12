// @vitest-environment happy-dom
/**
 * A mandate request's card (#1894): a standing grant draws its whole machine-verified scope and
 * limits (every tool, every workflow id, every run id, the most actions, how long it lasts), or it
 * offers Deny only. Drawn straight from `ActionCard`, with no panel around it.
 */
import { afterEach, describe, expect, it, vi } from "vitest";
import { cleanup, fireEvent, render, within } from "@testing-library/react";
import {
  COORDINATOR_MANDATE_ACTIONS_MAX,
  COORDINATOR_MANDATE_MINUTES_MAX,
  COORDINATOR_MANDATE_RUNS_MAX,
  COORDINATOR_MANDATE_TOOLS,
  COORDINATOR_MANDATE_WORKFLOWS_MAX,
  CoordinatorMandateRequestSchema,
} from "@orrery/protocol";
import { ActionCard } from "../src/coordinator/action-card.js";
import { mandateScope, minutesInWords, type BoundCoordinatorAction } from "../src/coordinator/actions-model.js";

const AT = "2026-12-10T09:00:00.000Z";
const EXPIRES = "2026-12-11T09:00:00.000Z";
const DIGEST = `sha256:${"a".repeat(64)}`;

const ids = (prefix: string, n: number) =>
  Array.from({ length: n }, (_, i) => `${prefix}_${String(i).padStart(2, "0")}_${"x".repeat(200)}`);

/** The largest request the schema allows: every tool, every workflow and run slot, the top limits. */
const MAX_REQUEST = {
  summary: `Run the nightly set and tidy up after it. ${"s".repeat(450)}`,
  tools: [...COORDINATOR_MANDATE_TOOLS],
  workflows: ids("wf", COORDINATOR_MANDATE_WORKFLOWS_MAX),
  runs: ids("run", COORDINATOR_MANDATE_RUNS_MAX),
  maxActions: COORDINATOR_MANDATE_ACTIONS_MAX,
  expiresInMinutes: COORDINATOR_MANDATE_MINUTES_MAX,
};

const mandateAction = (args: Record<string, unknown> | undefined): BoundCoordinatorAction => ({
  id: "act_1",
  changedSeq: 4,
  callId: "call_1",
  tool: "request_mandate",
  kind: "mandate",
  effect: "run",
  argsDigest: DIGEST,
  expiresAt: EXPIRES,
  status: "proposed",
  proposedAt: AT,
  threadId: "thr_01M4MA2C7QZ8Y5D3N0K6WXR4TB",
  ...(args !== undefined ? { args } : {}),
  binding: { epoch: 1, grant: 1 },
});

function draw(args: Record<string, unknown> | undefined) {
  const onDecide = vi.fn();
  const { container } = render(
    <ActionCard action={mandateAction(args)} announce={false} pending={false} onDecide={onDecide} />,
  );
  return { card: container, onDecide };
}

const listed = (card: HTMLElement, label: string) =>
  Array.from(within(card).getByRole("list", { name: label }).querySelectorAll("li"), (li) => li.textContent);

afterEach(cleanup);

describe("a mandate request's card", () => {
  it("draws every part of a maximum-size request, and offers Approve for it", () => {
    expect(CoordinatorMandateRequestSchema.safeParse(MAX_REQUEST).success).toBe(true);
    const { card, onDecide } = draw(MAX_REQUEST);
    expect(listed(card, "tools")).toEqual([
      "start_workflow (Start a workflow)",
      "submit_request (Submit a request)",
      "cancel_run (Cancel a run)",
      "resume_run (Resume a run)",
      "message_agent (Message a run's agent)",
      "set_session_control (Change a run session's control)",
    ]);
    expect(listed(card, "workflows")).toEqual(MAX_REQUEST.workflows);
    expect(listed(card, "runs")).toEqual(MAX_REQUEST.runs);
    expect(card.querySelector("[data-mandate-part='summary'] dd")!.textContent).toBe(MAX_REQUEST.summary);
    expect(card.querySelector("[data-mandate-part='maxActions'] dd")!.textContent).toBe("200 actions");
    expect(card.querySelector("[data-mandate-part='expiresInMinutes'] dd")!.textContent).toBe(
      "10080 minutes (7 days) from approval",
    );
    expect(within(card).queryByText(/not drawn here/)).toBeNull();
    // Both kinds of tool: the runs its own starts create are covered too, and it says so.
    expect(card.querySelector("[data-mandate-part='startedRuns']")!.textContent).toBe(
      "It can also start workflows, so its run tools (cancel_run, resume_run, message_agent, set_session_control) can act on the runs its own starts create later. Those runs are not listed above, because they do not exist yet.",
    );
    const approve = within(card).getByRole("button", { name: "Approve" });
    expect(approve.getAttribute("aria-disabled")).toBeNull();
    fireEvent.click(approve);
    expect(onDecide).toHaveBeenCalledWith(expect.objectContaining({ argsDigest: DIGEST }), "approve", "");
  });

  it.each([
    ["a run beyond the bound", { ...MAX_REQUEST, runs: ids("run", COORDINATOR_MANDATE_RUNS_MAX + 1) }],
    ["a workflow beyond the bound", { ...MAX_REQUEST, workflows: ids("wf", COORDINATOR_MANDATE_WORKFLOWS_MAX + 1) }],
    ["a field the card does not draw", { ...MAX_REQUEST, alsoCovers: "publish_workflow_draft" }],
    ["a tool a mandate cannot cover", { ...MAX_REQUEST, tools: ["start_workflow", "publish_workflow_draft"] }],
    ["no limit on its actions", { ...MAX_REQUEST, maxActions: undefined }],
  ])("withholds Approve when a part cannot be shown: %s", (_name, args) => {
    const { card, onDecide } = draw(args);
    const approve = within(card).getByRole("button", { name: "Approve" });
    expect(approve.getAttribute("aria-disabled")).toBe("true");
    expect(approve.getAttribute("title")).toMatch(/cannot be shown in full/);
    expect(within(card).getByText(/cannot be shown in full/)).toBeTruthy();
    expect(card.querySelector("[data-mandate-part]")).toBeNull();
    fireEvent.click(approve);
    expect(onDecide).not.toHaveBeenCalled();
    const deny = within(card).getByRole("button", { name: "Deny" });
    expect(deny.getAttribute("aria-disabled")).toBeNull();
    fireEvent.click(deny);
    expect(onDecide).toHaveBeenCalledWith(expect.anything(), "deny", "");
  });

  it("names no later runs when it cannot start any, and says none for an empty list", () => {
    const { card } = draw({
      summary: "Cancel the stuck one.",
      tools: ["cancel_run"],
      runs: ["run_1"],
      maxActions: 1,
      expiresInMinutes: 90,
    });
    expect(card.querySelector("[data-mandate-part='startedRuns']")).toBeNull();
    expect(card.querySelector("[data-mandate-part='workflows'] dd")!.textContent).toBe("none");
    expect(card.querySelector("[data-mandate-part='maxActions'] dd")!.textContent).toBe("1 action");
    expect(card.querySelector("[data-mandate-part='expiresInMinutes'] dd")!.textContent).toBe(
      "90 minutes (1 hour 30 minutes) from approval",
    );
    expect(within(card).getByRole("button", { name: "Approve" }).getAttribute("aria-disabled")).toBeNull();
  });

  it("names no later runs when it only starts workflows", () => {
    const { card } = draw({
      summary: "Start nightly.",
      tools: ["start_workflow"],
      workflows: ["nightly"],
      maxActions: 2,
      expiresInMinutes: 30,
    });
    expect(card.querySelector("[data-mandate-part='startedRuns']")).toBeNull();
    expect(card.querySelector("[data-mandate-part='runs'] dd")!.textContent).toBe("none named");
  });
});

describe("mandateScope and minutesInWords", () => {
  it("keeps strings exactly as the digest binds them, and refuses what is not a mandate", () => {
    const scope = mandateScope({ ...MAX_REQUEST, summary: "  padded  " });
    expect(scope.ok && scope.scope.summary).toBe("  padded  ");
    expect(mandateScope({}).ok).toBe(false);
  });

  it("says a duration in minutes and, from an hour, in days, hours and minutes", () => {
    expect(minutesInWords(1)).toBe("1 minute");
    expect(minutesInWords(59)).toBe("59 minutes");
    expect(minutesInWords(60)).toBe("60 minutes (1 hour)");
    expect(minutesInWords(1441)).toBe("1441 minutes (1 day 1 minute)");
    expect(minutesInWords(2 * 1440 + 120)).toBe("3000 minutes (2 days 2 hours)");
  });
});
