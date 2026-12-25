/** Execute the actual CommonJS preload against Electron's IPC boundary. */
import { readFileSync } from "node:fs";
import { runInNewContext } from "node:vm";
import { EventEmitter } from "node:events";
import { stripTypeScriptTypes } from "node:module";
import { expect, it, vi } from "vitest";
import type { OrreryBridge } from "../src/bridge.js";

it("strips Electron events from onShow and preserves explicit epoch fencing", async () => {
  const events = new EventEmitter();
  const invoke = vi.fn(async () => ({ ok: true, result: {} }));
  let epoch = 0;
  let bridge!: OrreryBridge;
  const source = readFileSync(new URL("../src/preload/index.cts", import.meta.url), "utf8");
  // Lower the single CommonJS import assignment; all other imports are type-only.
  // Use Node's stable strip mode (transform mode is no longer in Node 26's API).
  const compiled = stripTypeScriptTypes(
    source.replace('import electron = require("electron");', 'const electron = require("electron");'),
  );
  runInNewContext(compiled, {
    exports: {},
    process: { platform: "darwin" },
    require: () => ({
      ipcRenderer: Object.assign(events, { sendSync: () => ({ epoch }), invoke, send: vi.fn() }),
      contextBridge: {
        exposeInMainWorld: (_name: string, value: OrreryBridge) => {
          bridge = value;
        },
      },
    }),
  });
  const show = vi.fn();
  const unsubscribe = bridge.daemonConnection!.onShow(show);
  events.emit("orrery:daemon.show", { sender: "raw Electron event" }, null, 3);
  expect(show).toHaveBeenCalledExactlyOnceWith();
  unsubscribe();
  events.emit("orrery:daemon.show", {});
  expect(show).toHaveBeenCalledOnce();
  epoch = 1;
  expect(bridge.daemonConnection!.read().epoch).toBe(1);
  bridge.daemonConnection!.activate(1);
  await bridge.runs.list();
  expect(invoke).toHaveBeenLastCalledWith("orrery:runs.list", {}, 1);
  await bridge.guidedLaunch!.recover({ id: "opaque-main-handle", action: "inspect" });
  expect(invoke).toHaveBeenLastCalledWith(
    "orrery:guidedLaunch.recover",
    { id: "opaque-main-handle", action: "inspect" },
    1,
  );
  const notification = vi.fn();
  bridge.notifications.subscribe(notification);
  events.emit("orrery:notification", {}, { method: "old" }, 0);
  expect(notification).not.toHaveBeenCalled();
  events.emit("orrery:notification", {}, { method: "current" }, 1);
  expect(notification).toHaveBeenCalledExactlyOnceWith({ method: "current" });
  // The connection a sheet was opened on goes beside the params, never in them (#2446).
  await bridge.config.set({ document: "config", expectedRevision: "r", edits: [] }, "opened-on");
  expect(invoke).toHaveBeenLastCalledWith(
    "orrery:config.set",
    { document: "config", expectedRevision: "r", edits: [] },
    1,
    "opened-on",
  );
  await bridge.workflowDrafts!.call("workflowDrafts.listNew", {}, "opened-on");
  expect(invoke).toHaveBeenLastCalledWith(
    "orrery:workflowDrafts",
    { method: "workflowDrafts.listNew", params: {} },
    1,
    "opened-on",
  );
  // A push informs the boundary, but cannot activate old drafts on the new daemon.
  events.emit("orrery:daemon.target", {}, { epoch: 2 });
  await bridge.runs.list();
  expect(invoke).toHaveBeenLastCalledWith("orrery:runs.list", {}, 1);
  await bridge.guidedLaunch!.snapshot();
  expect(invoke).toHaveBeenLastCalledWith("orrery:guidedLaunch.snapshot", undefined, 1);
  await bridge.firstRun!.status();
  expect(invoke).toHaveBeenLastCalledWith("orrery:workspace.firstRun.status", undefined, 1);
  await bridge.firstRun!.choose();
  expect(invoke).toHaveBeenLastCalledWith("orrery:workspace.firstRun.choose", undefined, 1);
  await bridge.firstRun!.prepare("opaque-review");
  expect(invoke).toHaveBeenLastCalledWith("orrery:workspace.firstRun.prepare", "opaque-review", 1);
  await bridge.firstRun!.connect();
  expect(invoke).toHaveBeenLastCalledWith("orrery:workspace.firstRun.connect", undefined, 1);
  await bridge.firstRun!.prepareRecovery!();
  expect(invoke).toHaveBeenLastCalledWith("orrery:workspace.firstRun.prepareRecovery", undefined, 1);
  await bridge.firstRun!.reconcileRecovery!("opaque-recovery-review");
  expect(invoke).toHaveBeenLastCalledWith("orrery:workspace.firstRun.reconcileRecovery", "opaque-recovery-review", 1);
  await bridge.firstRun!.endPreviousSession!("opaque-previous-attempt");
  expect(invoke).toHaveBeenLastCalledWith("orrery:workspace.firstRun.endPreviousSession", "opaque-previous-attempt", 1);
  await bridge.firstRun!.reviewConfiguration!();
  expect(invoke).toHaveBeenLastCalledWith("orrery:workspace.firstRun.reviewConfiguration", undefined, 1);
  await bridge.firstRun!.cancelConfigurationReview!();
  expect(invoke).toHaveBeenLastCalledWith("orrery:workspace.firstRun.cancelConfigurationReview", undefined, 1);
  await bridge.firstRun!.bindConfiguration!("opaque-config-review");
  expect(invoke).toHaveBeenLastCalledWith("orrery:workspace.firstRun.bindConfiguration", "opaque-config-review", 1);
  await bridge.templates!.call("templates.get", {});
  expect(invoke).toHaveBeenLastCalledWith("orrery:templates", { method: "templates.get", params: {} }, 1);
  const params = {
    target: {
      workspaceId: "11111111-1111-4111-8111-111111111111",
      instanceId: "22222222-2222-4222-8222-222222222222",
    },
    handle: "33333333-3333-4333-8333-333333333333",
  };
  expect(Object.keys(bridge.scopedPermissions!)).toEqual(["call"]);
  // A target notification above did not activate epoch 2. Opaque review commands
  // retain the same explicit target fence as every other authenticated RPC.
  await bridge.scopedPermissions!.call("scopedPermissions.inspect", params);
  expect(invoke).toHaveBeenLastCalledWith(
    "orrery:scopedPermissions",
    { method: "scopedPermissions.inspect", params },
    1,
  );
  await bridge.daemonConnection!.connect(null);
  expect(invoke).toHaveBeenLastCalledWith("orrery:daemon.connect", null, 1);
  bridge.daemonConnection!.activate(2);
  await bridge.scopedPermissions!.call("scopedPermissions.cancel", params);
  expect(invoke).toHaveBeenLastCalledWith(
    "orrery:scopedPermissions",
    { method: "scopedPermissions.cancel", params },
    2,
  );
  // The Machines surface (#882): watching is a main-process choice, never a write to a daemon,
  // and a pushed snapshot reaches the listener without Electron's event.
  await bridge.daemonConnection!.fleet!.watch("build-box", true);
  expect(invoke).toHaveBeenLastCalledWith("orrery:fleet.watch", "build-box", true);
  const machines = vi.fn();
  const stop = bridge.daemonConnection!.fleet!.subscribe(machines);
  events.emit("orrery:fleet", { sender: "raw Electron event" }, { machines: [] }, 2);
  expect(machines).toHaveBeenCalledExactlyOnceWith({ machines: [] });
  stop();
  events.emit("orrery:fleet", {}, { machines: [] }, 2);
  expect(machines).toHaveBeenCalledOnce();
});
