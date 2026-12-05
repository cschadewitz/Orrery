/**
 * Draining and removing a pool member (#1237) as `config.set { edits }` lowers them: the
 * planners' edits change only the touched items, and every comment and other line stays.
 */
import { describe, expect, it } from "vitest";
import { parse } from "yaml";
import { withDraining, withoutPoolMember } from "@orrery/core";
import { lowerConfigEdits } from "../src/config-collection-edits.js";

const YAML = `# workspace
remotes:
  - id: a
    destination: ci@a
  - id: b
    destination: ci@b
pools:
  # the build boxes
  - id: builders
    name: Build boxes
    remotes:
      - a # the old one
      - b
`;

function step(text: string, plan: ReturnType<typeof withDraining>): string {
  if (plan.kind !== "edits") throw new Error(plan.kind);
  return lowerConfigEdits(text, plan.edits);
}

describe("pool drain edits against the YAML document (#1237)", () => {
  it("drains, then removes a member, keeping comments and the rest of the file", () => {
    const drained = step(YAML, withDraining(parse(YAML), "builders", "a", true));
    expect(parse(drained).pools[0].draining).toEqual(["a"]);
    expect(drained).toContain("# the build boxes");
    const removed = step(drained, withoutPoolMember(parse(drained), "builders", "a"));
    expect(parse(removed).pools).toEqual([{ id: "builders", name: "Build boxes", remotes: ["b"] }]);
    expect(parse(removed).remotes).toHaveLength(2);
    expect(removed).toContain("# workspace");
    expect(removed).toContain("# the build boxes");
    expect(removed).not.toContain("# the old one");
  });

  it("stops draining one member of two, then the last", () => {
    let text = step(YAML, withDraining(parse(YAML), "builders", "a", true));
    text = step(text, withDraining(parse(text), "builders", "b", true));
    expect(parse(text).pools[0].draining).toEqual(["a", "b"]);
    text = step(text, withDraining(parse(text), "builders", "a", false));
    expect(parse(text).pools[0].draining).toEqual(["b"]);
    text = step(text, withDraining(parse(text), "builders", "b", false));
    expect(parse(text).pools[0]).toEqual({ id: "builders", name: "Build boxes", remotes: ["a", "b"] });
  });
});
