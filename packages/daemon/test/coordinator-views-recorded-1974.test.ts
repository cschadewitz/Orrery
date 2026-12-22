/**
 * The recorded real-model run of a coordinator-designed view (#1974), checked against this build:
 * kept with the agent-ui fixtures of #1975 at `fixtures/agent-ui-v1/recorded/coordinator-views-1974.json`
 * once a run of `memory-live-acceptance.yml` (`live_case: coordinator-views`) has made one and it
 * was committed. Deterministic and offline: every spec in it still validates against the current
 * catalog, and every `proposed` still parses as `CoordinatorProposedViewSchema` and is what the
 * daemon reads from that call today. Until a recording is committed the check of the file is
 * skipped, saying so; the checker itself is exercised either way.
 */
import { existsSync, readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";
import { COORDINATOR_PROPOSED_VIEW_KEY, UI_EXAMPLE_SPEC } from "@orrery/protocol";
import { readProposal } from "../src/coordinator/views.js";
import {
  RECORDING_FILE,
  RECORDING_FIXTURE,
  proposalArgs,
  readCovered,
  recordingProblems,
  recordingSpecVersion,
  type CoordinatorViewsRecording,
} from "./coordinator-views-recording.js";

const PRESENT = existsSync(RECORDING_FILE);
const MANIFEST = new URL("../../protocol/fixtures/agent-ui-v1/manifest.json", import.meta.url);

describe("the recorded real-model run of a coordinator-designed view (#1974)", () => {
  // Absent, the check is skipped and its name says why and how to make one.
  it.skipIf(!PRESENT)(
    PRESENT
      ? "still validates against the current catalog and CoordinatorProposedViewSchema"
      : `skipped: no recording at packages/protocol/fixtures/agent-ui-v1/${RECORDING_FIXTURE} yet (dispatch memory-live-acceptance.yml on main with live_case coordinator-views, then commit its artifact there and list it in the manifest's recorded)`,
    () => {
      const recording = JSON.parse(readFileSync(RECORDING_FILE, "utf8")) as unknown;
      expect(recordingProblems(recording)).toEqual([]);
      const manifest = JSON.parse(readFileSync(MANIFEST, "utf8")) as { recorded?: { file: string }[] };
      expect(manifest.recorded?.map((entry) => entry.file)).toContain(RECORDING_FIXTURE);
    },
  );

  describe("the checker", () => {
    const spec = UI_EXAMPLE_SPEC as unknown as Record<string, unknown>;
    const viewId = "view_01HZZZZZZZZZZZZZZZZZZZZZZZ";
    const cardArgs = { spec };
    const read = readProposal(cardArgs);
    if (!read.ok) throw new Error("UI_EXAMPLE_SPEC no longer validates");
    const revised = proposalArgs({
      viewId,
      expectedRevision: 1,
      spec: { ...spec, title: "Active work, newest first" },
      note: "Newest runs first.",
      addresses: ["fb_01HZZZZZZZZZZZZZZZZZZZZZZZ"],
    });
    // Built in memory to exercise the checker only; never written as a recording.
    const passing = (): CoordinatorViewsRecording => ({
      issue: 1974,
      format: 1,
      recordedAt: "2026-12-22T00:00:00.000Z",
      model: "scripted",
      specVersion: recordingSpecVersion(),
      person: {
        ask: "show me a dashboard of active work",
        comment: { nodeId: "active-table", text: "x" },
        revise: "y",
      },
      turns: [{ outcome: "waiting" }, { outcome: "completed" }],
      toolCalls: [
        { turn: 0, tool: "propose_ui_view", outcome: "pending", covered: false },
        { turn: 1, tool: "propose_ui_view", outcome: "ok", covered: true },
      ],
      proposals: [
        { via: "card", revision: 1, args: proposalArgs(cardArgs), proposed: read.proposed },
        { via: "covered", revision: 2, args: revised, proposed: readCovered(revised) },
      ],
      outcome: { cards: 1, views: 1, latestRevision: 2, addressed: true, passed: true },
    });

    it("accepts a run that passed and still reads as recorded", () => {
      expect(recordingProblems(passing())).toEqual([]);
    });

    it("drops the daemon's reading from the agent's arguments", () => {
      expect(proposalArgs({ spec, [COORDINATOR_PROPOSED_VIEW_KEY]: read.proposed })).toEqual({ spec });
    });

    it("finds a spec the catalog no longer accepts", () => {
      const r = passing();
      r.proposals[0]!.args.spec = { ...spec, root: { id: "root", kind: "chart" } };
      expect(recordingProblems(r).join("\n")).toMatch(/proposals\[0\]\.args\.spec no longer validates: .*unknown-kind/);
    });

    it("finds a `proposed` the schema no longer parses, or that the daemon no longer reads from the call", () => {
      const r = passing();
      r.proposals[0]!.proposed = { ...read.proposed, extra: true };
      expect(recordingProblems(r).join("\n")).toMatch(/proposals\[0\]\.proposed no longer parses/);
      const s = passing();
      s.proposals[0]!.proposed = { ...read.proposed, components: read.proposed.components + 1 };
      expect(recordingProblems(s).join("\n")).toMatch(/proposals\[0\]\.proposed is not what the daemon reads/);
    });

    it("finds a run that did not pass, asked twice, or never addressed the comment", () => {
      const r = passing();
      r.outcome.passed = false;
      r.proposals[1]!.via = "card";
      expect(recordingProblems(r)).toEqual(
        expect.arrayContaining([
          "the recorded run did not pass",
          "expected exactly one card, found 2",
          "no covered revision 2 that addresses a comment",
        ]),
      );
    });

    it("refuses a file that is not a recording", () => {
      expect(recordingProblems({ issue: 1974 })).not.toEqual([]);
    });
  });
});
