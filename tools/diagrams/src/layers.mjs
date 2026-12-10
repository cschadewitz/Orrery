// docs/ARCHITECTURE.md, "Layers": the workspace packages and the direct imports between
// them, as declared in each packages/*/package.json and used in its source. Imports a
// package reaches through another one are not drawn twice (a transitive reduction), so
// every arrow on the page is one that matters for the layering.

const W = 960;
const BOX_W = 192;
const BOX_H = 72;
const COL = (i) => 24 + i * 240; // left edge of column i
const ROW = (i) => 24 + i * 124; // top edge of row i

export default {
  name: "architecture-layers",
  width: W,
  height: 540,
  title: "Orrery package layers",
  desc:
    "The workspace packages and their direct dependencies. cli depends on daemon and integrations; app on protocol and design; " +
    "daemon on engine and protocol; integrations on engine; engine on agents and store; store on protocol; agents and protocol on core. " +
    "core and design depend on nothing. Every arrow points right or down.",
  draw(k) {
    const pkg = (col, row, name, subs, o = {}) => ({
      x: COL(col),
      y: ROW(row),
      w: o.w ?? BOX_W,
      h: o.h ?? BOX_H,
      lines: [
        { text: name, font: "mono", size: 15, weight: 500 },
        ...subs.map((s) => (typeof s === "string" ? { text: s, size: 13 } : { size: 13, ...s })),
      ],
    });
    const nodes = {
      cli: pkg(0, 0, "cli", ["the orrery command"]),
      daemon: pkg(1, 0, "daemon", ["serves the protocol", { text: "orrery serve", font: "mono" }]),
      app: pkg(2, 0, "app", ["Electron desktop app"]),
      design: pkg(3, 0, "design", ["tokens, CSS components,", "status maps"]),
      integrations: pkg(0, 1, "integrations", [
        { text: "acp-facade, kepler,", font: "mono" },
        { text: "t3code", font: "mono" },
      ]),
      engine: pkg(1, 1, "engine", ["orchestrator,", "plan service"]),
      agents: pkg(0, 2, "agents", ["hosts: ACP, SSH, local;", "permission policies"]),
      store: pkg(1, 2, "store", ["events, artifacts, docs,", "plans, claims, journal"]),
      protocol: pkg(2, 2, "protocol", ["wire contract: Zod", "schemas, read models"]),
      core: pkg(
        0,
        3,
        "core",
        ["model, events, planning algorithms, expressions, templates · no I/O beyond reading files"],
        {
          w: COL(3) + BOX_W - COL(0),
          h: 64,
        },
      ),
    };
    const b = (n) => nodes[n];
    const right = (n) => b(n).x + b(n).w;
    const bottom = (n) => b(n).y + b(n).h;
    const cx = (n) => b(n).x + b(n).w / 2;
    const cy = (n) => b(n).y + b(n).h / 2;
    const gapBelow = (row) => ROW(row) + BOX_H + (124 - BOX_H) / 2;

    const edges = [
      // across a row: left to right
      [
        [right("cli"), cy("cli")],
        [b("daemon").x, cy("daemon")],
      ],
      [
        [right("app"), cy("app")],
        [b("design").x, cy("design")],
      ],
      [
        [right("integrations"), cy("integrations")],
        [b("engine").x, cy("engine")],
      ],
      [
        [right("store"), cy("store")],
        [b("protocol").x, cy("protocol")],
      ],
      // straight down
      [
        [cx("cli"), bottom("cli")],
        [cx("cli"), b("integrations").y],
      ],
      [
        [cx("daemon"), bottom("daemon")],
        [cx("daemon"), b("engine").y],
      ],
      [
        [cx("engine") + 24, bottom("engine")],
        [cx("engine") + 24, b("store").y],
      ],
      [
        [cx("app") + 32, bottom("app")],
        [cx("app") + 32, b("protocol").y],
      ],
      [
        [cx("agents"), bottom("agents")],
        [cx("agents"), b("core").y],
      ],
      [
        [cx("protocol"), bottom("protocol")],
        [cx("protocol"), b("core").y],
      ],
      // elbows
      [
        [cx("daemon") + 56, bottom("daemon")],
        [cx("daemon") + 56, gapBelow(0)],
        [cx("app") - 40, gapBelow(0)],
        [cx("app") - 40, b("protocol").y],
      ],
      [
        [cx("engine") - 40, bottom("engine")],
        [cx("engine") - 40, gapBelow(1)],
        [cx("agents"), gapBelow(1)],
        [cx("agents"), b("agents").y],
      ],
    ];

    const out = [];
    for (const e of edges) out.push(k.edge(e));
    for (const n of Object.values(nodes)) out.push(k.node(n));
    const note = (y, parts) => k.runs(24, y, parts, { size: 13, color: "ink-secondary" });
    const m = (text) => ({ text, font: "mono" });
    out.push(
      note(492, [
        { text: "Each arrow is a direct dependency. One that is also reachable along other arrows is left out: " },
        m("cli"),
        { text: " also imports" },
      ]),
      note(512, [
        m("engine"),
        { text: ", " },
        m("store"),
        { text: ", " },
        m("agents"),
        { text: ", " },
        m("protocol"),
        { text: " and " },
        m("core"),
        { text: ", for example. Lint holds " },
        m("app"),
        { text: " to " },
        m("protocol"),
        { text: " and " },
        m("design"),
        { text: "." },
      ]),
    );
    return out.join("\n");
  },
};
