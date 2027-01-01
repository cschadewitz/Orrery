// @vitest-environment happy-dom
/** The address behind a preview (#2538): asked for once per showing, and always given back. */
import { StrictMode } from "react";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { act, cleanup, renderHook, waitFor } from "@testing-library/react";
import type { FileRef } from "@orrery/protocol";
import { useFile } from "../src/files/use-file.js";
import { SERVES_FILES, fakeFiles, ready, type FakeFiles } from "./fake-files.js";
import { installBridge } from "./harness.js";

const ref = (artifactId: string): FileRef => ({ kind: "artifact", artifactId });
const settle = (): Promise<void> => act(async () => {});

let files: FakeFiles;
let installed: ReturnType<typeof installBridge>;

beforeEach(() => {
  files = fakeFiles();
  files.answer("a", ready("a.png", "image/png"));
  files.answer("b", ready("b.png", "image/png"));
  installed = installBridge();
  installed.bridge.files = files.bridge;
});
afterEach(cleanup);

const open = (id = "a", strict = false) =>
  renderHook(({ id }) => useFile(ref(id)), {
    initialProps: { id },
    ...(strict ? { wrapper: StrictMode } : {}),
  });

describe("useFile", () => {
  it("opens once however often its caller renders, and releases when it goes", async () => {
    const hook = open();
    expect(hook.result.current.opening).toEqual({ state: "opening" });
    await waitFor(() => expect(hook.result.current.opening.state).toBe("ready"));
    hook.rerender({ id: "a" });
    hook.rerender({ id: "a" });
    expect(files.opened).toEqual(["a"]);
    expect([...files.out]).toEqual(["orrery-file:a-1"]);

    hook.unmount();
    expect(files.out.size).toBe(0);
    expect(files.strayReleases).toEqual([]);
  });

  it("gives the first address back when it is asked for another file", async () => {
    const hook = open();
    await settle();
    hook.rerender({ id: "b" });
    // Never the last file's address for this one, not even for the render that switches.
    expect(hook.result.current.opening).toEqual({ state: "opening" });
    await settle();
    expect([...files.out]).toEqual(["orrery-file:b-2"]);
    hook.unmount();
    expect(files.out.size).toBe(0);
  });

  it("releases an address that arrives after it has gone", async () => {
    const answer = files.hold();
    const hook = open();
    hook.unmount();
    await act(async () => answer());
    expect(files.opened).toEqual(["a"]);
    expect(files.out.size).toBe(0);
    expect(files.strayReleases).toEqual([]);
  });

  it("releases an address that arrives after another file was asked for, and never shows it", async () => {
    const answer = files.hold();
    const hook = open();
    hook.rerender({ id: "b" });
    await act(async () => answer());
    expect(hook.result.current.opening).toMatchObject({ state: "ready", name: "b.png" });
    expect([...files.out]).toEqual(["orrery-file:b-2"]);
  });

  it("holds one address in strict mode, where it is mounted twice, and none after", async () => {
    const hook = open("a", true);
    await settle();
    expect(files.opened).toEqual(["a", "a"]);
    expect(files.out.size).toBe(1);
    const { opening } = hook.result.current;
    expect(opening.state === "ready" && files.out.has(opening.url)).toBe(true);
    hook.unmount();
    expect(files.out.size).toBe(0);
    expect(files.strayReleases).toEqual([]);
  });

  it("fails with the call's own error, and opens afresh on retry", async () => {
    files.answer("a", "unreachable");
    const hook = open();
    await settle();
    expect(hook.result.current.opening).toMatchObject({ state: "failed", error: { code: "DAEMON_UNREACHABLE" } });

    files.answer("a", ready("a.png", "image/png"));
    act(() => hook.result.current.retry());
    expect(hook.result.current.opening).toEqual({ state: "opening" });
    await settle();
    expect(hook.result.current.opening).toMatchObject({ state: "ready", url: "orrery-file:a-2" });
  });

  it("fails when its own address is lost, ignores another's, and gives the lost one back on retry", async () => {
    const hook = open();
    await settle();
    act(() => hook.result.current.lost("orrery-file:somebody-elses"));
    expect(hook.result.current.opening.state).toBe("ready");
    act(() => hook.result.current.lost("orrery-file:a-1"));
    expect(hook.result.current.opening).toEqual({ state: "failed" });
    act(() => hook.result.current.retry());
    await settle();
    expect([...files.out]).toEqual(["orrery-file:a-2"]);
    expect(files.strayReleases).toEqual([]);
  });

  it("drops what it shows when the daemon refuses the credential, and asks again under a new grant", async () => {
    installed.connect({ ...SERVES_FILES, authority: 1 });
    const hook = open();
    await settle();
    expect(hook.result.current.opening).toMatchObject({ state: "ready", url: "orrery-file:a-1" });

    // Losing the stream alone changes nothing: the address is still good.
    act(() => installed.connect({ ...SERVES_FILES, state: "reconnecting", authority: 1 }));
    expect(hook.result.current.opening).toMatchObject({ state: "ready", url: "orrery-file:a-1" });

    files.answer("a", "unreachable");
    const { authority: _refused, ...refused } = { ...SERVES_FILES, state: "disconnected" as const, authority: 1 };
    act(() => installed.connect(refused));
    expect(hook.result.current.opening).toEqual({ state: "opening" });
    expect(files.out.size).toBe(0);
    await settle();
    expect(hook.result.current.opening.state).toBe("failed");

    files.answer("a", ready("a.png", "image/png"));
    act(() => installed.connect({ ...SERVES_FILES, authority: 2 }));
    await settle();
    expect(hook.result.current.opening).toMatchObject({ state: "ready", url: "orrery-file:a-3" });
    expect([...files.out]).toEqual(["orrery-file:a-3"]);
    expect(files.strayReleases).toEqual([]);
  });

  it("asks again for a file it was not permitted, each time the stream has been opened again (#2540)", async () => {
    installed.connect({ ...SERVES_FILES, authority: 1, generation: 1 });
    const detail = "This sign-in may not read it.";
    files.answer("a", { state: "not-permitted", detail });
    const answer = files.hold();
    const hook = open();
    // Opened again while the first answer is on its way: that one is about the sign-in before.
    act(() => installed.connect({ ...SERVES_FILES, authority: 1, generation: 2 }));
    await act(async () => answer());
    await settle();
    expect(files.opened).toEqual(["a", "a"]);
    expect(hook.result.current.opening).toEqual({ state: "not-permitted", detail });
    // A blip that did not open it again asks nothing.
    act(() => installed.connect({ ...SERVES_FILES, state: "reconnecting", authority: 1, generation: 2 }));
    await settle();
    expect(files.opened).toHaveLength(2);

    files.answer("a", ready("a.png", "image/png"));
    act(() => installed.connect({ ...SERVES_FILES, authority: 1, generation: 3 }));
    await settle();
    expect(hook.result.current.opening).toMatchObject({ state: "ready", url: "orrery-file:a-3" });
    // What is shown stays, whatever the stream does.
    act(() => installed.connect({ ...SERVES_FILES, authority: 1, generation: 4 }));
    await settle();
    expect([...files.out]).toEqual(["orrery-file:a-3"]);
    expect(files.opened).toHaveLength(3);
  });

  it("is unsupported with no bridge to ask", () => {
    installBridge();
    expect(open().result.current.opening).toEqual({ state: "unsupported" });
  });
});
