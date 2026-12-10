// docs/preparation/manual-diagnostics-contract/preview-and-consent.md, "Ready preview
// wireframe": the content and order of the diagnostic file preview dialog. A content
// wireframe: placeholders are in brackets, as in the text version it replaces.

export default {
  name: "diagnostics-preview",
  width: 760,
  height: 584,
  title: "Diagnostic file preview dialog, ready state",
  desc:
    "A dialog titled Diagnostic file preview with a Cancel button. It says nothing has been sent and asks the reader to review the " +
    "entire file before saving; lists what is included, unknown, omitted and never included; shows the exact file content and its " +
    "byte count in a read-only, scrollable well; offers a local save path with Choose location and warns who can read the file and " +
    "that recipient copies cannot be recalled; and ends with Back and Save local file.",
  draw(k) {
    const out = [];
    const D = { x: 24, y: 20, w: 712, h: 544 };
    const L = D.x + 28;
    const R = D.x + D.w - 28;
    const ph = "ink-tertiary";
    out.push(k.rect(D.x, D.y, D.w, D.h, { r: k.r("radius-lg"), fill: "surface-raised", stroke: "border-control" }));
    const button = (x, y, label, o = {}) => {
      const w = Math.ceil(k.textWidth(label, 13, "sans", 500)) + 24;
      const left = o.anchor === "end" ? x - w : x;
      out.push(
        k.rect(left, y, w, 28, {
          r: k.r("radius-sm"),
          fill: o.primary ? "accent" : "surface-raised",
          stroke: o.primary ? "accent" : "border-control",
        }),
      );
      out.push(
        k.text(left + w / 2, y + 19, label, {
          size: 13,
          weight: 500,
          anchor: "middle",
          color: o.primary ? "on-accent" : "ink-primary",
        }),
      );
    };

    let y = D.y + 40;
    out.push(k.text(L, y, "Diagnostic file preview", { size: 16, weight: 600 }));
    button(R, y - 21, "Cancel", { anchor: "end" });
    y += 26;
    out.push(k.text(L, y, "Nothing has been sent. Review the entire file before saving.", { size: 14 }));

    y += 34;
    const rows = [
      ["Included", [{ text: "versions, safe outcomes, relative timings and local aliases" }]],
      ["Unknown", [{ text: "[explanation of unknown values in this exact snapshot]", color: ph }]],
      ["Omitted", [{ text: "[unavailable / invalid / budget / expired counts, or unknown]", color: ph }]],
      ["Never included", [{ text: "prompts, code, outputs, logs, configuration, private records" }]],
    ];
    for (const [term, def] of rows) {
      out.push(k.text(L, y, term, { size: 13, weight: 500, color: "ink-secondary" }));
      out.push(k.runs(L + 124, y, def, { size: 13 }));
      y += 24;
    }

    y += 16;
    out.push(
      k.runs(
        L,
        y,
        [
          { text: "Exact file content — ", weight: 500 },
          { text: "[actual byte count]", color: ph },
          { text: " bytes", weight: 500 },
        ],
        { size: 13 },
      ),
    );
    y += 12;
    const well = { x: L, y, w: R - L, h: 112 };
    out.push(
      k.rect(well.x, well.y, well.w, well.h, { r: k.r("radius-sm"), fill: "surface-sunken", stroke: "border-control" }),
    );
    out.push(
      k.text(L + 16, y + 30, "[entire canonical JSON, read-only and scrollable]", {
        size: 13,
        font: "mono",
        color: ph,
      }),
    );
    out.push(
      k.text(L + 16, y + 52, "[all fields and events, no ellipsis or hidden payload]", {
        size: 13,
        font: "mono",
        color: ph,
      }),
    );
    out.push(k.rect(R - 10, y + 8, 4, 40, { r: 2, fill: "border-control" }));
    y += well.h + 34;

    out.push(k.text(L, y, "Save locally to:", { size: 13, weight: 500 }));
    const field = { x: L + 112, w: 360 };
    out.push(
      k.rect(field.x, y - 19, field.w, 28, { r: k.r("radius-sm"), fill: "surface-base", stroke: "border-control" }),
    );
    out.push(k.text(field.x + 10, y, "[chosen full local path; UI only]", { size: 13, color: ph }));
    button(field.x + field.w + 10, y - 19, "Choose location");
    y += 34;
    const warn = [
      "This JSON file is readable by anyone who can access it.",
      "Metadata may identify you in a small group. Choose carefully where it is saved;",
      "a synced folder may copy it elsewhere. You decide if and with whom to share it.",
      "Recipient copies cannot be recalled.",
    ];
    warn.forEach((t, i) =>
      out.push(
        k.text(L, y + i * 20, t, {
          size: 13,
          color: i === 0 ? "ink-primary" : "ink-secondary",
          weight: i === 0 ? 500 : 400,
        }),
      ),
    );
    y += warn.length * 20 + 6;

    out.push(k.rect(D.x, D.y + D.h - 60, D.w, 1, { fill: "border-hairline" }));
    button(L, D.y + D.h - 44, "Back");
    button(R, D.y + D.h - 44, "Save local file", { anchor: "end", primary: true });
    return out.join("\n");
  },
};
