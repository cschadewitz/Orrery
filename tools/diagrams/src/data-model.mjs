// docs/DATA-MODEL.md: the entities in packages/core/src/model/ and how many of each hang off
// the other. The plan's records sit inside the Plan; the run records are outside it, joined
// to a WorkItem by its runId.

export default {
  name: "data-model",
  width: 960,
  height: 548,
  title: "Orrery data model",
  desc:
    "A Plan holds many Requests, Dependencies, Risks, Decisions and PlanEvents. A Request has many WorkItems. " +
    "A Dependency runs from a work item to another item (optionally at a stage), a decision or something external; " +
    "a Risk affects work items and is mitigated by others; a Decision blocks work items; PlanEvents are the plan's journal. " +
    "A WorkItem has at most one Run. A Run has many StepRuns and many OrreryEvents, which are the source of truth for runs. " +
    "A StepRun has many Artifacts and many child Runs (loop, parallel, subworkflow, dispatch).",
  draw(k) {
    const out = [];
    const ent = (x, y, w, h, name, subs, o = {}) =>
      k.node({
        x,
        y,
        w,
        h,
        tone: o.tone,
        valign: o.valign,
        lines: [
          { text: name, font: "mono", size: o.size ?? 15, weight: 500 },
          ...subs.map((t) => ({ text: t, size: 13 })),
        ],
      });
    // cardinality mark beside an edge end
    const card = (x, y, t, anchor = "middle") =>
      k.text(x, y, t, { size: 13, weight: 600, color: "ink-secondary", anchor, font: "mono" });
    const line = (pts, o = {}) => k.edge(pts, { arrow: false, ...o });

    // Plan
    out.push(k.group({ x: 16, y: 16, w: 584, h: 500, fill: "surface-base" }));
    out.push(k.runs(36, 46, [{ text: "Plan", font: "mono", weight: 600 }], { size: 16 }));
    out.push(k.text(36, 70, "Holds many of everything inside", { size: 13, color: "ink-secondary" }));
    out.push(k.text(36, 88, "this box (1 → *).", { size: 13, color: "ink-secondary" }));

    const L = { x: 40, w: 196 };
    const R = { x: 412, w: 168 };
    const rows = [184, 264, 344, 424];

    // Request -> WorkItem
    out.push(
      line([
        [R.x + R.w / 2, 120],
        [R.x + R.w / 2, 184],
      ]),
    );
    out.push(card(R.x + R.w / 2 + 10, 138, "1", "start"), card(R.x + R.w / 2 + 10, 178, "*", "start"));
    out.push(ent(R.x, 64, R.w, 56, "Request", ["the large ask"]));

    // Dependency, Risk, Decision -> WorkItem
    const rel = [
      { y: rows[0], label: [{ text: "from", font: "mono" }, { text: " · " }, { text: "to", font: "mono" }] },
      {
        y: rows[1],
        label: [{ text: "affects", font: "mono" }, { text: " · " }, { text: "mitigatedBy", font: "mono" }],
      },
      { y: rows[2], label: [{ text: "blocks", font: "mono" }] },
    ];
    for (const r of rel) {
      out.push(
        line([
          [L.x + L.w, r.y + 28],
          [R.x, r.y + 28],
        ]),
      );
      out.push(k.edgeLabel((L.x + L.w + R.x) / 2, r.y + 22, [r.label], { ground: "surface-base" }));
    }
    out.push(ent(L.x, rows[0], L.w, 56, "Dependency", ["on item@stage, decision", "or external"]));
    out.push(ent(L.x, rows[1], L.w, 56, "Risk", ["likelihood × impact"]));
    out.push(ent(L.x, rows[2], L.w, 56, "Decision", ["a weighted decision matrix"]));
    out.push(ent(L.x, rows[3], L.w, 56, "PlanEvent", ["journal: the plan's audit trail"]));
    out.push(ent(R.x, rows[0], R.w, 216, "WorkItem", ["one deliverable slice"], { valign: "top" }));

    // Runs, outside the plan
    const run = { x: 652, w: 132 };
    const side = { x: 832, w: 112 };
    out.push(
      line([
        [R.x + R.w, rows[0] + 28],
        [run.x, rows[0] + 28],
      ]),
    );
    out.push(card(R.x + R.w + 8, rows[0] + 20, "1", "start"), card(run.x - 8, rows[0] + 20, "0..1", "end"));
    out.push(
      k.edgeLabel((600 + run.x) / 2, rows[0] + 52, [[{ text: "runId", font: "mono" }]], { ground: "surface-canvas" }),
    );

    out.push(
      line([
        [run.x + run.w / 2, rows[0] + 56],
        [run.x + run.w / 2, rows[1] + 40],
      ]),
    );
    out.push(
      card(run.x + run.w / 2 + 10, rows[0] + 74, "1", "start"),
      card(run.x + run.w / 2 + 10, rows[1] + 34, "*", "start"),
    );
    out.push(
      line([
        [run.x + run.w / 2, rows[1] + 96],
        [run.x + run.w / 2, rows[3]],
      ]),
    );
    out.push(
      card(run.x + run.w / 2 + 10, rows[1] + 114, "1", "start"),
      card(run.x + run.w / 2 + 10, rows[3] - 6, "*", "start"),
    );
    out.push(
      line([
        [run.x + run.w, rows[0] + 28],
        [side.x, rows[0] + 28],
      ]),
    );
    out.push(card(run.x + run.w + 6, rows[0] + 20, "1", "start"), card(side.x - 6, rows[0] + 20, "*", "end"));
    out.push(
      line([
        [run.x + run.w, rows[1] + 68],
        [side.x, rows[1] + 68],
      ]),
    );
    out.push(card(run.x + run.w + 6, rows[1] + 60, "1", "start"), card(side.x - 6, rows[1] + 60, "*", "end"));

    out.push(ent(run.x, rows[0], run.w, 56, "Run", ["a workflow run"]));
    out.push(ent(run.x, rows[1] + 40, run.w, 56, "StepRun", ["a node's attempt"]));
    out.push(ent(run.x, rows[3], run.w, 56, "Artifact", ["a step's output"]));
    out.push(ent(side.x, rows[0] - 8, side.w, 72, "OrreryEvent", ["source of truth", "for runs"], { size: 14 }));
    out.push(
      ent(side.x, rows[1] + 14, side.w, 108, "Run", ["child run:", "loop, parallel,", "subworkflow,", "dispatch"], {
        tone: "quiet",
        size: 14,
      }),
    );

    out.push(
      k.runs(
        652,
        516,
        [
          { text: "1", font: "mono", weight: 600 },
          { text: " one   " },
          { text: "0..1", font: "mono", weight: 600 },
          { text: " zero or one   " },
          { text: "*", font: "mono", weight: 600 },
          { text: " many" },
        ],
        { size: 13, color: "ink-secondary" },
      ),
    );
    return out.join("\n");
  },
};
