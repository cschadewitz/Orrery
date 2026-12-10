// docs/design/10-information-architecture.md, "The window": the app window's regions, drawn
// to scale for a 1440px-wide window (sidebar 228px, docked panel 420px).

const S = 760 / 1440; // drawing scale

export default {
  name: "app-window",
  width: 960,
  height: 470,
  title: "The Orrery app window",
  desc:
    "The window has a full-width title bar (Orrery, the waiting count, Check for updates, Commands with its key cap), " +
    "then three columns: a 228px sidebar (Attention, Runs, Plan, Workflows, Agents, Settings), the primary pane under an object " +
    "header that shows the Request, Work item, Run, Step breadcrumb, and a 420px docked panel for artifacts. A full-width status bar " +
    "at the bottom shows the connection, Connect to a daemon, and the daemon's version.",
  draw(k) {
    const out = [];
    const X = 48;
    const Y = 56;
    const W = 760;
    const side = Math.round(228 * S);
    const panel = Math.round(420 * S);
    const TB = 40;
    const SB = 30;
    const H = 380;
    const bodyY = Y + TB;
    const bodyB = Y + H - SB;
    const primX = X + side;
    const panelX = X + W - panel;
    const muted = { size: 13, color: "ink-tertiary", italic: true };

    // dimension marks above the window
    const dim = (x0, x1, label) => {
      out.push(k.rect(x0, 36, x1 - x0, 1, { fill: "border-control" }));
      out.push(
        k.rect(x0, 31, 1, 11, { fill: "border-control" }),
        k.rect(x1 - 1, 31, 1, 11, { fill: "border-control" }),
      );
      out.push(k.edgeLabel((x0 + x1) / 2, 41, label, { ground: "surface-canvas" }));
    };
    dim(X, primX, "228px");
    dim(primX, panelX, "the rest");
    dim(panelX, X + W, "420px");

    // window frame and panes
    out.push(k.rect(X, Y, W, H, { r: k.r("radius-md"), fill: "surface-canvas", stroke: "border-control" }));
    out.push(k.rect(primX, bodyY, panelX - primX, bodyB - bodyY, { fill: "surface-base" }));
    out.push(k.rect(panelX, bodyY, X + W - panelX, bodyB - bodyY, { fill: "surface-base" }));
    const hair = (x, y, w, h) => out.push(k.rect(x, y, w, h, { fill: "border-control" }));
    hair(X, bodyY, W, 1);
    hair(X, bodyB, W, 1);
    hair(primX, bodyY, 1, bodyB - bodyY);
    hair(panelX, bodyY, 1, bodyB - bodyY);
    const headB = bodyY + 56;
    hair(primX, headB, panelX - primX, 1);

    // title bar
    const ty = Y + 25;
    out.push(k.text(X + 16, ty, "Orrery", { size: 14, weight: 600 }));
    out.push(k.rect(X + 76, Y + 9, 92, 22, { r: 3, fill: "status-waiting-bg", stroke: "status-waiting" }));
    out.push(
      k.text(X + 122, ty - 1, "◆ 2 waiting", { size: 13, weight: 500, color: "status-waiting", anchor: "middle" }),
    );
    out.push(k.rect(X + W - 284, Y + 8, 136, 24, { r: 4, fill: "surface-raised", stroke: "border-control" }));
    out.push(k.text(X + W - 216, ty - 1, "Check for updates", { size: 13, anchor: "middle" }));
    out.push(k.rect(X + W - 136, Y + 8, 122, 24, { r: 4, fill: "surface-raised", stroke: "border-control" }));
    out.push(k.text(X + W - 124, ty - 1, "Commands", { size: 13 }));
    out.push(k.rect(X + W - 46, Y + 12, 24, 16, { r: 3, fill: "ink-primary" }));
    out.push(k.text(X + W - 34, ty - 2, "⌘K", { size: 11, color: "ink-inverse", anchor: "middle", weight: 500 }));

    // sidebar
    ["Attention", "Runs", "Plan", "Workflows", "Agents", "Settings"].forEach((s, i) => {
      const yy = bodyY + 16 + i * 30;
      if (i === 0) out.push(k.rect(X + 8, yy, side - 16, 26, { r: 4, fill: "accent-subtle" }));
      out.push(
        k.text(X + 18, yy + 18, s, {
          size: 13,
          color: i === 0 ? "ink-primary" : "ink-secondary",
          weight: i === 0 ? 500 : 400,
        }),
      );
    });
    out.push(k.text(X + side / 2, bodyB - 16, "sidebar", { ...muted, anchor: "middle" }));

    // object header
    out.push(k.text(primX + 16, bodyY + 22, "object header", muted));
    out.push(
      k.runs(
        primX + 16,
        bodyY + 44,
        [
          { text: "Request" },
          { text: "  ▸  ", color: "ink-tertiary" },
          { text: "Work item" },
          { text: "  ▸  ", color: "ink-tertiary" },
          { text: "Run" },
          { text: "  ▸  ", color: "ink-tertiary" },
          { text: "Step", weight: 600 },
        ],
        { size: 14 },
      ),
    );
    out.push(
      k.text((primX + panelX) / 2, (headB + bodyB) / 2 + 5, "primary pane", { ...muted, size: 14, anchor: "middle" }),
    );
    out.push(
      k.text((panelX + X + W) / 2, (bodyY + bodyB) / 2 - 4, "docked panel", { ...muted, size: 14, anchor: "middle" }),
    );
    out.push(k.text((panelX + X + W) / 2, (bodyY + bodyB) / 2 + 16, "artifacts", { ...muted, anchor: "middle" }));

    // status bar
    const sy = bodyB + 20;
    out.push(
      k.runs(
        X + 16,
        sy,
        [
          { text: "●", color: "status-succeeded" },
          { text: " connected" },
          { text: "  ·  ", color: "ink-tertiary" },
          { text: "Connect to a daemon…", color: "accent" },
        ],
        { size: 13 },
      ),
    );
    out.push(
      k.text(X + W - 16, sy, "orrery-daemon 0.9.4", { size: 13, font: "mono", color: "ink-secondary", anchor: "end" }),
    );

    // callouts to the right
    const callout = (y, label) => {
      out.push(k.rect(X + W + 6, y, 18, 1, { fill: "border-control" }));
      out.push(k.text(X + W + 30, y + 5, label, { size: 13, color: "ink-secondary" }));
    };
    callout(Y + TB / 2, "title bar");
    callout(bodyB + SB / 2, "status bar");
    return out.join("\n");
  },
};
