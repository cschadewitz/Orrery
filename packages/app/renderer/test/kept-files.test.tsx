// @vitest-environment happy-dom
/**
 * Files kept on this computer, as a person meets them (#2546): a file that opened although its
 * daemon could not be asked, the panel it opens in, and the setting for the space they take.
 */
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import type { ArtifactView } from "@orrery/protocol";
import { ArtifactPanelProvider } from "../src/artifacts/panel-context.js";
import { DockedPanel } from "../src/chrome/docked-panel.js";
import { SURFACES } from "../src/chrome/surfaces.js";
import { PreferencesSection } from "../src/config/preferences-section.js";
import { FilePreview } from "../src/files/file-preview.js";
import { useShownRun } from "../src/files/use-shown-run.js";
import { ArtifactChip } from "../src/step/step-detail.js";
import type { FakeBridge } from "./fake-bridge.js";
import { SERVES_FILES, fakeFiles, fileArtifact, ready, type FakeFiles } from "./fake-files.js";
import { fakeKeptFiles, type FakeKeptFiles } from "./fake-kept-files.js";
import { harness, installBridge, type Harness } from "./harness.js";

const GIB = 1024 ** 3;
const LAST = "2026-02-03T04:05:06.000Z";
const settle = (): Promise<void> => act(async () => {});

let fake: FakeBridge;
let files: FakeFiles;
let kept: FakeKeptFiles;
let h: Harness | undefined;

beforeEach(() => {
  /* The connection as it is once lost: the daemon's methods are still what it said. */
  fake = installBridge({ connection: { ...SERVES_FILES, state: "disconnected" } });
  files = fakeFiles();
  kept = fakeKeptFiles();
  fake.bridge.files = files.bridge;
  fake.bridge.keptFiles = kept.bridge;
});
afterEach(() => {
  cleanup();
  h?.dispose();
  h = undefined;
});

describe("a file whose daemon could not be asked", () => {
  const line = () => document.querySelector(".orrery-file__checked");
  async function show(): Promise<void> {
    files.answer("shot", { ...ready("shot.png", "image/png"), lastChecked: LAST });
    const file = { kind: "artifact", artifactId: "shot" } as const;
    render(<FilePreview file={file} name="shot" mediaType="image/png" onUnsupported={() => {}} />);
    await settle();
  }

  it("is shown with when it was last checked, in words and as a time", async () => {
    await show();
    expect(document.querySelector("img")!.getAttribute("src")).toBe("orrery-file:shot-1");
    expect(line()!.textContent).toMatch(/^Kept on this computer · last checked /);
    expect(line()!.querySelector("time")!.dateTime).toBe(LAST);
    // Not an age: it would be counted from a clock the daemon was not asked for.
    expect(line()!.textContent).not.toContain("ago");
  });

  it("loses the line once the daemon says it is still that file, and stays the same picture", async () => {
    await show();
    const picture = document.querySelector("img");
    await kept.checked("orrery-file:another", "current");
    expect(line()).not.toBeNull();
    await kept.checked("orrery-file:shot-1", "current");
    expect(line()).toBeNull();
    expect(document.querySelector("img")).toBe(picture);
    expect(files.opened).toEqual(["shot"]);
  });

  it("closes when it is not that file any more, and shows what the daemon says now", async () => {
    await show();
    files.answer("shot", { state: "omitted", reason: "protected", detail: "This file is kept on its host." });
    await kept.checked("orrery-file:shot-1", "ended");
    await settle();
    expect(document.querySelector("img")).toBeNull();
    expect(line()).toBeNull();
    expect(screen.getByText("This file is kept on its host.")).toBeTruthy();
    expect(files.out.size).toBe(0);
  });

  it("hears an answer that comes before its own address does", async () => {
    const answer = files.hold();
    await show();
    await kept.checked("orrery-file:shot-1", "current");
    await act(async () => answer());
    expect(document.querySelector("img")).not.toBeNull();
    expect(line()).toBeNull();
  });

  it("stops listening when it goes", async () => {
    await show();
    expect(kept.listeners.size).toBe(1);
    cleanup();
    expect(kept.listeners.size).toBe(0);
  });
});

describe("an artifact's chip while the daemon does not answer", () => {
  it("opens the picture from what the chip already knows", async () => {
    const unreachable = () => ({ ok: false as const, error: { code: "DAEMON_UNREACHABLE", message: "no answer" } });
    fake.script({ "artifacts.list": unreachable, "artifacts.get": unreachable, "runs.get": unreachable });
    const artifact: ArtifactView = fileArtifact("shot", 1, "image/png");
    files.answer("shot-v1", { ...ready("shot.png", "image/png"), lastChecked: LAST });
    h = harness();
    const { Providers } = h;
    render(
      <Providers>
        <ArtifactPanelProvider>
          <ArtifactChip runId="run-art" artifact={artifact} />
          <DockedPanel onClose={() => {}} />
        </ArtifactPanelProvider>
      </Providers>,
    );
    await act(async () => void fireEvent.click(screen.getByRole("button", { name: "shot@v1" })));
    expect(document.querySelector("img")!.getAttribute("src")).toBe("orrery-file:shot-v1-1");
    expect(screen.getByText(/last checked/)).toBeTruthy();
    // And what could not be read is still said.
    expect(screen.getByText("Could not read artifact versions")).toBeTruthy();
  });
});

describe("the run on screen", () => {
  it("is told as it changes, and taken back when the surface goes", () => {
    const Shown = ({ runId }: { runId?: string }) => {
      useShownRun(runId);
      return null;
    };
    const view = render(<Shown />);
    view.rerender(<Shown runId="a" />);
    view.rerender(<Shown runId="a" />);
    view.rerender(<Shown runId="b" />);
    view.unmount();
    expect(kept.shown).toEqual([null, "a", "b", null]);
  });
});

describe("the space for files from other machines", () => {
  const name = "Space for files from other machines";
  async function show(): Promise<HTMLElement> {
    h = harness("darwin", window.orrery.preferences);
    const { Providers } = h;
    render(
      <Providers>
        <PreferencesSection surfaces={SURFACES} />
      </Providers>,
    );
    await settle();
    return screen.getByRole("region", { name: "App preferences" });
  }
  const trigger = () => screen.getByRole("button", { name });
  const clear = () => screen.getByRole("button", { name: "Clear the files from other machines" });

  it("is not there without the feature", async () => {
    delete fake.bridge.keptFiles;
    const section = await show();
    expect(within(section).queryByText(name)).toBeNull();
    expect(within(section).queryByRole("button", { name: /files from other machines/i })).toBeNull();
  });

  it("is 1 GiB until somebody chooses, and is written the moment it is chosen", async () => {
    kept.used = 0.25 * GIB;
    const section = await show();
    expect(trigger().textContent).toBe("1 GiB");
    expect(section.textContent).toContain("256 MiB in use");
    fireEvent.click(trigger());
    const choices = screen.getAllByRole("menuitem").map((item) => item.textContent);
    expect(choices).toEqual(["None", "256 MiB", "1 GiB", "4 GiB", "16 GiB"]);
    kept.used = 0;
    fireEvent.click(screen.getByRole("menuitem", { name: "None" }));
    await waitFor(() => expect(window.orrery.preferences.read().files).toEqual({ cacheBytes: 0 }));
    expect(trigger().textContent).toBe("None");
    // Counted again: a smaller space deletes at once.
    await waitFor(() => expect(section.textContent).toContain("0 B in use"));
  });

  it("clears without asking, and says when files on screen are still there", async () => {
    kept.used = 3 * 1024 ** 2;
    kept.left = 1024 ** 2;
    const section = await show();
    expect(section.textContent).toContain("3 MiB in use");
    await act(async () => void fireEvent.click(clear()));
    expect(section.textContent).toContain("1 MiB in use by files on screen, until they are closed");
    kept.left = 0;
    await act(async () => void fireEvent.click(clear()));
    expect(section.textContent).toContain("0 B in use");
    expect(clear().getAttribute("aria-disabled") ?? String((clear() as HTMLButtonElement).disabled)).toBe("true");
  });

  it("says when the space cannot be read", async () => {
    kept.broken = true;
    const section = await show();
    expect(section.textContent).toContain("The space in use could not be read");
  });
});
