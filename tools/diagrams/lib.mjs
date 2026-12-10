// Drawing kit for the documentation diagrams: a handful of SVG primitives that take colour
// and stroke values only from packages/design/tokens.json, resolved for one theme at a time.
// A diagram module calls these through the kit that build.mjs hands it, so the same source
// produces the Paper (light) and Ink (dark) files.

const SANS = "'IBM Plex Sans', -apple-system, 'Segoe UI', Helvetica, Arial, sans-serif";
const MONO = "'IBM Plex Mono', ui-monospace, SFMono-Regular, Menlo, Consolas, monospace";

/** Escape text for an SVG text node or attribute. */
export function esc(s) {
  return String(s).replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;").replace(/"/g, "&quot;");
}

/**
 * Rough advance width of a string. Generous on purpose: the files are viewed through <img>,
 * which cannot load web fonts, so the fallback face (often wider than Plex) has to fit too.
 */
export function textWidth(str, size = 14, font = "sans", weight = 400) {
  const per = font === "mono" ? 0.61 : weight >= 600 ? 0.6 : 0.57;
  return String(str).length * size * per;
}

const n = (v) => Math.round(v * 100) / 100;

/** Build the kit for one theme from the parsed tokens.json. */
export function makeKit(tokens, theme) {
  const colors = new Map(tokens.color.tokens.map((t) => [t.name, t.value[theme]]));
  const borders = new Map(tokens.border.tokens.map((t) => [t.name, t.value]));
  const radii = new Map(tokens.radius.tokens.map((t) => [t.name, parseFloat(t.value)]));

  /** A colour token's value in this theme. Unknown names throw, so a typo cannot ship. */
  const c = (name) => {
    const v = colors.get(name);
    if (!v) throw new Error(`unknown colour token: ${name}`);
    return v;
  };
  const px = (name) => {
    const v = borders.get(name);
    if (v === undefined) throw new Error(`unknown border token: ${name}`);
    return v.replace(/px/g, "");
  };
  const r = (name) => {
    const v = radii.get(name);
    if (v === undefined) throw new Error(`unknown radius token: ${name}`);
    return v;
  };

  const EDGE_W = Number(px("stroke-icon"));
  const LINE_W = Number(px("stroke-hairline"));
  const DASH = {
    solid: null,
    back: px("stroke-dash-back"),
    untaken: px("stroke-dash-untaken"),
    soft: px("stroke-dash-soft"),
    informs: px("stroke-dash-informs"),
  };

  /** One line of text. */
  function text(x, y, str, o = {}) {
    const size = o.size ?? 14;
    const cls = o.font === "mono" ? "m" : "s";
    const attrs = [
      `x="${n(x)}"`,
      `y="${n(y)}"`,
      `class="${cls}"`,
      `font-size="${size}"`,
      o.weight && o.weight !== 400 ? `font-weight="${o.weight}"` : "",
      `fill="${c(o.color ?? "ink-primary")}"`,
      o.anchor && o.anchor !== "start" ? `text-anchor="${o.anchor}"` : "",
      o.italic ? `font-style="italic"` : "",
      o.decoration ? `text-decoration="${o.decoration}"` : "",
    ].filter(Boolean);
    return `<text ${attrs.join(" ")}>${o.raw ? str : esc(str)}</text>`;
  }

  /**
   * Mixed runs on one line: [{ text, font, weight, color }]. Each run is a tspan, so sans
   * prose and mono identifiers can sit in one sentence.
   */
  function runs(x, y, parts, o = {}) {
    const size = o.size ?? 14;
    const spans = parts
      .map((p) => {
        const cls = p.font === "mono" ? "m" : "s";
        const w = p.weight && p.weight !== 400 ? ` font-weight="${p.weight}"` : "";
        const col = p.color ? ` fill="${c(p.color)}"` : "";
        return `<tspan class="${cls}"${w}${col}>${esc(p.text)}</tspan>`;
      })
      .join("");
    const anchor = o.anchor && o.anchor !== "start" ? ` text-anchor="${o.anchor}"` : "";
    return `<text x="${n(x)}" y="${n(y)}" font-size="${size}" fill="${c(o.color ?? "ink-primary")}"${anchor}>${spans}</text>`;
  }

  function rect(x, y, w, h, o = {}) {
    const attrs = [
      `x="${n(x)}"`,
      `y="${n(y)}"`,
      `width="${n(w)}"`,
      `height="${n(h)}"`,
      o.r ? `rx="${o.r}"` : "",
      `fill="${o.fill ? c(o.fill) : "none"}"`,
      o.stroke ? `stroke="${c(o.stroke)}"` : "",
      o.stroke ? `stroke-width="${o.sw ?? LINE_W}"` : "",
      o.dash && DASH[o.dash] ? `stroke-dasharray="${DASH[o.dash]}"` : "",
      o.dash === "back" || o.dash === "informs" ? `stroke-linecap="round"` : "",
    ].filter(Boolean);
    return `<rect ${attrs.join(" ")}/>`;
  }

  /**
   * A node: a box with lines of text centred in it. Each line is { text, font, size, weight,
   * color } or a string (sans, 14px). Tone "node" is the default graph node; "gate" is a step
   * that waits on a person (status-waiting, with its word in the label, never colour alone);
   * "quiet" is a node outside the subject (a dashed, lighter box).
   */
  function node(o) {
    const { x, y, w, h } = o;
    const tone = o.tone ?? "node";
    const fill =
      o.fill ?? (tone === "gate" ? "status-waiting-bg" : tone === "quiet" ? "surface-canvas" : "surface-raised");
    const stroke =
      o.stroke ?? (tone === "gate" ? "status-waiting" : tone === "strong" ? "border-strong" : "border-control");
    const out = [
      rect(x, y, w, h, {
        r: o.r ?? r("radius-md"),
        fill,
        stroke,
        dash: o.dash ?? (tone === "quiet" ? "untaken" : undefined),
      }),
    ];
    const lines = (o.lines ?? []).map((l) => (typeof l === "string" ? { text: l } : l));
    const gap = o.gap ?? 4;
    const heights = lines.map((l) => (l.size ?? 14) * 1.0);
    const total = heights.reduce((a, b) => a + b, 0) + gap * Math.max(0, lines.length - 1);
    let cy = o.valign === "top" ? y + (o.padY ?? 16) : y + (h - total) / 2;
    const align = o.align ?? "middle";
    const tx = align === "middle" ? x + w / 2 : x + (o.padX ?? 14);
    lines.forEach((l, i) => {
      cy += heights[i];
      const base = cy - heights[i] * 0.16;
      if (l.parts) out.push(runs(tx, base, l.parts, { size: l.size, anchor: align, color: l.color }));
      else
        out.push(
          text(tx, base, l.text, {
            size: l.size ?? 14,
            font: l.font,
            weight: l.weight,
            color: l.color ?? (i === 0 ? "ink-primary" : "ink-secondary"),
            anchor: align,
            italic: l.italic,
          }),
        );
      cy += gap;
    });
    return out.join("\n");
  }

  /** A labelled region that holds nodes. The label sits inside its top-left corner. */
  function group(o) {
    const out = [
      rect(o.x, o.y, o.w, o.h, {
        r: r("radius-md"),
        fill: o.fill ?? "surface-base",
        stroke: o.stroke ?? "border-control",
        dash: o.dash,
      }),
    ];
    if (o.label)
      out.push(text(o.x + 14, o.y + 22, o.label, { size: 13, weight: 600, color: o.labelColor ?? "ink-secondary" }));
    if (o.note) out.push(text(o.x + o.w - 14, o.y + 22, o.note, { size: 13, color: "ink-secondary", anchor: "end" }));
    return out.join("\n");
  }

  /** Polyline through points with rounded corners. */
  function pathD(pts, radius) {
    if (pts.length < 2) throw new Error("edge needs two points");
    let d = `M${n(pts[0][0])} ${n(pts[0][1])}`;
    for (let i = 1; i < pts.length - 1; i++) {
      const [px0, py0] = pts[i - 1];
      const [x1, y1] = pts[i];
      const [x2, y2] = pts[i + 1];
      const l1 = Math.hypot(x1 - px0, y1 - py0);
      const l2 = Math.hypot(x2 - x1, y2 - y1);
      const rr = Math.min(radius, l1 / 2, l2 / 2);
      const ax = x1 - ((x1 - px0) / l1) * rr;
      const ay = y1 - ((y1 - py0) / l1) * rr;
      const bx = x1 + ((x2 - x1) / l2) * rr;
      const by = y1 + ((y2 - y1) / l2) * rr;
      d += ` L${n(ax)} ${n(ay)} Q${n(x1)} ${n(y1)} ${n(bx)} ${n(by)}`;
    }
    const last = pts[pts.length - 1];
    d += ` L${n(last[0])} ${n(last[1])}`;
    return d;
  }

  function head(tip, from, color, size = 8) {
    const [x, y] = tip;
    const dx = x - from[0];
    const dy = y - from[1];
    const len = Math.hypot(dx, dy) || 1;
    const ux = dx / len;
    const uy = dy / len;
    const bx = x - ux * size;
    const by = y - uy * size;
    const hw = size * 0.45;
    return `<path d="M${n(x)} ${n(y)} L${n(bx - uy * hw)} ${n(by + ux * hw)} L${n(bx + uy * hw)} ${n(by - ux * hw)} Z" fill="${c(color)}"/>`;
  }

  /**
   * An edge through points. The arrowhead's tip is the last point (and the first, with
   * both: true). kind picks the stroke style from the border tokens: solid, back (a loop
   * that runs backwards), untaken, soft, informs.
   */
  function edge(pts, o = {}) {
    const color = o.color ?? "graph-edge";
    const kind = o.kind ?? "solid";
    const w = o.width ?? EDGE_W;
    const size = o.head ?? 8;
    // Stop the line short of the tip so its end does not poke through the arrowhead.
    const line = pts.map((p) => [...p]);
    const trim = (a, b) => {
      const dx = a[0] - b[0];
      const dy = a[1] - b[1];
      const len = Math.hypot(dx, dy) || 1;
      a[0] -= (dx / len) * size * 0.8;
      a[1] -= (dy / len) * size * 0.8;
    };
    if (o.arrow !== false) trim(line[line.length - 1], line[line.length - 2]);
    if (o.both) trim(line[0], line[1]);
    const dash = DASH[kind];
    const out = [
      `<path d="${pathD(line, o.radius ?? 8)}" fill="none" stroke="${c(color)}" stroke-width="${w}"${dash ? ` stroke-dasharray="${dash}"` : ""}${kind === "back" || kind === "informs" ? ` stroke-linecap="round"` : ""} stroke-linejoin="round"/>`,
    ];
    if (o.arrow !== false) out.push(head(pts[pts.length - 1], pts[pts.length - 2], color, size));
    if (o.both) out.push(head(pts[0], pts[1], color, size));
    if (o.label) out.push(edgeLabel(o.label.at[0], o.label.at[1], o.label.text, o.label));
    return out.join("\n");
  }

  /**
   * A label on or beside an edge, on a small plate of the ground colour so a line behind it
   * does not run through the letters. lines: a string or an array of strings / runs.
   */
  function edgeLabel(x, y, str, o = {}) {
    const size = o.size ?? 13;
    const lines = Array.isArray(str) ? str : [str];
    const lh = size + 4;
    const widths = lines.map((l) =>
      typeof l === "string" ? textWidth(l, size, o.font) : l.reduce((a, p) => a + textWidth(p.text, size, p.font), 0),
    );
    const wMax = Math.max(...widths);
    const anchor = o.anchor ?? "middle";
    const left = anchor === "middle" ? x - wMax / 2 : anchor === "end" ? x - wMax : x;
    const out = [];
    if (o.plate !== false)
      out.push(
        rect(left - 4, y - size - 1, wMax + 8, lh * lines.length + 2, { fill: o.ground ?? "surface-canvas", r: 2 }),
      );
    lines.forEach((l, i) => {
      const yy = y + i * lh;
      if (typeof l === "string")
        out.push(
          text(x, yy - 2, l, { size, font: o.font, color: o.color ?? "ink-secondary", anchor, italic: o.italic }),
        );
      else out.push(runs(x, yy - 2, l, { size, anchor, color: o.color ?? "ink-secondary" }));
    });
    return out.join("\n");
  }

  return { c, px, r, text, runs, rect, node, group, edge, edgeLabel, head, pathD, textWidth, SANS, MONO };
}

/**
 * Lay boxes out left to right between x0 and x1 with equal gaps. items: [{ key, width }].
 * Returns { key: { x, w, cx } }.
 */
export function row(items, x0, x1) {
  const sum = items.reduce((a, i) => a + i.width, 0);
  const gap = items.length > 1 ? (x1 - x0 - sum) / (items.length - 1) : 0;
  const out = {};
  let x = x0;
  for (const i of items) {
    out[i.key] = { x, w: i.width, cx: x + i.width / 2 };
    x += i.width + gap;
  }
  return out;
}

/** Wrap a diagram body in a complete, self-describing SVG document. */
export function svgDocument(kit, { width, height, title, desc, body, ground = "surface-canvas" }) {
  const id = title
    .toLowerCase()
    .replace(/[^a-z0-9]+/g, "-")
    .replace(/^-|-$/g, "");
  return `<svg xmlns="http://www.w3.org/2000/svg" width="${width}" height="${height}" viewBox="0 0 ${width} ${height}" role="img" aria-labelledby="${id}-title ${id}-desc">
<title id="${id}-title">${esc(title)}</title>
<desc id="${id}-desc">${esc(desc)}</desc>
<style>.s{font-family:${SANS}}.m{font-family:${MONO}}text{font-family:${SANS}}</style>
<rect x="0.5" y="0.5" width="${width - 1}" height="${height - 1}" rx="${kit.r("radius-lg")}" fill="${kit.c(ground)}" stroke="${kit.c("border-hairline")}"/>
${body}
</svg>
`;
}
