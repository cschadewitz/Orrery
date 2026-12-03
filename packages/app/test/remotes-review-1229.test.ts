/**
 * The app reviews a remote through `remotes.tailnetBinding` (#1229, 2.21), which names the node a
 * bound remote is bound to, and falls back to `remotes.binding` only on a daemon that does not
 * know the method (one that has no bound remotes). Any other failure is not a fallback.
 */
import { describe, expect, it, vi } from "vitest";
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
