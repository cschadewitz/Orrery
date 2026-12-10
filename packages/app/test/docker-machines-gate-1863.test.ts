/**
 * #1863: main's flag gates on saved HTTPS connections and Add a machine's Docker path, and the
 * preload that exposes them. Saved HTTPS connection IPC refuses with neither flag; the Docker
 * path reaches the renderer only with the incubating `docker-images` flag, never with the
 * experimental `tailnet-hosts` flag alone (which an owner can turn on in Settings).
 */
import { readFileSync } from "node:fs";
import { runInNewContext } from "node:vm";
import { EventEmitter } from "node:events";
import { stripTypeScriptTypes } from "node:module";
import { describe, expect, it, vi } from "vitest";
import type { OrreryBridge } from "../src/bridge.js";
import { ConnectionRefusal } from "../src/main/connection-target.js";
import { connectionOffers, whileHttpsConnectionsOffered } from "../src/main/https-gate.js";

describe("main's gates", () => {
  it("refuses saved HTTPS connection operations with neither flag, and runs them with either", () => {
    const run = vi.fn(() => "ran");
    expect(() => whileHttpsConnectionsOffered(run, { env: {} })).toThrow(ConnectionRefusal);
    expect(() => whileHttpsConnectionsOffered(run, { env: {} })).toThrow(/tailnet-hosts or docker-images flag/);
    expect(run).not.toHaveBeenCalled();
    expect(whileHttpsConnectionsOffered(run, { env: { ORRERY_EXPERIMENTAL: "tailnet-hosts" } })).toBe("ran");
    expect(whileHttpsConnectionsOffered(run, { env: { ORRERY_INCUBATING: "docker-images" } })).toBe("ran");
  });

  it("offers the Docker path only with docker-images", () => {
    expect(connectionOffers({ env: {} })).toEqual({ https: false, docker: false });
    expect(connectionOffers({ env: {}, optIns: { "tailnet-hosts": true } })).toEqual({ https: true, docker: false });
    expect(connectionOffers({ env: {}, optIns: { "docker-images": true } })).toEqual({ https: false, docker: false });
    expect(connectionOffers({ env: { ORRERY_INCUBATING: "docker-images" } })).toEqual({ https: true, docker: true });
  });
});

/** The real preload, with main's synchronous answers per channel. */
function preload(answers: Record<string, unknown>): OrreryBridge {
  let bridge!: OrreryBridge;
  const source = readFileSync(new URL("../src/preload/index.cts", import.meta.url), "utf8");
  const compiled = stripTypeScriptTypes(
    source.replace('import electron = require("electron");', 'const electron = require("electron");'),
  );
  runInNewContext(compiled, {
    exports: {},
    process: { platform: "linux" },
    require: () => ({
      ipcRenderer: Object.assign(new EventEmitter(), {
        sendSync: (channel: string) => (channel in answers ? answers[channel] : { epoch: 0 }),
        invoke: vi.fn(async () => ({ ok: true, result: {} })),
        send: vi.fn(),
      }),
      contextBridge: {
        exposeInMainWorld: (_name: string, value: OrreryBridge) => {
          bridge = value;
        },
      },
    }),
  });
  return bridge;
}

describe("the preload", () => {
  it("exposes saved HTTPS connections without the Docker path under tailnet-hosts alone", () => {
    const connection = preload({
      "orrery:profiles.tailnetHosts": true,
      "orrery:https.enabled": true,
      "orrery:docker.enabled": false,
    }).daemonConnection!;
    expect(connection.https).toBeDefined();
    expect(connection.dockerMachines).toBeUndefined();
  });

  it("exposes both under docker-images, and neither with no flag", () => {
    const docker = preload({ "orrery:https.enabled": true, "orrery:docker.enabled": true }).daemonConnection!;
    expect(docker.https).toBeDefined();
    expect(docker.dockerMachines).toBe(true);
    const none = preload({ "orrery:https.enabled": false, "orrery:docker.enabled": false }).daemonConnection!;
    expect(none.https).toBeUndefined();
    expect(none.dockerMachines).toBeUndefined();
  });
});
