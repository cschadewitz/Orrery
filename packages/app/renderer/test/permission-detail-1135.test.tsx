// @vitest-environment happy-dom
/**
 * The text an agent shows with a permission ask (#1135): the plan Claude asks to start on is
 * read from the ask's tool call content and shown verbatim, cut at a fixed length; anything
 * else in the tool call is not shown.
 */
import { afterEach, describe, expect, it, vi } from "vitest";
import { cleanup, render, screen } from "@testing-library/react";
import { PermissionCard } from "../src/attention/permission-card.js";
import { PERMISSION_DETAIL_LIMIT, permissionDetail } from "../src/attention/card-model.js";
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
    expect(permissionDetail({ toolCall: { title: "ExitPlanMode", content: [text(plan)] } })).toBe(plan);
    expect(permissionDetail({ toolCall: { content: [text("a"), text("b")] } })).toBe("a\n\nb");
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

  it("cuts a long text and says so", () => {
    const shown = permissionDetail({ toolCall: { content: [text("x".repeat(PERMISSION_DETAIL_LIMIT + 10))] } })!;
    expect(shown.startsWith("x".repeat(PERMISSION_DETAIL_LIMIT))).toBe(true);
    expect(shown).toContain(`cut at ${PERMISSION_DETAIL_LIMIT} characters`);
    expect(shown.length).toBeLessThan(PERMISSION_DETAIL_LIMIT + 100);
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
    const shown = screen.getByText((_, el) => el?.classList.contains("orca-well") === true);
    // Verbatim: markup in the plan is text, never rendered.
    expect(shown.textContent).toBe(plan);
    expect(shown.querySelector("script")).toBeNull();
  });
});
