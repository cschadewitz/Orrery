/**
 * A server in Orrery's container image, seen by the app (#2380): the real `DaemonClient` asks a
 * real daemon's `hello` with the offer the app sends, and the connection machine shows the image.
 */
import { afterAll, beforeAll, expect, it } from "vitest";
import { HELLO_METHOD } from "@orrery/protocol";
import { hello, startDaemon, type DaemonHandle } from "@orrery/daemon";
import type { ConnectionSnapshot } from "../src/bridge.js";
import { DaemonClient } from "../src/client/daemon-client.js";
import { ConnectionMachine } from "../src/main/connection-state.js";

const digest = `sha256:${"ab".repeat(32)}`;
let d: DaemonHandle;
beforeAll(async () => {
  d = await startDaemon({
    orreryVersion: "container-fixture",
    capabilities: ["runs.read"],
    auth: { mode: "loopback-unauthenticated" },
    methods: { [HELLO_METHOD]: hello },
    deployment: { kind: "container", image: `ghcr.io/example/orrery-server:0.11.0@${digest}`, digest },
  });
});
afterAll(async () => {
  await d.close();
});

it("the app learns that a server runs in a container", async () => {
  const snapshots: ConnectionSnapshot[] = [];
  const machine = new ConnectionMachine({
    hello: () => new DaemonClient(d.url).hello("orrery-app/test"),
    onChange: (s) => snapshots.push(s),
    quietMs: 0,
  });
  machine.acceptHello(await new DaemonClient(d.url).hello("orrery-app/test"));
  machine.linkChanged("live");
  expect(snapshots.at(-1)).toMatchObject({
    state: "live",
    containerServer: { image: "ghcr.io/example/orrery-server:0.11.0", digest },
  });
  machine.close();
});
