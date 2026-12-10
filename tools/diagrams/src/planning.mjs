// docs/PLANNING.md, opening diagram: what feeds the plan, what the plan holds, and how the
// scheduler and the dispatcher read it. Relationship names are the record fields in
// packages/core/src/model/plan.ts; plan-await runs inside each item's ai-sdlc run.
import { textWidth } from "../lib.mjs";

export default {
  name: "planning-overview",
  width: 960,
  height: 640,
  title: "The planning layer",
  desc:
    "Requests are decomposed by an agent into the plan, and people add to it with orrery plan depend, decide and risk; " +
    "artifacts (spec.md risks and dependencies, decision matrices, risk registers) also update it. The plan (key: default) holds " +
    "dependencies from a work item to another work item, a decision or something external; risks that affect work items and are " +
    "mitigated by others; decisions that block work items; and a journal of every change. The scheduler reads the plan and sorts items " +
    "into ready, waiting (with the reason), held (for a risk) and cannot run. custom:plan-dispatch starts one ai-sdlc run per item, " +
    "and custom:plan-await inside that run holds its build phase until its dependencies are met.",
  draw(k) {
    const out = [];
    const chipW = (s) => Math.ceil(textWidth(s, 13, "mono")) + 20;

    // Sources
    const src = [
      { x: 40, w: 200, title: "Request A", via: "decompose (agent)" },
      { x: 280, w: 200, title: "Request B", via: "decompose (agent)" },
      { x: 520, w: 200, title: [{ text: "orrery plan …", font: "mono", weight: 500 }], via: "depend · decide · risk" },
    ];
    for (const s of src) {
      const cx = s.x + s.w / 2;
      out.push(
        k.edge([
          [cx, 68],
          [cx, 156],
        ]),
      );
      out.push(k.edgeLabel(cx, 117, s.via, { ground: "surface-canvas" }));
      out.push(
        k.node({
          x: s.x,
          y: 20,
          w: s.w,
          h: 48,
          lines: [
            typeof s.title === "string" ? { text: s.title, size: 14, weight: 500 } : { parts: s.title, size: 14 },
          ],
        }),
      );
    }
    // Artifacts that update the plan
    const art = { x: 760, y: 20, w: 176, h: 96 };
    out.push(
      k.edge([
        [art.x + art.w / 2, art.y + art.h],
        [art.x + art.w / 2, 156],
      ]),
    );
    out.push(k.edgeLabel(art.x + art.w / 2, 141, "artifacts", { ground: "surface-canvas" }));
    out.push(
      k.node({
        x: art.x,
        y: art.y,
        w: art.w,
        h: art.h,
        align: "start",
        padX: 14,
        lines: [
          {
            parts: [
              { text: "spec.md", font: "mono" },
              { text: " risks:,", font: "mono" },
            ],
            size: 13,
          },
          { parts: [{ text: "dependencies:", font: "mono" }], size: 13 },
          { parts: [{ text: "decision-matrix", font: "mono" }], size: 13 },
          { parts: [{ text: "risk-register", font: "mono" }], size: 13 },
        ],
        gap: 6,
      }),
    );

    // The plan
    const P = { x: 24, y: 156, w: 912, h: 236 };
    out.push(k.group({ x: P.x, y: P.y, w: P.w, h: P.h, fill: "surface-base" }));
    out.push(
      k.runs(
        44,
        184,
        [{ text: "Plan", weight: 600, color: "ink-primary" }, { text: "   " }, { text: "key: default", font: "mono" }],
        { size: 14, color: "ink-secondary" },
      ),
    );
    // chips in a column share one width, so the rows line up
    const fixed = (x, y, s, w) => k.node({ x, y, w, h: 28, r: 4, lines: [{ text: s, font: "mono", size: 13 }] });
    const cw = chipW("Decision");
    const rel = (x, y, from, label, to) => {
      const gap = 170;
      out.push(
        k.edge([
          [x + cw, y + 14],
          [x + cw + gap, y + 14],
        ]),
      );
      out.push(k.edgeLabel(x + cw + gap / 2, y + 9, [[{ text: label, font: "mono" }]], { ground: "surface-base" }));
      out.push(fixed(x, y, from, cw), fixed(x + cw + gap, y, to, cw));
    };
    rel(48, 208, "WorkItem", "dependency", "WorkItem");
    rel(48, 256, "WorkItem", "dependency", "Decision");
    rel(48, 304, "WorkItem", "dependency", "external");
    rel(500, 208, "Risk", "affects", "WorkItem");
    rel(500, 256, "Risk", "mitigatedBy", "WorkItem");
    rel(500, 304, "Decision", "blocks", "WorkItem");
    out.push(k.rect(40, 348, 880, 1, { fill: "border-hairline" }));
    out.push(
      k.runs(
        48,
        374,
        [
          { text: "journal", font: "mono", color: "ink-primary" },
          { text: "  every change to the plan: who or what made it, and when" },
        ],
        {
          size: 13,
          color: "ink-secondary",
        },
      ),
    );

    // Scheduler
    const S = { x: 40, y: 440, w: 176, h: 48 };
    out.push(
      k.edge([
        [S.x + S.w / 2, P.y + P.h],
        [S.x + S.w / 2, S.y],
      ]),
    );
    out.push(k.edgeLabel(S.x + S.w / 2 + 10, 422, "reads", { anchor: "start", ground: "surface-canvas" }));
    out.push(k.node({ x: S.x, y: S.y, w: S.w, h: S.h, lines: [{ text: "scheduler", size: 14, weight: 500 }] }));
    const classes = [
      ["ready", "status-succeeded"],
      ["waiting (why)", "status-blocked"],
      ["held (risk)", "status-held"],
      ["cannot run", "status-cancelled"],
    ];
    let x = 264;
    out.push(
      k.edge([
        [S.x + S.w, S.y + 24],
        [x - 8, S.y + 24],
      ]),
    );
    out.push(k.text(x, 430, "sorts work items into", { size: 13, color: "ink-secondary" }));
    for (const [word, tone] of classes) {
      const w = Math.ceil(textWidth(word, 13)) + 20;
      out.push(k.rect(x, S.y + 12, w, 24, { r: 3, fill: `${tone}-bg`, stroke: tone }));
      out.push(k.text(x + w / 2, S.y + 29, word, { size: 13, weight: 500, color: tone, anchor: "middle" }));
      x += w + 10;
    }

    // Dispatch
    const D = { x: 40, y: 548, w: 176, h: 64 };
    out.push(
      k.edge([
        [S.x + S.w / 2, S.y + S.h],
        [S.x + S.w / 2, D.y],
      ]),
    );
    out.push(
      k.node({
        x: D.x,
        y: D.y,
        w: D.w,
        h: D.h,
        lines: [
          { text: "custom:plan-dispatch", font: "mono", size: 13, weight: 500 },
          { text: "in schedule order", size: 13 },
        ],
      }),
    );
    const R = { x: 264, y: 532, w: 456, h: 92 };
    out.push(
      k.edge([
        [D.x + D.w, D.y + 32],
        [R.x, D.y + 32],
      ]),
    );
    out.push(k.group({ x: R.x, y: R.y, w: R.w, h: R.h, fill: "surface-base" }));
    out.push(
      k.runs(
        R.x + 14,
        R.y + 22,
        [{ text: "ai-sdlc", font: "mono", weight: 500, color: "ink-primary" }, { text: " run, one per work item" }],
        { size: 13, color: "ink-secondary" },
      ),
    );
    out.push(
      k.node({
        x: R.x + 14,
        y: R.y + 36,
        w: 196,
        h: 40,
        lines: [{ text: "custom:plan-await", font: "mono", size: 13, weight: 500 }],
      }),
    );
    out.push(k.text(R.x + 226, R.y + 61, "holds the build phase until its", { size: 13, color: "ink-secondary" }));
    out.push(k.text(R.x + 226, R.y + 79, "build-phase dependencies are met", { size: 13, color: "ink-secondary" }));
    return out.join("\n");
  },
};
