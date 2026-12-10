// docs/PLANNING.md, "Shipped program flow": the nodes and edges of workflows/program.yaml.
import { textWidth } from "../lib.mjs";

const w = (s) => Math.ceil(textWidth(s, 13, "mono")) + 28;

export default {
  name: "program-flow",
  width: 960,
  height: 316,
  title: "The shipped program workflow",
  desc:
    "decompose, then register, then assess-risks, then decide, which loops over each open decision running matrix then resolve; " +
    "then schedule, then plan-gate. If the plan is approved, dispatch runs it and summarize writes the summary; if it is rejected, " +
    "the run ends as rejected.",
  draw(k) {
    const out = [];
    const H = 40;
    const n = (x, y, s, o = {}) =>
      k.node({ x, y, w: o.w ?? w(s), h: H, tone: o.tone, lines: [{ text: s, font: "mono", size: 13, weight: 500 }] });
    const y1 = 56;
    const y2 = 196;
    const mid = (y) => y + H / 2;

    // row 1
    const r1 = [
      ["decompose", 24],
      ["register", 0],
      ["assess-risks", 0],
    ];
    let x = 24;
    const pos = {};
    for (const [s] of r1) {
      pos[s] = { x, w: w(s) };
      x += w(s) + 40;
    }
    for (let i = 0; i < r1.length - 1; i++) {
      const a = pos[r1[i][0]];
      const b = pos[r1[i + 1][0]];
      out.push(
        k.edge([
          [a.x + a.w, mid(y1)],
          [b.x, mid(y1)],
        ]),
      );
    }
    // decide: a forEach loop over open decisions
    const G = { x, y: 20, w: 936 - x, h: 112 };
    out.push(
      k.edge([
        [pos["assess-risks"].x + pos["assess-risks"].w, mid(y1)],
        [G.x, mid(y1)],
      ]),
    );
    out.push(k.group({ x: G.x, y: G.y, w: G.w, h: G.h, fill: "surface-base", stroke: "border-strong" }));
    out.push(
      k.runs(
        G.x + 14,
        G.y + 22,
        [{ text: "decide", font: "mono", weight: 600, color: "ink-primary" }, { text: " · once per open decision" }],
        { size: 13, color: "ink-secondary" },
      ),
    );
    const mx = G.x + 24;
    const rx = G.x + G.w - 24 - w("resolve");
    out.push(
      k.edge([
        [mx + w("matrix"), mid(y1)],
        [rx, mid(y1)],
      ]),
    );
    out.push(
      k.edge(
        [
          [rx + w("resolve") / 2, y1 + H],
          [rx + w("resolve") / 2, y1 + H + 14],
          [mx + w("matrix") / 2, y1 + H + 14],
          [mx + w("matrix") / 2, y1 + H],
        ],
        { kind: "back" },
      ),
    );
    out.push(k.edgeLabel((mx + rx + w("resolve")) / 2, y1 + H + 19, "next decision", { ground: "surface-base" }));
    out.push(n(mx, y1, "matrix"), n(rx, y1, "resolve"));

    // wrap to row 2
    const r2 = ["schedule", "plan-gate", "dispatch", "summarize"];
    x = 24;
    for (const s of r2) {
      if (s === "plan-gate") x += 48;
      pos[s] = { x, w: w(s) };
      x += w(s) + 72;
    }
    out.push(
      k.edge([
        [G.x + G.w / 2, G.y + G.h],
        [G.x + G.w / 2, 160],
        [pos.schedule.x + pos.schedule.w / 2, 160],
        [pos.schedule.x + pos.schedule.w / 2, y2],
      ]),
    );
    for (let i = 0; i < r2.length - 1; i++) {
      const a = pos[r2[i]];
      const b = pos[r2[i + 1]];
      out.push(
        k.edge(
          [
            [a.x + a.w, mid(y2)],
            [b.x, mid(y2)],
          ],
          i === 1 ? { label: { text: "approve", at: [(a.x + a.w + b.x) / 2, mid(y2) - 6] } } : {},
        ),
      );
    }
    const gate = pos["plan-gate"];
    out.push(
      k.edge(
        [
          [gate.x + gate.w / 2, y2 + H],
          [gate.x + gate.w / 2, 268],
        ],
        { label: { text: "reject", at: [gate.x + gate.w / 2 + 8, 252], anchor: "start" } },
      ),
    );
    for (const s of ["decompose", "register", "assess-risks"]) out.push(n(pos[s].x, y1, s));
    for (const s of r2) out.push(n(pos[s].x, y2, s, { tone: s === "plan-gate" ? "gate" : undefined }));
    out.push(
      k.node({
        x: gate.x + gate.w / 2 - 52,
        y: 268,
        w: 104,
        h: 32,
        tone: "quiet",
        lines: [{ text: "rejected", font: "mono", size: 13 }],
      }),
    );
    const sm = pos.summarize;
    out.push(
      k.edge([
        [sm.x + sm.w, mid(y2)],
        [sm.x + sm.w + 48, mid(y2)],
      ]),
    );
    out.push(
      k.node({
        x: sm.x + sm.w + 48,
        y: y2 + 4,
        w: 72,
        h: 32,
        tone: "quiet",
        lines: [{ text: "done", font: "mono", size: 13 }],
      }),
    );
    const dsp = pos.dispatch;
    out.push(
      k.text(dsp.x + dsp.w / 2, y2 + H + 22, "one ai-sdlc run", { size: 13, color: "ink-secondary", anchor: "middle" }),
    );
    out.push(
      k.text(dsp.x + dsp.w / 2, y2 + H + 40, "per work item", { size: 13, color: "ink-secondary", anchor: "middle" }),
    );
    out.push(
      k.text(gate.x - 16, y2 + H + 22, "auto-approves unless large,", {
        size: 13,
        color: "ink-secondary",
        anchor: "end",
      }),
    );
    out.push(
      k.text(gate.x - 16, y2 + H + 40, "critical risk or unrunnable", {
        size: 13,
        color: "ink-secondary",
        anchor: "end",
      }),
    );
    return out.join("\n");
  },
};
