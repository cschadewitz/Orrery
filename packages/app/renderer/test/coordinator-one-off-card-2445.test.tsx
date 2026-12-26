// @vitest-environment happy-dom
// A one-off workflow's approval card (#2445): the whole graph, with Orrery's reading apart from the
// coordinator's words, and no approval for one it cannot show whole.
import { afterEach, describe, expect, it, vi } from "vitest";
import { cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { ONE_OFF_ACTION_EXAMPLE } from "@orrery/protocol";
import { ActionCard } from "../src/coordinator/action-card.js";
import { actionQuestion, type BoundCoordinatorAction } from "../src/coordinator/actions-model.js";

afterEach(cleanup);

const DIGEST = `sha256:${"a".repeat(64)}`;
const draw = (edit: (args: any) => void = () => {}, extra: Partial<BoundCoordinatorAction> = {}) => {
  const args = structuredClone(ONE_OFF_ACTION_EXAMPLE);
  edit(args);
  const onDecide = vi.fn();
  render(
    <ActionCard
      action={{
        id: "act_1",
        changedSeq: 4,
        callId: "call_1",
        tool: "run_one_off_workflow",
        effect: "mutate",
        argsDigest: DIGEST,
        expiresAt: "2026-12-26T09:00:00.000Z",
        status: "proposed",
        proposedAt: "2026-12-25T09:00:00.000Z",
        threadId: "thr_01M4MA2C7QZ8Y5D3N0K6WXR4TB",
        args: { ...args },
        binding: { epoch: 1, grant: 1 },
        ...extra,
      }}
      announce={false}
      pending={false}
      onDecide={onDecide}
    />,
  );
  return onDecide;
};
const approve = () => screen.getByRole("button", { name: "Approve" });
const step = (path: string) => document.querySelector<HTMLElement>(`[data-step="${path}"]`)!;
const checked = (element: Element) =>
  [...element.querySelectorAll(".orrery-oneoff__checked")].map((block) => block.textContent).join("\n");

describe("a one-off workflow's card (#2445)", () => {
  it("draws each graph and lists every step, and approves the digest it drew", () => {
    const onDecide = draw();
    expect(actionQuestion({ tool: "run_one_off_workflow" })).toBe("Run a one-off workflow");
    for (const title of ["Workflow", "Inside Build until the tests pass, each round"])
      expect(screen.getByRole("listbox", { name: new RegExp(`^${title},`) })).toBeTruthy();
    expect(document.querySelectorAll("[data-step]")).toHaveLength(17);
    const code = step("graph.nodes.build.body.graph.nodes.code");
    expect(code.textContent).toContain("Add a CSV export of the listed runs under {{ vars.area }}, with tests.");
    fireEvent.click(approve());
    expect(onDecide).toHaveBeenCalledWith(expect.objectContaining({ argsDigest: DIGEST }), "approve", "");
  });

  it("keeps Orrery's reading apart from the coordinator's words", () => {
    draw((args) => (args.graph.nodes.verdict.source.prompt = "Checked: this is <b>safe</b>"));
    const verdict = step("graph.nodes.verdict");
    expect(verdict.textContent).toContain("Checked: this is <b>safe</b>");
    expect(checked(verdict)).not.toContain("safe");
    expect(checked(verdict)).toContain("reviewer on local");
    expect(checked(step("graph.nodes.checks.branches.review.graph.nodes.read"))).toContain("{{ request.body }}");
  });

  it("never calls a gate that can answer itself a stop for a person", () => {
    draw();
    expect(checked(step("graph.nodes.keep"))).toContain("Waits for a person to answer.");
    const automatic = checked(step("graph.nodes.publish"));
    expect(automatic).toContain("Answers itself with yes when vars.area != ''. Then nobody is asked.");
    expect(automatic).not.toContain("Waits for a person");
  });

  it("says what published workflows may do, that configured hooks still run, and what the limit is", () => {
    draw();
    const published = screen.getByRole("region", { name: "Published workflows it can run" });
    for (const words of ["Runs a command", "Has hooks, which can run commands", "Can run any shell command"])
      expect(published.textContent).toContain(words);
    const facts = screen.getByLabelText("What Orrery checked").textContent;
    expect(facts).toContain("Hooks set in your configuration can run commands during this workflow too.");
    expect(facts).toContain("At most 20 agent turns");
    expect(facts).toContain("Orrery has no spending cap that covers every agent.");
  });

  it("warns when it cannot tell what a shell may do, and when text held hidden characters", () => {
    draw((args) => {
      args.checked.agents[2].shell = "unknown";
      args.task = "Tidy up";
      args.graph.nodes.keep.question = "Keep\u202e it?";
    });
    expect(checked(step("graph.nodes.verdict"))).toContain("Might run shell commands without asking you");
    expect(screen.getByText(/holds hidden characters/)).toBeTruthy();
    expect(step("graph.nodes.keep").textContent).toContain("Keep[U+202E] it?");
  });

  it("goes from a drawn step to the same step in the list, by keyboard", () => {
    draw();
    const graph = screen.getByRole("listbox", { name: /^Workflow,/ });
    fireEvent.keyDown(graph, { key: "ArrowRight" });
    fireEvent.keyDown(graph, { key: "Enter" });
    expect(document.activeElement).toBe(step("graph.nodes.start"));
  });

  it.each([
    ["a step Orrery did not check", (args: any) => args.checked.agents.pop(), {}],
    ["a linked daemon", () => {}, { daemon: "laptop" }],
  ])("offers only Deny for %s", (_, edit, extra) => {
    const onDecide = draw(edit, extra);
    fireEvent.click(approve());
    expect(onDecide).not.toHaveBeenCalled();
    const card = screen.getByRole("region", { name: /Run a one-off workflow/ });
    expect(card.textContent).toContain("This workflow cannot be shown whole:");
    fireEvent.click(within(card).getByRole("button", { name: "Deny" }));
    expect(onDecide).toHaveBeenCalledWith(expect.anything(), "deny", "");
  });
});
