// @vitest-environment happy-dom
/**
 * The artifact panel when a version is a file (#2538): shown in place of the sentence that said it
 * could not be, stepped through and compared like any other version. And the other half of the
 * claim: without the `files.*` reads the panel is the one `artifact-panel.test.tsx` describes.
 */
import { useEffect } from "react";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { ArtifactPanelProvider, useArtifactPanel, type ArtifactTarget } from "../src/artifacts/panel-context.js";
import { DockedPanel } from "../src/chrome/docked-panel.js";
import type { FakeBridge } from "./fake-bridge.js";
import {
  SERVES_FILES,
  artifactReads,
  fakeActions,
  fakeFiles,
  fileArtifact,
  ready,
  type FakeFiles,
} from "./fake-files.js";
import { RUN_ART } from "./fixtures-artifacts.js";
import { harness, installBridge, type Harness } from "./harness.js";

const SVG_V1 = `<svg xmlns="http://www.w3.org/2000/svg"><script>window.ran = 1</script></svg>`;
const SVG_V2 = `<svg xmlns="http://www.w3.org/2000/svg"><title>two</title></svg>`;
const ARTIFACTS = [
  fileArtifact("shot", 1, "image/png"),
  fileArtifact("shot", 2, "image/png", 8192),
  fileArtifact("diagram", 1, "image/svg+xml"),
  fileArtifact("diagram", 2, "image/svg+xml"),
  fileArtifact("report", 1, "application/pdf"),
  fileArtifact("page", 1, "text/html"),
  fileArtifact("mixed", 1, "text/markdown"),
  fileArtifact("mixed", 2, "image/png"),
];
const TEXTS = {
  "diagram-v1": SVG_V1,
  "diagram-v2": SVG_V2,
  "page-v1": "<h1>Hello</h1>",
  "mixed-v1": "# Before the picture",
};

let fake: FakeBridge;
let files: FakeFiles;
let h: Harness;

/** A daemon that serves files by default; `serve` is how a test takes that away. */
beforeEach(() => {
  fake = installBridge({ connection: SERVES_FILES });
  fake.script({ ...artifactReads(ARTIFACTS, TEXTS), "runs.get": () => ({ ok: true, result: RUN_ART }) });
  files = fakeFiles();
  for (const { id, name, mediaType } of ARTIFACTS) files.answer(id, ready(`${name}.file`, mediaType));
  fake.bridge.files = files.bridge;
});
afterEach(() => {
  cleanup();
  h.dispose();
});

function Opener({ target }: { target: ArtifactTarget }): null {
  const panel = useArtifactPanel();
  useEffect(() => panel.open(target), []);
  return null;
}

async function show(name: string, version: number, compareWith?: number): Promise<void> {
  h = harness();
  const { Providers } = h;
  const target = { runId: "run-art", name, version, ...(compareWith === undefined ? {} : { compareWith }) };
  render(
    <Providers>
      <ArtifactPanelProvider>
        <Opener target={target} />
        <DockedPanel onClose={() => {}} />
      </ArtifactPanelProvider>
    </Providers>,
  );
  await act(async () => {});
}

const click = (name: string): Promise<void> =>
  act(async () => void fireEvent.click(screen.getByRole("button", { name })));
const sources = (): (string | null)[] => [...document.querySelectorAll("img")].map((img) => img.getAttribute("src"));
const body = (): HTMLElement | null => document.querySelector<HTMLElement>(".orrery-artifact__body");
const panel = (): HTMLElement => document.querySelector<HTMLElement>(".orrery-artifact")!;

describe("a version that is a file", () => {
  it("is shown where the sentence about it was", async () => {
    await show("shot", 1);
    expect(sources()).toEqual(["orrery-file:shot-v1-1"]);
    expect(screen.queryByText(/This body is not shown/)).toBeNull();
  });

  it("is a card with its name, type and size when there is nothing to draw", async () => {
    await show("report", 1);
    const card = screen.getByRole("group", { name: "report.file" });
    expect(card.textContent).toContain("application/pdf");
    expect(card.textContent).toContain("4.1 KB");
  });

  it("follows the version strip and its keys, and holds one address at a time", async () => {
    await show("shot", 1);
    await click("Version 2");
    expect(sources()).toEqual(["orrery-file:shot-v2-2"]);
    expect([...files.out]).toEqual(["orrery-file:shot-v2-2"]);

    // From inside the preview, whose own controls stay where they are while the picture changes.
    const actual = screen.getByRole("button", { name: "Actual size" });
    fireEvent.click(actual);
    actual.focus();
    await act(async () => void fireEvent.keyDown(actual, { key: "[", code: "BracketLeft" }));
    expect(screen.getByRole("button", { name: "Version 1" }).getAttribute("aria-pressed")).toBe("true");
    expect(sources()).toEqual(["orrery-file:shot-v1-3"]);
    expect(document.activeElement).toBe(actual);
    expect(actual.getAttribute("aria-pressed")).toBe("true");
  });

  it("keeps focus in the panel when the next version has no preview", async () => {
    await show("mixed", 2);
    const fit = screen.getByRole("button", { name: "Fit" });
    fit.focus();
    await act(async () => void fireEvent.keyDown(fit, { key: "[", code: "BracketLeft" }));
    expect(body()?.textContent).toBe("# Before the picture");
    expect(document.activeElement).toBe(panel());
    // So the keys that got here still work.
    await act(async () => void fireEvent.keyDown(panel(), { key: "]", code: "BracketRight" }));
    expect(sources()).toHaveLength(1);
  });

  it("releases its address when the panel goes", async () => {
    await show("shot", 1, 2);
    expect(files.out.size).toBe(2);
    cleanup();
    expect(files.out.size).toBe(0);
    expect(files.strayReleases).toEqual([]);
  });
});

describe("two versions compared", () => {
  it("are side by side, each named by its version, in one size", async () => {
    await show("shot", 2);
    fireEvent.click(screen.getByRole("button", { name: "Compare with another version" }));
    await act(async () => void fireEvent.click(screen.getByRole("menuitem", { name: "Compare with v1" })));

    const [before, after] = [screen.getByRole("figure", { name: "v1" }), screen.getByRole("figure", { name: "v2" })];
    expect(before.compareDocumentPosition(after) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
    expect(within(before).getByRole("img", { hidden: true }).getAttribute("src")).toContain("shot-v1");
    expect(within(after).getByRole("img", { hidden: true }).getAttribute("src")).toContain("shot-v2");

    await click("Actual size");
    const sizes = [...document.querySelectorAll<HTMLElement>(".orrery-file__frame")].map((f) => f.dataset["size"]);
    expect(sizes).toEqual(["actual", "actual"]);
  });

  it("shows a text version as its raw text beside a picture", async () => {
    await show("mixed", 2, 1);
    expect(within(screen.getByRole("figure", { name: "v1" })).getByText("# Before the picture").tagName).toBe("PRE");
    expect(sources()).toHaveLength(1);
  });
});

describe("an SVG", () => {
  it("is a picture in an img, and its raw text behind a switch", async () => {
    await show("diagram", 1);
    expect(sources()).toEqual(["orrery-file:diagram-v1-1"]);
    expect(document.querySelector("svg")).toBeNull();

    await click("Text");
    expect(body()?.tagName).toBe("PRE");
    expect(body()?.textContent).toBe(SVG_V1);
    expect(document.querySelector("svg, script, img")).toBeNull();
    expect(files.out.size).toBe(0);

    // The choice holds for the artifact's other versions, and the switch stays.
    await click("Version 2");
    expect(body()?.textContent).toBe(SVG_V2);
    await click("Picture");
    expect(sources()).toHaveLength(1);
  });

  it("is compared as two pictures, or as the diff of its text", async () => {
    await show("diagram", 2, 1);
    expect(sources()).toHaveLength(2);
    await click("Text");
    expect(screen.getByRole("group", { name: "Diff of v1 and v2" })).toBeTruthy();
  });
});

describe("text", () => {
  it("stays raw, HTML included, with no switch and nothing opened", async () => {
    await show("page", 1);
    expect(body()?.textContent).toBe("<h1>Hello</h1>");
    expect(document.querySelector("h1")).toBeNull();
    expect(screen.queryByRole("group", { name: "Show as" })).toBeNull();
    expect(files.opened).toEqual([]);
  });

  it("can be saved like any other file, by its ref, where the app can do that (#2542)", async () => {
    const actions = fakeActions();
    fake.bridge.files = { ...files.bridge, actions: actions.bridge };
    await show("page", 1);
    const row = screen.getByRole("group", { name: "Actions for page" });
    expect(row.compareDocumentPosition(body()!) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
    await click("Save to Downloads");
    const page = { ref: { kind: "artifact", artifactId: "page-v1" } };
    expect(actions.ran).toEqual([{ action: "save", file: page }]);
    expect(files.opened).toEqual([]);
  });

  it("has no such row over a diff, nor where the daemon serves no files", async () => {
    fake.bridge.files = { ...files.bridge, actions: fakeActions().bridge };
    await show("diagram", 2, 1);
    await click("Text");
    expect(screen.queryByRole("group", { name: /^Actions for / })).toBeNull();
    cleanup();
    h.dispose();
    fake.connect({ ...SERVES_FILES, methods: [] });
    await show("page", 1);
    expect(screen.queryByRole("group", { name: /^Actions for / })).toBeNull();
  });
});

describe("without the files methods", () => {
  /** The panel's markup for one target, drawn by a daemon and an app that never had the feature. */
  async function today(...target: [string, number, number?]): Promise<string> {
    fake.connect({ ...SERVES_FILES, methods: [] });
    delete fake.bridge.files;
    await show(...target);
    const html = panel().outerHTML;
    cleanup();
    h.dispose();
    fake.connect(SERVES_FILES);
    fake.bridge.files = files.bridge;
    return html;
  }

  const TARGETS: [string, number, number?][] = [
    ["shot", 2],
    ["shot", 2, 1],
    ["diagram", 1],
    ["diagram", 2, 1],
    ["report", 1],
    ["mixed", 2, 1],
  ];

  it("today is the omitted sentence for a picture and the raw text for an SVG", async () => {
    expect(await today("shot", 2)).toContain("This body is not shown (binary).");
    expect(await today("diagram", 1)).toContain("&lt;svg xmlns=");
  });

  it.each(TARGETS)("is today's panel when the bridge says unsupported: %s v%s against %s", async (...target) => {
    const before = await today(...target);
    for (const { id } of ARTIFACTS) files.answer(id, { state: "unsupported" });
    await show(...target);
    expect(files.opened.length).toBeGreaterThan(0);
    expect(panel().outerHTML).toBe(before);
  });

  it.each(TARGETS)("is today's panel when the app has no bridge: %s v%s against %s", async (...target) => {
    const before = await today(...target);
    delete fake.bridge.files;
    await show(...target);
    expect(panel().outerHTML).toBe(before);
  });

  it.each(TARGETS)(
    "is today's panel, and asks nothing, when the daemon lists no such method: %s v%s against %s",
    async (...target) => {
      const before = await today(...target);
      fake.connect({ ...SERVES_FILES, methods: ["artifacts.get"] });
      await show(...target);
      expect(panel().outerHTML).toBe(before);
      expect(files.opened).toEqual([]);
    },
  );

  it("asks again after the next handshake", async () => {
    files.answer("shot-v1", { state: "unsupported" });
    await show("shot", 1);
    expect(screen.getByText(/This body is not shown/)).toBeTruthy();
    files.answer("shot-v1", ready("shot.png", "image/png"));
    await act(async () => fake.connect({ ...SERVES_FILES, methods: [...SERVES_FILES.methods!] }));
    expect(sources()).toHaveLength(1);
  });
});
