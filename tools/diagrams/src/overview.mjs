// README.md: what Orrery does with one request. The node names are the shipped workflows'
// (workflows/program.yaml and workflows/ai-sdlc.yaml), the artifact names are the paths
// those nodes produce, and the loops are ai-sdlc's two edges back to build.
import { row, textWidth } from "../lib.mjs";

const mono = (s) => ({ key: s, width: Math.ceil(textWidth(s, 13, "mono")) + 22 });

export default {
  name: "overview",
  width: 960,
  height: 688,
  title: "How Orrery runs a request",
  desc:
    "A request (an issue, a Kepler task or an ACP prompt) enters Orrery's program workflow: decompose, register, assess-risks, " +
    "decide (once per open decision), schedule, plan-gate (auto-approved unless the plan is large, has a critical risk or cannot run), " +
    "dispatch and summarize. dispatch starts one ai-sdlc run per work item: plan (intent.md), design (spec.md), spec-gate, await-deps, " +
    "build (plan.md, implementation.md), test (test-report.md), review (review.md) and deploy (deploy-report.md). spec-gate waits " +
    "for a person only when the spec is high risk and approves itself otherwise. Failed tests and requested changes loop back to " +
    "build only while the build and review budgets last; after that the run ends at exhausted. Agent steps run on a local agent over ACP on stdio, a remote agent over ACP on ssh -T, " +
    "or, as groundwork that does not work yet, a t3code server through T3 Code threads.",
  draw(k) {
    const out = [];
    const node = (pos, y, label, o = {}) =>
      k.node({
        x: pos.x,
        y,
        w: pos.w,
        h: 40,
        tone: o.tone,
        lines: [{ text: label, font: "mono", size: 13, weight: 500 }],
      });
    const caption = (x, y, str, o = {}) =>
      k.text(x, y, str, { size: 13, anchor: "middle", color: "ink-secondary", font: o.font });

    // Request
    out.push(
      k.node({
        x: 28,
        y: 20,
        w: 280,
        h: 56,
        tone: "strong",
        lines: [
          { text: "Request", size: 15, weight: 600 },
          { text: "an issue, a Kepler task or an ACP prompt", size: 13 },
        ],
      }),
    );

    // Orrery
    out.push(
      k.group({ x: 16, y: 104, w: 928, h: 428, label: "Orrery", labelColor: "ink-primary", fill: "surface-base" }),
    );

    // Program workflow
    const pY = 176;
    out.push(k.group({ x: 28, y: 132, w: 904, h: 152, fill: "surface-canvas" }));
    out.push(
      k.runs(104, 156, [{ text: "program", font: "mono", weight: 500 }, { text: " workflow · once per request" }], {
        size: 13,
        color: "ink-secondary",
      }),
    );
    const P = row(
      ["decompose", "register", "assess-risks", "decide", "schedule", "plan-gate", "dispatch", "summarize"].map(mono),
      44,
      916,
    );
    const order = Object.keys(P);
    for (let i = 0; i < order.length - 1; i++) {
      const a = P[order[i]];
      const b = P[order[i + 1]];
      out.push(
        k.edge([
          [a.x + a.w, pY + 20],
          [b.x, pY + 20],
        ]),
      );
    }
    out.push(
      k.edge([
        [P.decompose.cx, 76],
        [P.decompose.cx, pY],
      ]),
    );
    for (const key of order) out.push(node(P[key], pY, key, { tone: key === "plan-gate" ? "gate" : undefined }));
    // decide is a loop: one body per open decision
    out.push(k.rect(P.decide.x - 4, pY - 4, P.decide.w + 8, 48, { r: 8, stroke: "border-control" }));
    out.push(caption(P.decide.cx, pY + 66, "per open decision:"));
    out.push(
      k.runs(
        P.decide.cx,
        pY + 84,
        [{ text: "matrix", font: "mono" }, { text: " → " }, { text: "resolve", font: "mono" }],
        { size: 13, anchor: "middle", color: "ink-secondary" },
      ),
    );
    out.push(caption(P["plan-gate"].cx, pY + 66, "human gate; auto-approved"));
    out.push(caption(P["plan-gate"].cx, pY + 84, "unless large, critical risk"));
    out.push(caption(P["plan-gate"].cx, pY + 102, "or something cannot run"));

    // ai-sdlc workflow
    const aTop = 312;
    const aY = 396;
    const A = row(
      ["plan", "design", "spec-gate", "await-deps", "build", "test", "review", "deploy"].map(mono),
      52,
      884,
    );
    const A0 = A.plan.cx;
    out.push(k.group({ x: 28, y: aTop, w: 904, h: 204, fill: "surface-canvas" }));
    out.push(
      k.runs(
        A0 + 18,
        aTop + 24,
        [
          { text: "ai-sdlc", font: "mono", weight: 500 },
          { text: " workflow · one run per work item, in schedule order" },
        ],
        {
          size: 13,
          color: "ink-secondary",
        },
      ),
    );
    const aOrder = Object.keys(A);
    for (let i = 0; i < aOrder.length - 1; i++) {
      const a = A[aOrder[i]];
      const b = A[aOrder[i + 1]];
      out.push(
        k.edge([
          [a.x + a.w, aY + 20],
          [b.x, aY + 20],
        ]),
      );
    }
    // dispatch -> one ai-sdlc run per item
    out.push(
      k.edge(
        [
          [P.dispatch.cx, pY + 40],
          [P.dispatch.cx, 298],
          [A.plan.cx, 298],
          [A.plan.cx, aY],
        ],
        {
          label: {
            text: "one run per ready work item",
            at: [(P.dispatch.cx + A.plan.cx) / 2, 303],
            ground: "surface-base",
          },
        },
      ),
    );
    // failed tests and requested changes both go back to build
    const loopY = aY - 26;
    out.push(
      k.edge(
        [
          [A.review.cx, aY],
          [A.review.cx, loopY],
          [A.build.cx, loopY],
          [A.build.cx, aY],
        ],
        { kind: "back" },
      ),
    );
    out.push(
      k.edge(
        [
          [A.test.cx, aY],
          [A.test.cx, loopY + 4],
        ],
        { kind: "back", arrow: false, radius: 0 },
      ),
    );
    out.push(k.edgeLabel(A.test.cx, loopY - 8, "tests failed", { ground: "surface-canvas" }));
    out.push(k.edgeLabel(A.review.cx + 8, loopY - 8, "changes requested", { ground: "surface-canvas" }));
    for (const key of aOrder) out.push(node(A[key], aY, key, { tone: key === "spec-gate" ? "gate" : undefined }));
    const art = (key, line, s) => out.push(caption(A[key].cx, aY + 60 + line * 18, s, { font: "mono" }));
    art("plan", 0, "intent.md");
    art("design", 0, "spec.md");
    art("build", 0, "plan.md");
    art("build", 1, "implementation.md");
    art("test", 0, "test-report.md");
    art("review", 0, "review.md");
    art("deploy", 1, "deploy-report.md");
    out.push(caption(A["spec-gate"].cx, aY + 60, "human review"));
    out.push(caption(A["spec-gate"].cx, aY + 78, "only if high risk"));
    out.push(caption(A["await-deps"].cx, aY + 60, "build-phase deps"));
    // the loops are bounded: past the budget the run ends at `exhausted`, not another build
    out.push(
      k.runs(
        A.plan.x,
        aY + 104,
        [
          { text: "Both loops back to build are bounded: once the build or review budget is spent, the run ends at " },
          { text: "exhausted", font: "mono" },
          { text: "." },
        ],
        { size: 13, color: "ink-secondary" },
      ),
    );

    // agents
    const agentsY = 608;
    const agents = [
      { x: 88, label: "local agent", via: "ACP over stdio", viaFont: "sans" },
      { x: 376, label: "remote agent", via: [{ text: "ACP over " }, { text: "ssh -T", font: "mono" }] },
      { x: 664, label: "t3code server", via: "T3 Code threads", quiet: true },
    ];
    for (const a of agents) {
      const cx = a.x + 112;
      out.push(
        k.edge(
          [
            [cx, 532],
            [cx, agentsY],
          ],
          { kind: a.quiet ? "untaken" : "solid" },
        ),
      );
      out.push(
        k.edgeLabel(cx + 10, 576, Array.isArray(a.via) ? [a.via] : a.via, {
          anchor: "start",
          ground: "surface-canvas",
        }),
      );
      out.push(
        k.node({
          x: a.x,
          y: agentsY,
          w: 224,
          h: a.quiet ? 60 : 48,
          tone: a.quiet ? "quiet" : undefined,
          lines: a.quiet
            ? [
                { text: a.label, size: 14, weight: 500 },
                { text: "groundwork; does not work yet", size: 13 },
              ]
            : [{ text: a.label, size: 14, weight: 500 }],
        }),
      );
    }
    return out.join("\n");
  },
};
