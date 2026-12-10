// docs/performance/memory-benchmark/CREDENTIALS.md, "The shape": the three accounts of a
// benchmark job, what runs in each, and the only links between them.

export default {
  name: "memory-benchmark-shape",
  width: 960,
  height: 584,
  title: "The memory benchmark's accounts and links",
  desc:
    "Three layers. Top: the workflow's account in the runner's own namespaces runs one proxy per provider, anthropic with key A " +
    "and openai with key B, and only they reach the two providers' hosts. Middle: the workflow's account, joined to the sandbox's " +
    "network and to nothing else of it, runs the harness (scripted person, graders, report) and the gateway (routes, metering, the " +
    "leak view); it reaches the proxies only through socket files only the workflow's account can open. Bottom: the sandbox, with " +
    "its own network, process and mount namespaces and no privileges, runs the Orrery daemon and agents as orrery-bench and the work " +
    "run to be graded as orrery-work; it reaches the middle layer only over the sandbox's loopback.",
  draw(k) {
    const out = [];
    const L = { x: 24, w: 688 };
    const layer = (y, h, title, sub) => {
      out.push(k.group({ x: L.x, y, w: L.w, h, fill: "surface-base" }));
      out.push(k.text(L.x + 16, y + 24, title, { size: 14, weight: 600 }));
      if (sub) out.push(k.text(L.x + 16, y + 43, sub, { size: 13, color: "ink-secondary" }));
    };
    const box = (x, y, w, h, parts, sub) =>
      k.node({ x, y, w, h, lines: [{ parts, size: 14 }, ...(sub ? [{ text: sub, size: 13 }] : [])] });
    const m = (t) => ({ text: t, font: "mono", weight: 500 });

    const col1 = { x: 48, w: 304 };
    const col2 = { x: 384, w: 304 };

    // layer 1: proxies
    const y1 = 20;
    layer(y1, 132, "The workflow's account", "in the runner's own namespaces");
    out.push(box(col1.x, y1 + 60, col1.w, 56, [{ text: "proxy: " }, m("anthropic")], "holds key A only"));
    out.push(box(col2.x, y1 + 60, col2.w, 56, [{ text: "proxy: " }, m("openai")], "holds key B only"));
    // to the providers
    const P = { x: 776, y: y1 + 44, w: 160, h: 88 };
    out.push(
      k.edge([
        [L.x + L.w, P.y + P.h / 2],
        [P.x, P.y + P.h / 2],
      ]),
    );
    out.push(
      k.node({
        x: P.x,
        y: P.y,
        w: P.w,
        h: P.h,
        tone: "quiet",
        lines: [
          { text: "the two", size: 14 },
          { text: "providers' hosts", size: 14, color: "ink-primary" },
        ],
        gap: 4,
      }),
    );

    // layer 2: harness and gateway
    const y2 = 228;
    layer(y2, 132, "The workflow's account, joined to the sandbox's network", "and to nothing else of it");
    out.push(box(col1.x, y2 + 60, col1.w, 56, [m("harness")], "scripted person, graders, report"));
    out.push(box(col2.x, y2 + 60, col2.w, 56, [m("gateway")], "routes, metering, the leak view"));
    for (const c of [col1, col2])
      out.push(
        k.edge([
          [c.x + c.w / 2, y2],
          [c.x + c.w / 2, y1 + 132],
        ]),
      );
    out.push(k.edgeLabel(L.x + L.w / 2, y1 + 132 + 43, "socket files only the workflow's account can open"));

    // layer 3: the sandbox
    const y3 = 436;
    layer(y3, 128, "The sandbox", "its own network, process and mount namespaces; no privileges");
    out.push(box(col1.x, y3 + 56, col1.w, 56, [m("orrery-bench")], "the Orrery daemon and its agents"));
    out.push(box(col2.x, y3 + 56, col2.w, 56, [m("orrery-work")], "the work, run to be graded"));
    out.push(
      k.edge([
        [L.x + L.w / 2, y3],
        [L.x + L.w / 2, y2 + 132],
      ]),
    );
    out.push(k.edgeLabel(L.x + L.w / 2 + 12, y2 + 132 + 43, "the sandbox's loopback", { anchor: "start" }));
    return out.join("\n");
  },
};
