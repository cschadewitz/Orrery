// docs/preparation/private-mcp-access/handoff.md, "Dependency graph and parallel work":
// the issues whose acceptance waits on others. An arrow runs from the prerequisite to the
// issue that needs it.

export default {
  name: "private-mcp-dependencies",
  width: 960,
  height: 600,
  title: "Private MCP access: acceptance dependencies",
  desc:
    "#327, the integrated MCP surface, needs #328 authority, #329 Request admission, #331 durable retries, #330 typed inputs, " +
    "#332 safe generations and #237 live gates. #331 itself needs #328 and #329. #392, the operational bridge, needs #391, a positive " +
    "capability decision. #393, the actual-Cal ORCA proof, needs #327, #391 and #392. The graph has no cycles.",
  draw(k) {
    const out = [];
    const H = 48;
    const issue = (x, y, w, num, label, o = {}) => {
      out.push(
        k.node({
          x,
          y,
          w,
          h: o.h ?? H,
          tone: o.tone,
          lines: [
            { text: `#${num}`, font: "mono", size: 13, weight: 500, color: "ink-secondary" },
            ...label.map((t) => ({ text: t, size: 14, color: "ink-primary" })),
          ],
          gap: 3,
        }),
      );
    };
    const L0 = 24;
    const L1 = 300;
    const L2 = 568;
    const L3 = 788;
    const BUS = 536;
    const FORK = 272;

    // edges first, nodes on top
    const e = (pts, o) => out.push(k.edge(pts, o));
    const rows = { 328: 24, 329: 104, 330: 184, 332: 264, 237: 344 };
    const c = (r) => rows[r] + H / 2;
    const n327 = { y: 172, h: 64 };
    const n331 = { y: 64 };
    // into the bus for #327
    for (const r of ["328", "329", "330", "332", "237"])
      e(
        [
          [L0 + 220, c(r)],
          [BUS, c(r)],
        ],
        { arrow: false },
      );
    e(
      [
        [L1 + 200, n331.y + H / 2],
        [BUS, n331.y + H / 2],
      ],
      { arrow: false },
    );
    e(
      [
        [BUS, c("328")],
        [BUS, c("237")],
      ],
      { arrow: false, radius: 0 },
    );
    e([
      [BUS, n327.y + n327.h / 2],
      [L2, n327.y + n327.h / 2],
    ]);
    // #328 and #329 into #331
    e([
      [FORK, c("328")],
      [FORK, n331.y + 16],
      [L1, n331.y + 16],
    ]);
    e([
      [FORK, c("329")],
      [FORK, n331.y + 32],
      [L1, n331.y + 32],
    ]);
    for (const r of ["328", "329", "330", "332", "237"])
      out.push(`<circle cx="${BUS}" cy="${c(r)}" r="2.5" fill="${k.c("graph-edge")}"/>`);
    out.push(`<circle cx="${BUS}" cy="${n331.y + H / 2}" r="2.5" fill="${k.c("graph-edge")}"/>`);
    out.push(`<circle cx="${FORK}" cy="${c("328")}" r="2.5" fill="${k.c("graph-edge")}"/>`);
    out.push(`<circle cx="${FORK}" cy="${c("329")}" r="2.5" fill="${k.c("graph-edge")}"/>`);

    // the bridge
    const yb = 448;
    const n393 = { y: yb - 8, h: 64 };
    e([
      [L0 + 220, yb + H / 2],
      [L1, yb + H / 2],
    ]);
    e([
      [L1 + 200, yb + H / 2],
      [L3, yb + H / 2],
    ]);
    e([
      [FORK, yb + H / 2],
      [FORK, yb + H + 36],
      [L3 + 74, yb + H + 36],
      [L3 + 74, n393.y + n393.h],
    ]);
    out.push(`<circle cx="${FORK}" cy="${yb + H / 2}" r="2.5" fill="${k.c("graph-edge")}"/>`);
    e([
      [L2 + 200, n327.y + n327.h / 2],
      [L3 + 74, n327.y + n327.h / 2],
      [L3 + 74, n393.y],
    ]);

    issue(L0, rows[328], 220, 328, ["authority"]);
    issue(L0, rows[329], 220, 329, ["Request admission"]);
    issue(L0, rows[330], 220, 330, ["typed inputs"]);
    issue(L0, rows[332], 220, 332, ["safe generations"]);
    issue(L0, rows[237], 220, 237, ["live gates"]);
    issue(L1, n331.y, 200, 331, ["durable retries"]);
    issue(L2, n327.y, 200, 327, ["integrated", "MCP surface"], { h: n327.h, tone: "strong" });
    issue(L0, yb, 220, 391, ["positive capability decision"]);
    issue(L1, yb, 200, 392, ["operational bridge"]);
    issue(L3, n393.y, 148, 393, ["actual-Cal", "ORCA proof"], { h: n393.h, tone: "strong" });

    out.push(
      k.text(
        24,
        576,
        "An arrow runs from a prerequisite to the issue whose acceptance needs it. It is not a request to close issues first.",
        {
          size: 13,
          color: "ink-secondary",
        },
      ),
    );
    return out.join("\n");
  },
};
