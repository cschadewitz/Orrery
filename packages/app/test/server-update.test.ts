/**
 * Updating a remote server from the app (#879): the command it runs, how the updater's exit
 * reads, and the main process's one-at-a-time runner. The server side of these messages is
 * `tools/deploy/orrery-release.py`; the ssh side is `SshTunnel.exec` (protocol tests).
 */
import { describe, expect, it, vi } from "vitest";
import type { ManagedDeployment } from "@orrery/protocol";
import {
  RemoteCommandRefused,
  TunnelRefusal,
  type RemoteCommand,
  type RemoteCommandExit,
} from "@orrery/protocol/remote-access";
import {
  classifyServerUpdate,
  SERVER_UPDATE_MAX_LINES,
  serverBehind,
  serverUpdateCommand,
  updaterError,
  type ServerUpdateProgress,
} from "../src/server-update.js";
import {
  classifyWindowsUpdate,
  ServerUpdater,
  type SavedApproval,
  type ServerConnection,
  windowsUpdateLine,
} from "../src/main/server-update.js";

const deployment: ManagedDeployment = {
  kind: "managed",
  adapter: "/opt/orrery/orrery-release.py",
  manifest: "/etc/orrery/deployment.json",
  ring: "preview",
};
const err = (line: string): ServerUpdateProgress => ({ stream: "stderr", line });
const explain = (code: string) => `explained ${code}`;

describe("the command", () => {
  it("is the updater an operator would type, for this app's release, from the release confirmed", () => {
    expect(serverUpdateCommand(deployment, "0.8.0-rc.2", "0.7.1")).toEqual([
      "python3",
      "/opt/orrery/orrery-release.py",
      "--deployment",
      "/etc/orrery/deployment.json",
      "update",
      "--bundle",
      "v0.8.0-rc.2",
      "--expect-current",
      "0.7.1",
    ]);
    expect(serverUpdateCommand(deployment, "0.8.0", "0.8.0-beta.1")).toContain("0.8.0-beta.1");
  });
  it.each(["0.8.0-dev", "v0.8.0", "0.8", "0.8.0; reboot"])("refuses %j", (version) => {
    expect(() => serverUpdateCommand(deployment, version, "0.7.1")).toThrow(/Not a release version/);
    expect(() => serverUpdateCommand(deployment, "0.8.0", version)).toThrow(/Not a release version/);
  });
});

describe("reading the updater's exit", () => {
  it("takes the last orrery-release line from stderr only", () => {
    expect(updaterError([err("orrery-release: first"), { stream: "stdout", line: "orrery-release: no" }])).toBe(
      "first",
    );
    expect(updaterError([err("orrery-release: one"), err("noise"), err("orrery-release:  two ")])).toBe("two");
    expect(updaterError([err("plain")])).toBeUndefined();
  });

  it.each<[RemoteCommandExit, ServerUpdateProgress[], object]>([
    [{ kind: "exited", code: 0 }, [], { status: "updated", version: "0.8.0" }],
    [
      { kind: "refused", refusal: "auth-failed" },
      [],
      { status: "unreachable", refusal: "auth-failed", message: "explained auth-failed" },
    ],
    [
      { kind: "exited", code: 1 },
      [err("orrery-release: Busy: update.lock; another update is running")],
      { status: "another-update", detail: "Busy: update.lock; another update is running" },
    ],
    [
      { kind: "exited", code: 1 },
      [err("orrery-release: Server moved: it runs 0.8.0, not the 0.7.1 this update was confirmed against")],
      { status: "moved", detail: "Server moved: it runs 0.8.0, not the 0.7.1 this update was confirmed against" },
    ],
    [
      { kind: "exited", code: 1 },
      [err("orrery-release: Busy: admission.lock; work is starting")],
      { status: "work-running", detail: "Busy: admission.lock; work is starting" },
    ],
    [
      { kind: "exited", code: 1 },
      [err("orrery-release: Daemon busy: 2 runs active")],
      { status: "work-running", detail: "Daemon busy: 2 runs active" },
    ],
    [
      { kind: "exited", code: 1 },
      [err("orrery-release: Unmanaged Orrery process blocks activation: 4242")],
      { status: "work-running" },
    ],
    [
      { kind: "exited", code: 1 },
      [err("orrery-release: Activation failed; previous release restored and healthy: health check")],
      { status: "failed", restored: true },
    ],
    [
      { kind: "exited", code: 1 },
      [err("orrery-release: Bundle signer does not match the pinned signer")],
      { status: "failed", restored: false, detail: "Bundle signer does not match the pinned signer" },
    ],
    [{ kind: "exited", code: 3 }, [], { status: "failed", detail: "The updater exited with 3.", restored: false }],
    // After the command may have started, a lost session or a signal is unknown, never "nothing changed".
    [{ kind: "signalled", signal: "SIGHUP" }, [], { status: "unknown", reason: "connection-lost" }],
    [{ kind: "refused", refusal: "unreachable" }, [], { status: "unknown", reason: "connection-lost" }],
    [{ kind: "refused", refusal: "ssh-failed" }, [], { status: "unknown", reason: "connection-lost" }],
    [{ kind: "refused", refusal: "host-key-changed" }, [], { status: "unreachable", refusal: "host-key-changed" }],
  ])("reads %j", (exit, lines, outcome) => {
    expect(classifyServerUpdate(exit, lines, "0.8.0", explain)).toMatchObject(outcome);
  });
});

describe("a Windows update's outcome", () => {
  const steps: never[] = [];
  it.each<[Parameters<typeof classifyWindowsUpdate>[0], object]>([
    [
      { kind: "ready", steps, command: "", version: "0.7.0", port: 1, account: "", root: "" },
      { status: "failed", restored: false },
    ],
    [{ kind: "refused", steps, step: "fence", detail: "Server moved: it runs 0.7.2" }, { status: "moved" }],
    [{ kind: "refused", steps, step: "confirmed", detail: "Already updated: it runs 0.8.0" }, { status: "moved" }],
    [
      { kind: "refused", steps, step: "fence", detail: "Another setup, an update or an Orrery command is running" },
      { status: "another-update" },
    ],
    [
      { kind: "refused", steps, step: "idle", detail: "another format" },
      { status: "failed", restored: false },
    ],
    [
      { kind: "failed", steps, step: "start", detail: "unhealthy" },
      { status: "failed", restored: true },
    ],
    [
      { kind: "unknown", steps, detail: "not put back" },
      { status: "failed", restored: false },
    ],
    [
      { kind: "unknown", steps },
      { status: "unknown", reason: "connection-lost" },
    ],
  ])("reads %j", (outcome, expected) => {
    expect(classifyWindowsUpdate(outcome, "0.8.0")).toMatchObject(expected);
  });
  it("shows only the setup's own steps", () => {
    expect(windowsUpdateLine('orrery-setup: {"step":"open","result":"changed","detail":""}\r')).toBe("open");
    for (const line of ["orrery-setup: {broken}", 'orrery-setup: {"done":true}', "step"])
      expect(windowsUpdateLine(line)).toBeUndefined();
  });
});

describe("serverBehind", () => {
  it.each([
    ["0.7.1", "0.8.0", true],
    ["0.8.0-rc.1", "0.8.0-rc.2", true],
    ["0.8.0-rc.2", "0.8.0", true],
    ["0.8.0", "0.8.0", false],
    ["0.8.0", "0.8.0-rc.2", false],
    ["0.9.0", "0.8.0", false],
    ["0.10.0", "0.9.9", false],
    ["dev", "0.8.0", false],
    ["0.8.0", "dev", false],
  ])("%s behind %s: %s", (server, app, behind) => {
    expect(serverBehind(server, app)).toBe(behind);
  });
});

describe("ServerUpdater", () => {
  const WORKSPACE = "9b2b3c5e-3c0e-4f6a-9a59-6c1b8e6f0a11";
  const paths = { adapter: deployment.adapter, manifest: deployment.manifest };
  const SERVER = { hostKey: "SHA256:abc", workspaceId: WORKSPACE };

  function rig(
    options: {
      version?: string;
      serverVersion?: string;
      declared?: ManagedDeployment | undefined;
      approved?: SavedApproval | undefined;
      profile?: boolean;
      windowsRoot?: string;
      hellos?: (() => Promise<{ orreryVersion: string; workspaceId?: string }>)[];
    } = {},
  ) {
    let finish: (exit: RemoteCommandExit) => void = () => {};
    let printer: (stream: "stdout" | "stderr", line: string) => void = () => {};
    let ids = 0;
    const kill = vi.fn();
    const progress: ServerUpdateProgress[] = [];
    const state = {
      connection: { epoch: 4, profile: "lab", ...SERVER } as ServerConnection,
      serverVersion: options.serverVersion ?? "0.7.1",
      declared: "declared" in options ? options.declared : deployment,
      approved: "approved" in options ? options.approved : { ...paths, ...SERVER },
    };
    if (options.profile === false) state.connection = { epoch: 4 };
    const hellos = [...(options.hellos ?? [async () => ({ orreryVersion: "0.8.0", workspaceId: WORKSPACE })])];
    const run = vi.fn<
      (command: readonly string[], onLine: typeof printer, input?: string) => { command: RemoteCommand } | undefined
    >((_command, onLine) => {
      printer = onLine;
      const command: RemoteCommand = { exit: new Promise((resolve) => (finish = resolve)), kill };
      return { command };
    });
    const windowsUpdate = vi.fn(() => ({ command: ["powershell"], input: "the setup", timeoutMs: 1 }));
    const hello = vi.fn(() => (hellos.length > 1 ? hellos.shift()! : hellos[0]!)());
    const approve = vi.fn((_profile: string, approved: SavedApproval) => {
      state.approved = approved;
    });
    const updater = new ServerUpdater({
      version: options.version ?? "0.8.0",
      connection: () => state.connection,
      serverVersion: () => state.serverVersion,
      declared: () => state.declared,
      approved: () => state.approved,
      approve,
      run,
      windowsRoot: () => options.windowsRoot,
      windowsUpdate,
      hello,
      onProgress: (line) => progress.push(line),
      confirm: { attempts: 3, delayMs: 1 },
      sleep: () => Promise.resolve(),
      id: () => `preview-${++ids}`,
    });
    const preview = () => updater.read()!.id;
    return {
      updater,
      state,
      run,
      windowsUpdate,
      hello,
      approve,
      kill,
      progress,
      preview,
      finish: (exit: RemoteCommandExit) => finish(exit),
      print: (...a: Parameters<typeof printer>) => printer(...a),
    };
  }

  it("previews the profile connection's server from main's own view, and nothing for any other", () => {
    expect(rig().updater.read()).toEqual({
      id: "preview-1",
      profile: "lab",
      epoch: 4,
      ...SERVER,
      serverVersion: "0.7.1",
      targetVersion: "0.8.0",
      declared: paths,
      approved: paths,
    });
    expect(rig({ profile: false }).updater.read()).toBeUndefined();
  });

  it.each<[string, Parameters<typeof rig>[0], RegExp]>([
    ["a development build", { version: "0.8.0-dev" }, /not a release build/],
    ["a server already on the release", { serverVersion: "0.8.0" }, /already runs 0\.8\.0/],
    ["a newer server", { serverVersion: "0.9.0" }, /already runs 0\.9\.0/],
    ["a server on a version the updater never recorded", { serverVersion: "0.7.1-dev" }, /not a release the updater/],
    ["an unmanaged daemon", { declared: undefined }, /not installed by the managed server updater/],
    ["no approval", { approved: undefined }, /Approve this server's updater first/],
    ["an approval made on another host key", { approved: { ...paths, ...SERVER, hostKey: "SHA256:old" } }, /Approve/],
    [
      "an approval made on another workspace",
      { approved: { ...paths, ...SERVER, workspaceId: "6f2b3c5e-3c0e-4f6a-9a59-6c1b8e6f0a11" } },
      /Approve/,
    ],
    [
      "a daemon that now points elsewhere",
      { declared: { ...deployment, adapter: "/srv/other/orrery-release.py" } },
      /somewhere other than you approved/,
    ],
  ])("blocks and runs nothing for %s", async (_name, options, reason) => {
    const r = rig(options);
    const preview = r.updater.read()!;
    expect(preview.blocked).toMatch(reason);
    expect(await r.updater.update({ preview: preview.id })).toMatchObject({
      status: "unavailable",
      reason: expect.stringMatching(reason),
    });
    expect(r.run).not.toHaveBeenCalled();
  });

  it("approves only paths the person entered that match the server's report, bound to that server", () => {
    const r = rig({ approved: undefined });
    const preview = r.preview();
    expect(
      r.updater.approve({ preview, adapter: "/srv/orrery/orrery-release.py", manifest: paths.manifest }),
    ).toMatchObject({
      ok: false,
      message: expect.stringContaining("not where this server says"),
    });
    expect(r.updater.approve({ preview, adapter: "/opt/orrery/run.py", manifest: paths.manifest })).toMatchObject({
      ok: false,
      message: expect.stringContaining("orrery-release.py"),
    });
    expect(r.updater.approve({ preview, adapter: paths.adapter, manifest: "/etc/orrery/deployment" })).toMatchObject({
      ok: false,
      message: expect.stringContaining(".json"),
    });
    expect(r.updater.approve({ preview: "never-shown", ...paths })).toMatchObject({ ok: false });
    expect(r.approve).not.toHaveBeenCalled();
    expect(r.updater.approve({ preview, ...paths })).toEqual({ ok: true });
    expect(r.approve).toHaveBeenCalledExactlyOnceWith("lab", { ...paths, ...SERVER });

    const anonymous = rig({ approved: undefined });
    anonymous.state.connection = { epoch: 4, profile: "lab" };
    expect(anonymous.updater.approve({ preview: anonymous.preview(), ...paths })).toMatchObject({
      ok: false,
      message: expect.stringContaining("not identified itself"),
    });
  });

  it.each<[string, (r: ReturnType<typeof rig>) => void]>([
    ["another connection", (r) => (r.state.connection = { ...r.state.connection, epoch: 5 })],
    ["another host key", (r) => (r.state.connection = { ...r.state.connection, hostKey: "SHA256:zzz" })],
    ["another server version", (r) => (r.state.serverVersion = "0.7.2")],
    ["another hint", (r) => (r.state.declared = { ...deployment, manifest: "/etc/orrery/other.json" })],
  ])("refuses a preview once the server shows %s", async (_name, change) => {
    const r = rig();
    const preview = r.preview();
    change(r);
    expect(await r.updater.update({ preview })).toMatchObject({
      status: "unavailable",
      reason: expect.stringContaining("changed since this was shown"),
    });
    expect(r.updater.approve({ preview, ...paths })).toMatchObject({ ok: false });
    expect(r.run).not.toHaveBeenCalled();
  });

  it("remembers only the last few previews", async () => {
    const r = rig();
    const first = r.preview();
    for (let i = 0; i < 8; i++) r.preview();
    expect(await r.updater.update({ preview: first })).toMatchObject({ status: "unavailable" });
  });

  it("runs the approved updater once however often it is asked, and confirms with a fresh hello", async () => {
    const r = rig();
    const preview = r.preview();
    const first = r.updater.update({ preview });
    expect(r.updater.update({ preview })).toBe(first);
    expect(r.run).toHaveBeenCalledExactlyOnceWith(serverUpdateCommand(paths, "0.8.0", "0.7.1"), expect.any(Function));
    r.print("stdout", "/opt/orrery/releases/0.8.0");
    r.finish({ kind: "exited", code: 0 });
    expect(await first).toEqual({ status: "updated", version: "0.8.0" });
    expect(r.hello).toHaveBeenCalledOnce();
    expect(r.progress).toEqual([{ stream: "stdout", line: "/opt/orrery/releases/0.8.0" }]);
  });

  it("updates a Windows server with the app's own setup, with nothing on the server to approve", async () => {
    const root = "C:\\Users\\me\\AppData\\Local\\orrery-server";
    const r = rig({ windowsRoot: root, declared: undefined, approved: undefined });
    const preview = r.updater.read()!;
    expect(preview).toMatchObject({ windowsRoot: root });
    expect(preview.blocked).toBeUndefined();
    const pending = r.updater.update({ preview: preview.id });
    expect(r.windowsUpdate).toHaveBeenCalledExactlyOnceWith(root, "0.8.0", "0.7.1");
    expect(r.run).toHaveBeenCalledExactlyOnceWith(["powershell"], expect.any(Function), "the setup");
    r.print("stdout", 'orrery-setup: {"detail":"current -> v0.8.0","result":"changed","step":"select"}');
    r.print("stdout", "anything else");
    r.print("stderr", "#< CLIXML");
    r.print(
      "stdout",
      `orrery-setup: ${JSON.stringify({ done: true, root, command: `${root}\\orrery.cmd`, account: "PC\\me", version: "0.8.0", port: 6722 })}`,
    );
    r.finish({ kind: "exited", code: 0 });
    expect(await pending).toEqual({ status: "updated", version: "0.8.0" });
    expect(r.hello).toHaveBeenCalledOnce();
    expect(r.progress).toEqual([{ stream: "stdout", line: "select: current -> v0.8.0" }]);
  });

  it("says that it runs until it has an outcome (#2540)", async () => {
    const r = rig();
    expect(r.updater.busy).toBe(false);
    const outcome = r.updater.update({ preview: r.preview() });
    expect(r.updater.busy).toBe(true);
    r.finish({ kind: "refused", refusal: "auth-failed" });
    await outcome;
    expect(r.updater.busy).toBe(false);
  });

  it("holds a Windows server to the other rules, and reads a refusal and a lost session", async () => {
    const root = "C:\\orrery-server";
    expect(rig({ windowsRoot: root, serverVersion: "0.8.0" }).updater.read()!.blocked).toMatch(/already runs/);
    const busy = rig({ windowsRoot: root });
    const refused = busy.updater.update({ preview: busy.preview() });
    busy.print(
      "stdout",
      'orrery-setup: {"detail":"Daemon busy: execution. Nothing was cancelled","result":"refused","step":"admission"}',
    );
    busy.print("stdout", 'orrery-setup: {"detail":"as it was","result":"ok","step":"cleanup"}');
    busy.finish({ kind: "exited", code: 2 });
    expect(await refused).toMatchObject({ status: "work-running" });

    const lost = rig({
      windowsRoot: root,
      hellos: [async () => ({ orreryVersion: "0.7.1", workspaceId: WORKSPACE })],
    });
    const cut = lost.updater.update({ preview: lost.preview() });
    lost.finish({ kind: "refused", refusal: "unreachable" });
    expect(await cut).toMatchObject({ status: "unknown", reason: "connection-lost" });
  });

  it("finishes a Windows update whose session was lost before it calls the server updated", async () => {
    const root = "C:\\orrery-server";
    // The new release answers hello while it still takes no work, so hello alone is no proof.
    const cutOff = async () => {
      const r = rig({ windowsRoot: root });
      const outcome = r.updater.update({ preview: r.preview() });
      r.finish({ kind: "refused", refusal: "unreachable" });
      await vi.waitFor(() => expect(r.run).toHaveBeenCalledTimes(2));
      // The very update that was confirmed, against the release it left.
      expect(r.windowsUpdate.mock.calls).toEqual([
        [root, "0.8.0", "0.7.1"],
        [root, "0.8.0", "0.7.1"],
      ]);
      return { r, outcome };
    };
    const refuse = (r: ReturnType<typeof rig>, detail: string) => {
      r.print("stdout", `orrery-setup: ${JSON.stringify({ detail, result: "refused", step: "fence" })}`);
      r.finish({ kind: "exited", code: 2 });
    };
    const done = { done: true, root, command: `${root}\\orrery.cmd`, account: "PC\\me", version: "0.8.0", port: 6722 };

    // The lost session's script still holds the locks; the next try finishes what it left.
    const finished = await cutOff();
    refuse(finished.r, "Another setup, an update or an Orrery command is running on this server");
    await vi.waitFor(() => expect(finished.r.run).toHaveBeenCalledTimes(3));
    finished.r.print("stdout", `orrery-setup: ${JSON.stringify(done)}`);
    finished.r.finish({ kind: "exited", code: 0 });
    expect(await finished.outcome).toEqual({ status: "updated", version: "0.8.0" });

    // Nothing was left to finish.
    const already = await cutOff();
    refuse(already.r, "Already updated: it runs 0.8.0, and no update is pending. Nothing was changed.");
    expect(await already.outcome).toEqual({ status: "updated", version: "0.8.0" });

    // Another update is pending, and holds the server closed: hello still names the target.
    const moved = await cutOff();
    refuse(moved.r, "Server moved: it runs 0.8.0, not the 0.7.1 this update was confirmed against.");
    expect(await moved.outcome).toMatchObject({ status: "moved" });
    expect(moved.r.hello).toHaveBeenCalledOnce();

    // Lost again, or it could not be finished: never reported as updated.
    const again = await cutOff();
    again.r.finish({ kind: "refused", refusal: "unreachable" });
    expect(await again.outcome).toEqual({ status: "unknown", reason: "connection-lost", serverVersion: "0.8.0" });
    const wrong = await cutOff();
    refuse(wrong.r, "activation.json is not this setup's");
    expect(await wrong.outcome).toMatchObject({ status: "failed", restored: false });
  });

  it("waits out a restart, but never reports an update the server has not confirmed", async () => {
    const restarting = rig({
      hellos: [
        () => Promise.reject(new Error("restarting")),
        async () => ({ orreryVersion: "0.7.1", workspaceId: WORKSPACE }),
        async () => ({ orreryVersion: "0.8.0", workspaceId: WORKSPACE }),
      ],
    });
    const pending = restarting.updater.update({ preview: restarting.preview() });
    restarting.finish({ kind: "exited", code: 0 });
    expect(await pending).toEqual({ status: "updated", version: "0.8.0" });

    const stuck = rig({ hellos: [async () => ({ orreryVersion: "0.7.1", workspaceId: WORKSPACE })] });
    const never = stuck.updater.update({ preview: stuck.preview() });
    stuck.finish({ kind: "exited", code: 0 });
    expect(await never).toEqual({ status: "unknown", reason: "not-confirmed", serverVersion: "0.7.1" });
    expect(stuck.hello).toHaveBeenCalledTimes(3);

    // Another workspace answering is not this server confirming.
    const other = rig({ hellos: [async () => ({ orreryVersion: "0.8.0", workspaceId: "other" })] });
    const elsewhere = other.updater.update({ preview: other.preview() });
    other.finish({ kind: "exited", code: 0 });
    expect(await elsewhere).toEqual({ status: "unknown", reason: "not-confirmed" });

    // Nor is another server behind the same profile, before the hello...
    const moved = rig();
    const gone = moved.updater.update({ preview: moved.preview() });
    moved.state.connection = { ...moved.state.connection, hostKey: "SHA256:other" };
    moved.finish({ kind: "exited", code: 0 });
    expect(await gone).toEqual({ status: "unknown", reason: "not-confirmed" });
    expect(moved.hello).not.toHaveBeenCalled();

    // ...or while it was in flight.
    let swap: () => void = () => {};
    const racing = rig({
      hellos: [
        async () => {
          swap();
          return { orreryVersion: "0.8.0", workspaceId: WORKSPACE };
        },
      ],
    });
    swap = () => (racing.state.connection = { ...racing.state.connection, hostKey: "SHA256:other" });
    const raced = racing.updater.update({ preview: racing.preview() });
    racing.finish({ kind: "exited", code: 0 });
    expect(await raced).toEqual({ status: "unknown", reason: "not-confirmed" });
  });

  it("reports a session lost after the updater started as unknown, unless the server then confirms", async () => {
    const lost = rig({ hellos: [() => Promise.reject(new Error("down"))] });
    const pending = lost.updater.update({ preview: lost.preview() });
    lost.finish({ kind: "refused", refusal: "unreachable" });
    expect(await pending).toEqual({ status: "unknown", reason: "connection-lost" });

    const landed = rig();
    const done = landed.updater.update({ preview: landed.preview() });
    landed.finish({ kind: "signalled", signal: "SIGHUP" });
    expect(await done).toEqual({ status: "updated", version: "0.8.0" });
  });

  it("reads the outcome from the last lines it kept", async () => {
    const r = rig();
    const pending = r.updater.update({ preview: r.preview() });
    r.print("stderr", "orrery-release: Busy: update.lock; held by the timer");
    for (let i = 0; i < SERVER_UPDATE_MAX_LINES; i++) r.print("stdout", `line ${i}`);
    r.finish({ kind: "exited", code: 1 });
    // The lock line fell out of the bounded window, so the exit code speaks.
    expect(await pending).toEqual({ status: "failed", detail: "The updater exited with 1.", restored: false });
    expect(r.progress).toHaveLength(SERVER_UPDATE_MAX_LINES + 1);
  });

  it("reports a tunnel that cannot start the updater in the app's words, and rethrows anything else", async () => {
    const r = rig();
    r.run.mockImplementationOnce(() => {
      throw new TunnelRefusal("host-key-missing");
    });
    expect(await r.updater.update({ preview: r.preview() })).toEqual({
      status: "unreachable",
      refusal: "host-key-missing",
      message: new TunnelRefusal("host-key-missing").message,
    });
    r.run.mockImplementationOnce(() => undefined);
    expect(await r.updater.update({ preview: r.preview() })).toMatchObject({ status: "unavailable" });
    r.run.mockImplementationOnce(() => {
      throw new RemoteCommandRefused("A remote command word has unsupported characters");
    });
    expect(await r.updater.update({ preview: r.preview() })).toMatchObject({ status: "unavailable" });
    r.run.mockImplementationOnce(() => {
      throw new Error("bug");
    });
    await expect(r.updater.update({ preview: r.preview() })).rejects.toThrow("bug");
  });

  it("hangs up on quit, only while it runs, and stops waiting for confirmation", async () => {
    const r = rig({ hellos: [() => Promise.reject(new Error("down"))] });
    const pending = r.updater.update({ preview: r.preview() });
    r.updater.stop();
    expect(r.kill).toHaveBeenCalledOnce();
    r.finish({ kind: "signalled", signal: "SIGTERM" });
    expect(await pending).toEqual({ status: "unknown", reason: "connection-lost" });
    expect(r.hello).not.toHaveBeenCalled();
    r.updater.stop();
    expect(r.kill).toHaveBeenCalledOnce();
  });
});
