// @vitest-environment happy-dom
/**
 * The text an agent shows with a permission ask (#1135): the plan Claude asks to start on is
 * read from the ask's tool call content and shown verbatim, cut at a fixed length; anything
 * else in the tool call is not shown.
 */
import { afterEach, describe, expect, it, vi } from "vitest";
import { cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { PermissionCard } from "../src/attention/permission-card.js";
import { PERMISSION_DETAIL_CUT_NOTE, PERMISSION_DETAIL_LIMIT, permissionDetail } from "../src/attention/card-model.js";
import { PERMISSION_ASK } from "./fixtures-inputs.js";
import { harness, type Harness } from "./harness.js";

let h: Harness | undefined;
afterEach(() => {
  cleanup();
  h?.dispose();
  h = undefined;
});

const text = (t: string) => ({ type: "content", content: { type: "text", text: t } });
const plan = "## Plan\n1. Add the migration\n2. Backfill <script>alert(1)</script>";

describe("permissionDetail", () => {
  it("reads the tool call's text content, verbatim and joined", () => {
    expect(permissionDetail({ toolCall: { title: "ExitPlanMode", content: [text(plan)] } })).toEqual({
      text: plan,
      cut: false,
    });
    expect(permissionDetail({ toolCall: { content: [text("a"), text("b")] } })).toEqual({ text: "a\n\nb", cut: false });
  });

  it.each([
    ["no tool call", {}],
    ["a string tool call", { toolCall: "rm -rf /" }],
    ["no content", { toolCall: { title: "x", rawInput: { plan } } }],
    ["only a diff", { toolCall: { content: [{ type: "diff", path: "a", newText: "b" }] } }],
    ["an image", { toolCall: { content: [{ type: "content", content: { type: "image", data: "x" } }] } }],
    ["blank text", { toolCall: { content: [text("  ")] } }],
  ])("shows nothing for %s", (_name, context) => {
    expect(permissionDetail(context as Record<string, unknown>)).toBeUndefined();
  });

  it("cuts a long text, says so, and marks it cut", () => {
    const shown = permissionDetail({ toolCall: { content: [text("x".repeat(PERMISSION_DETAIL_LIMIT + 10))] } })!;
    expect(shown.cut).toBe(true);
    expect(shown.text.startsWith("x".repeat(PERMISSION_DETAIL_LIMIT))).toBe(true);
    expect(shown.text).toContain(`cut at ${PERMISSION_DETAIL_LIMIT} characters`);
    expect(shown.text.length).toBeLessThan(PERMISSION_DETAIL_LIMIT + 100);
    expect(permissionDetail({ toolCall: { content: [text("x".repeat(PERMISSION_DETAIL_LIMIT))] } })!.cut).toBe(false);
  });
});

describe("PermissionCard", () => {
  it("shows the plan as text under the question", () => {
    h = harness();
    const H = h;
    const input = { ...PERMISSION_ASK, context: { toolCall: { title: "ExitPlanMode", content: [text(plan)] } } };
    render(
      <H.Providers>
        <PermissionCard input={input} placement="inbox" onAnswer={vi.fn()} />
      </H.Providers>,
    );
    const shown = screen.getByRole("region", { name: "What the agent sent with this ask" });
    // Verbatim: markup in the plan is text, never rendered; line breaks are kept.
    expect(shown.textContent).toBe(plan);
    expect(shown.querySelector("script")).toBeNull();
    // In its own scrolling box, reachable from the keyboard, so the answer stays on the card.
    expect(shown.classList.contains("orrery-card__detail")).toBe(true);
    expect(shown.getAttribute("tabindex")).toBe("0");
    expect(screen.getByRole("button", { name: /Allow once$/ })).toBeTruthy();
    expect(screen.queryByText(PERMISSION_DETAIL_CUT_NOTE)).toBeNull();
  });

  it("offers only the way to decline a plan it could not show whole, and sends that", () => {
    h = harness();
    const H = h;
    const onAnswer = vi.fn();
    const long = `## Plan\n${"- step\n".repeat(PERMISSION_DETAIL_LIMIT)}`;
    const input = { ...PERMISSION_ASK, context: { toolCall: { title: "ExitPlanMode", content: [text(long)] } } };
    render(
      <H.Providers>
        <PermissionCard input={input} placement="inbox" onAnswer={onAnswer} />
      </H.Providers>,
    );
    const card = screen.getByRole("region", { name: /Run a shell command\?/ });
    expect(within(card).getByText(PERMISSION_DETAIL_CUT_NOTE)).toBeTruthy();
    // Nothing that allows: not once, not as a rule.
    expect(within(card).queryByRole("button", { name: /Allow once$/ })).toBeNull();
    expect(within(card).queryByRole("button", { name: "Always allow" })).toBeNull();
    // Nothing is chosen for them: the decline is picked, then sent.
    const answer = within(card).getByRole("button", { name: /^Answer$/ });
    fireEvent.click(answer);
    expect(onAnswer).not.toHaveBeenCalled();
    fireEvent.click(within(card).getByRole("button", { name: /Deny$/ }));
    fireEvent.click(answer);
    expect(onAnswer).toHaveBeenCalledTimes(1);
    expect(onAnswer.mock.calls[0]![0]).toMatchObject({ optionId: "deny" });
  });
});
