// @vitest-environment happy-dom
/**
 * Prompts beside Workflows (#1380): the route that names the tab and a template in it, the
 * list's groups, and the tabs on the Workflows surface that switch between the two.
 */
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { cleanup, fireEvent, screen, waitFor, within } from "@testing-library/react";
import { describeRoute, promptsUrl, resolveRoute, workflowsUrl } from "../src/route-table.js";
import { promptGroups } from "../src/template-authoring/prompt-groups.js";
import type { TemplateAsset } from "../src/template-authoring/model.js";
import { harness, installBridge, renderChrome, stubMatchMedia } from "./harness.js";

const teardown: (() => void)[] = [];
beforeEach(() => stubMatchMedia(1440));
afterEach(() => {
  cleanup();
  while (teardown.length) teardown.pop()?.();
});

describe("the prompts route", () => {
  it("names the tab, and a template whose id holds a slash, and round-trips", () => {
    expect(resolveRoute(promptsUrl())).toEqual({ kind: "prompts", surface: "workflows" });
    expect(promptsUrl("sdlc/review")).toBe("orrery://prompts/sdlc/review");
    expect(resolveRoute(promptsUrl("sdlc/review"))).toEqual({
      kind: "prompts",
      surface: "workflows",
      templateId: "sdlc/review",
    });
    expect(resolveRoute(promptsUrl("a b/c%d"))).toMatchObject({ templateId: "a b/c%d" });
    expect(describeRoute({ kind: "prompts", surface: "workflows", templateId: "x" })).toEqual({
      type: "prompt template",
      id: "x",
    });
  });
});

const asset = (id: string, extra: Partial<TemplateAsset> = {}): TemplateAsset => ({
  key: `templates/${id}.md`,
  id,
  version: "1",
  requires: [],
  partials: [],
  usedBy: [],
  source: { state: "withheld" },
  ...extra,
});

describe("the Prompts list's groups", () => {
  it("separates prompt templates, partials and pack variants", () => {
    const groups = promptGroups(
      [
        asset("review", { usedBy: ["ai-sdlc/review"], partials: ["footer"] }),
        asset("sdlc/plan", { usedBy: ["ai-sdlc/plan"] }),
        asset("footer"),
        asset("team/review"),
        asset("orphan"),
      ],
      [{ key: "draft:team/plan", id: "team/plan" }],
    );
    expect(groups.templates.map((row) => row.id)).toEqual(["orphan", "review", "sdlc/plan"]);
    expect(groups.partials.map((row) => row.id)).toEqual(["footer"]);
    // `team/review` varies `review`; `sdlc/plan` has no `plan` to vary, so it is a template.
    expect(groups.variants.map((row) => [row.id, row.draft ?? false])).toEqual([
      ["team/plan", true],
      ["team/review", false],
    ]);
  });

  it("keeps an included template that a step also uses among the templates", () => {
    const groups = promptGroups([asset("shared", { usedBy: ["wf/step"] }), asset("main", { partials: ["shared"] })]);
    expect(groups.partials).toEqual([]);
    expect(groups.templates.map((row) => row.id)).toEqual(["main", "shared"]);
  });
});

describe("the Workflows surface's tabs", () => {
  it("switches between the workflows and the prompts through their routes", async () => {
    const fake = installBridge({ deepLink: workflowsUrl() });
    teardown.push(fake.install());
    const h = harness();
    teardown.push(h.dispose);
    renderChrome(h);
    const tabs = await screen.findByRole("group", { name: "Workflows view" });
    const pressed = () =>
      screen.getByRole("group", { name: "Workflows view" }).querySelector('[aria-pressed="true"]')?.textContent;
    expect(pressed()).toBe("Workflows");
    fireEvent.click(within(tabs).getByRole("button", { name: "Prompts" }));
    await waitFor(() => expect(pressed()).toBe("Prompts"));
    // This fake serves no template catalog, so the tab says so rather than drawing an empty editor.
    expect(await screen.findByText("Prompt templates unavailable")).toBeTruthy();
    fireEvent.click(
      within(screen.getByRole("group", { name: "Workflows view" })).getByRole("button", { name: "Workflows" }),
    );
    await waitFor(() => expect(pressed()).toBe("Workflows"));
  });
});
