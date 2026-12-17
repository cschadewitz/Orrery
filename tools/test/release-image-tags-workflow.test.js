// Release (image tags), .github/workflows/release-image-tags.yml (#1866): the server image's
// floating tags move only with the update feed's server rings, from main, to a published
// release's recorded image, and Desktop feed (promote) hands off only a whole-ring promotion.
import { readFileSync } from "node:fs";
import { createRequire } from "node:module";
import { describe, expect, it } from "vitest";

const { parse } = createRequire(new URL("../../packages/cli/package.json", import.meta.url))("yaml");
const read = (path) => readFileSync(new URL(`../../${path}`, import.meta.url), "utf8");
const wf = parse(read(".github/workflows/release-image-tags.yml"));
const promote = parse(read(".github/workflows/feed-promote.yml"));

describe("release-image-tags.yml", () => {
  it("runs only on dispatch, from main, one move at a time", () => {
    expect(Object.keys(wf.on)).toEqual(["workflow_dispatch"]);
    expect(wf.on.workflow_dispatch.inputs.ring.options).toEqual(["stable", "preview"]);
    expect(wf.jobs.move.if).toBe(
      "github.ref == 'refs/heads/main' && (vars.ORRERY_FEED_BUCKET || vars.ORCA_FEED_BUCKET) != ''",
    );
    expect(wf.concurrency).toEqual({ group: "release-image-tags", "cancel-in-progress": false });
    // Never while GHCR retention deletes (#1867).
    expect(wf.jobs.move.concurrency).toEqual({
      group: "release-draft-writes",
      "cancel-in-progress": false,
      queue: "max",
    });
    expect(wf.permissions).toEqual({ contents: "read" });
    expect(wf.jobs.move.permissions).toEqual({ contents: "read", packages: "write", actions: "read" });
  });

  it("is authorized by a proven promotion and the live ring state, not by its inputs", () => {
    const steps = wf.jobs.move.steps;
    expect(wf.on.workflow_dispatch.inputs.promotion.required).toBe(true);
    expect(steps[0].name).toBe("Refuse while the feed is paused");
    const promotion = steps.find((s) => s.name === "The promotion this move belongs to").run;
    expect(promotion).toContain(".github/workflows/feed-promote.yml workflow_dispatch main");
    expect(promotion).toContain('"Desktop feed (promote) server $RING $VERSION 100%"');
    expect(promotion).toContain("promote server $VERSION in $RING");
    // The run name it checks is the one feed-promote.yml gives its runs.
    expect(promote["run-name"]).toBe(
      "Desktop feed (promote) ${{ inputs.channel }} ${{ inputs.ring }} ${{ inputs.version }} ${{ inputs.percent }}%",
    );
    expect(promote.jobs.promote.name).toBe("promote ${{ inputs.channel }} ${{ inputs.version }} in ${{ inputs.ring }}");
    // The live rings.json, read-only, in the same step as the registry write.
    expect(wf.jobs.move.environment).toBe("feed-reader");
    const move = steps.find((s) => s.name === "Move the tags");
    expect(move.env.AWS_ACCESS_KEY_ID).toBe("${{ secrets.ORCA_FEED_READER_ACCESS_KEY_ID }}");
    expect(JSON.stringify(wf)).not.toMatch(/ORCA_FEED_ACCESS_KEY_ID|desktop-feed/);
    expect(steps.indexOf(move)).toBe(steps.length - 1);
  });

  it("moves tags only to the release's recorded and proven image index", () => {
    const steps = wf.jobs.move.steps;
    const recorded = steps.find((s) => s.id === "recorded").run;
    expect(recorded).toContain("(.draft | not)");
    expect(recorded).toContain("tools/deploy/release-image.sh check");
    const move = steps.find((s) => s.name === "Move the tags");
    expect(move.env.INDEX).toBe("${{ steps.recorded.outputs.index }}");
    expect(move.run).toContain("node tools/docker/floating-tags.mjs");
    expect(move.run).toContain("--dry-run");
  });
});

describe("feed-promote.yml hands the server rings to the image tags", () => {
  const job = promote.jobs["image-tags"];

  it("only after the promotion, only for the server channel's stable or preview ring at 100%", () => {
    expect(job.needs).toBe("promote");
    expect(job.if).toBe("inputs.channel == 'server' && inputs.percent == 100 && inputs.ring != 'internal'");
    expect(job["continue-on-error"]).toBe(true);
    expect(job.permissions).toEqual({ actions: "write" });
    expect(job.steps.at(-1).run).toContain("gh workflow run release-image-tags.yml");
    expect(job.steps.at(-1).run).toContain("--ref main");
    expect(job.steps.at(-1).run).toContain('-f promotion="$GITHUB_RUN_ID"');
  });
});
