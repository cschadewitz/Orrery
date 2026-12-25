// @vitest-environment happy-dom
/**
 * `orrery://file/…` (#2541): what a link says, what it cannot say, and that following one from
 * outside the app opens no more than a click would. Against the whole chrome, because the dock and
 * the sentence a refused link gets are the chrome's.
 */
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { act, cleanup, screen } from "@testing-library/react";
import type { FileRef } from "@orrery/protocol";
import { fileUrl, resolveFileLink } from "../src/files/file-link.js";
import { authoritativeDaemonTarget, type FakeBridge } from "./fake-bridge.js";
import { SERVES_FILES, fakeFiles, ready, type FakeFiles } from "./fake-files.js";
import { harness, installBridge, renderChrome, stubMatchMedia, type Harness } from "./harness.js";

const NOTES: FileRef = { kind: "workspace", runId: "run-1", stepRunId: "step-1", path: "src/my notes #1?.md" };

describe("what a link says", () => {
  it.each([
    [{ kind: "artifact", artifactId: "art-1" }, "orrery://file/artifact/art-1"],
    [{ kind: "media", runId: "run-1", mediaId: "m-1" }, "orrery://file/media/run-1/m-1"],
    [NOTES, "orrery://file/workspace/run-1/src%2Fmy%20notes%20%231%3F.md?step=step-1"],
  ] as [FileRef, string][])("is the same file on the way back: %o", (ref, url) => {
    expect(fileUrl({ target: { ref } })).toBe(url);
    expect(resolveFileLink(url)).toEqual({ target: { ref } });
    const full = { target: { ref, line: 12 }, connection: "build-box" };
    expect(resolveFileLink(fileUrl(full))).toEqual(full);
  });

  it("leaves every other link to the route table", () => {
    for (const url of ["orrery://run/run-1", "https://file/artifact/a", "orrery://coordinator", "nonsense"])
      expect(resolveFileLink(url)).toBeUndefined();
  });

  it.each([
    ["no file", "orrery://file"],
    ["an unknown kind", "orrery://file/disk/run-1/a.md"],
    ["a part too many", "orrery://file/workspace/run-1/src/a.md"],
    ["an empty id", "orrery://file/artifact/"],
    ["a path that climbs", "orrery://file/workspace/run-1/src%2F..%2F..%2Fa.md"],
    ["a home folder", "orrery://file/workspace/run-1/~%2F.ssh%2Fid"],
    ["an address for a path", "orrery://file/workspace/run-1/https%3A%2F%2Fexample.com%2Fa.md"],
    ["a folder", "orrery://file/workspace/run-1/src%2F"],
    ["text that reverses", "orrery://file/workspace/run-1/a%E2%80%AEdm.exe"],
    ["a broken escape", "orrery://file/workspace/run-1/%E0%A4%A"],
    ["a line that is not one", "orrery://file/artifact/a?line=0"],
    ["a connection that is an address", "orrery://file/artifact/a?connection=https%3A%2F%2Fexample.com"],
    ["a user", "orrery://someone:secret@file/artifact/a"],
    ["a fragment", "orrery://file/artifact/a#token"],
  ])("is not read with %s", (_, url) => {
    expect(resolveFileLink(url)).toBe("malformed");
  });
});

describe("following a link from outside the app", () => {
  let fake: FakeBridge;
  let files: FakeFiles;
  let h: Harness;
  const settle = (): Promise<void> => act(async () => {});
  const follow = async (url: string): Promise<void> => {
    act(() => fake.link(url));
    await settle();
  };
  const start = async (connection = SERVES_FILES): Promise<void> => {
    fake = installBridge({ connection });
    fake.bridge.files = files.bridge;
    h = harness();
    renderChrome(h);
    await settle();
  };
  const link = (more: { line?: number; connection?: string } = {}): string => {
    const { line, connection } = more;
    return fileUrl({
      target: { ref: { kind: "workspace", runId: "run-1", path: "src/a.md" }, ...(line === undefined ? {} : { line }) },
      ...(connection === undefined ? {} : { connection }),
    });
  };
  const shown = (): HTMLElement | null => screen.queryByRole("region", { name: "File a.md" });

  beforeEach(() => {
    stubMatchMedia(1600);
    files = fakeFiles();
    files.answer("src/a.md", ready("a.md", "application/octet-stream"));
  });
  afterEach(() => {
    cleanup();
    h.dispose();
  });

  it("opens the file in the panel, at its line", async () => {
    await start();
    await follow(link({ line: 7 }));
    expect(shown()).not.toBeNull();
    expect(screen.getByTitle("src/a.md:7")).toBeTruthy();
    expect(files.refs).toEqual([{ kind: "workspace", runId: "run-1", path: "src/a.md" }]);
  });

  it("asks nothing for a credential that may not read a workspace, and says so", async () => {
    files.workspaces.allowed = false;
    await start();
    await follow(link());
    expect(shown()).toBeNull();
    expect(files.opened).toEqual([]);
    expect(screen.getByText(/cannot be read on this connection/)).toBeTruthy();
  });

  it("says so when the daemon does not send files", async () => {
    await start({ ...SERVES_FILES, methods: [] });
    await follow(link());
    expect(files.opened).toEqual([]);
    expect(screen.getByText(/does not send the files of a run/)).toBeTruthy();
  });

  it("is followed on the connection it names and no other", async () => {
    await start();
    const target = authoritativeDaemonTarget();
    fake.bridge.daemonConnection = {
      ...target,
      read: () => ({ ...target.read(), profile: { id: "build-box", name: "Build box", destination: "build-box" } }),
    };
    await follow(link({ connection: "other-box" }));
    expect(files.opened).toEqual([]);
    expect(files.workspaces.asked).toBe(0);
    expect(screen.getByText(/on another connection/)).toBeTruthy();

    await follow(link({ connection: "build-box" }));
    expect(shown()).not.toBeNull();
    expect(screen.queryByText(/on another connection/)).toBeNull();
  });

  it("waits for a daemon to answer", async () => {
    await start({ ...SERVES_FILES, state: "reconnecting" });
    await follow(link());
    expect(files.opened).toEqual([]);
    expect(screen.getByText(/No daemon is answering, so this file cannot be read/)).toBeTruthy();
    act(() => fake.connect(SERVES_FILES));
    await settle();
    expect(shown()).not.toBeNull();
  });

  it("shows a link it cannot read with nothing hidden in it", async () => {
    await start();
    await follow("orrery://file/workspace/run-1/a\u202edm.exe");
    expect(files.opened).toEqual([]);
    expect(screen.getByText("orrery://file/workspace/run-1/a%E2%80%AEdm.exe")).toBeTruthy();
  });
});
