/**
 * The app reviews a remote through `remotes.tailnetBinding` (#1229, 2.21), which names the node a
 * bound remote is bound to, and falls back to `remotes.binding` only on a daemon that does not
 * know the method (one that has no bound remotes). Any other failure is not a fallback.
 */
import { afterAll, describe, expect, it, vi } from "vitest";
import {
  HELLO_METHOD,
  REMOTES_BINDING_METHOD,
  REMOTES_TAILNET_BINDING_METHOD,
  RemotesBindingParamsSchema,
} from "@orrery/protocol";
import { hello, startDaemon, type DaemonHandle, type MethodTable } from "@orrery/daemon";
import { DaemonClient, DaemonClientError } from "../src/client/daemon-client.js";

const view = { remote: { id: "build-box" }, binding: `sha256:${"a".repeat(64)}` };

function fake(tailnetBinding: () => Promise<unknown>) {
  const remotesBinding = vi.fn(async () => view);
  const client = { remotesTailnetBinding: vi.fn(tailnetBinding), remotesBinding };
  return { client, review: () => DaemonClient.prototype.remotesReview.call(client as never, { id: "build-box" }) };
}

describe("remotesReview (#1229)", () => {
  it("uses remotes.tailnetBinding, with the node", async () => {
    const { client, review } = fake(async () => ({ ...view, tailnet: { node: "nBuild1", name: "build-1" } }));
    await expect(review()).resolves.toMatchObject({ tailnet: { node: "nBuild1" } });
    expect(client.remotesBinding).not.toHaveBeenCalled();
  });

  it("falls back to remotes.binding only on a daemon that does not know the method", async () => {
    const unknown = fake(async () => {
      throw new DaemonClientError({ code: "PROTOCOL_METHOD", message: "unknown method 'remotes.tailnetBinding'" });
    });
    await expect(unknown.review()).resolves.toEqual(view);
    const refused = fake(async () => {
      throw new DaemonClientError({ code: "CONFIG_INVALID", message: "No remotes[] entry" });
    });
    await expect(refused.review()).rejects.toThrow(/No remotes/);
    expect(refused.client.remotesBinding).not.toHaveBeenCalled();
  });
});

describe("remotesReview over a real connection (#1229)", () => {
  const remote = {
    id: "build-box",
    name: "Build box",
    destination: "ci@build-1",
    workflows: ["build"],
    pinned: [],
    jumpPinned: [],
    credentialSaved: false,
    enrollment: { state: "none" as const },
  };
  const tailnet = { node: "nBuild1", name: "build-1.example-tailnet.ts.net" };
  const binding: MethodTable[string] = {
    params: RemotesBindingParamsSchema,
    handle: () => ({ remote, binding: view.binding }),
  };
  const daemons: DaemonHandle[] = [];
  const start = async (methods: MethodTable) => {
    const d = await startDaemon({
      orreryVersion: "0.1.0-test",
      capabilities: ["runs.read"],
      auth: { mode: "loopback-unauthenticated" },
      methods: { [HELLO_METHOD]: hello, ...methods },
    });
    daemons.push(d);
    return new DaemonClient(d.url);
  };
  afterAll(async () => {
    for (const d of daemons) await d.close();
  });

  it("reads the bound node from a daemon that answers remotes.tailnetBinding", async () => {
    const client = await start({
      [REMOTES_BINDING_METHOD]: binding,
      [REMOTES_TAILNET_BINDING_METHOD]: {
        params: RemotesBindingParamsSchema,
        handle: () => ({ remote, binding: view.binding, tailnet }),
      },
    });
    expect(await client.remotesReview({ id: "build-box" })).toEqual({ remote, binding: view.binding, tailnet });
  });

  it("reads remotes.binding from a daemon that does not know remotes.tailnetBinding", async () => {
    const client = await start({ [REMOTES_BINDING_METHOD]: binding });
    expect(await client.remotesReview({ id: "build-box" })).toEqual({ remote, binding: view.binding });
  });
});
