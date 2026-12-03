/**
 * Enrolling a delegation remote with the host keys this computer's tailnet advertises (#1229),
 * as Config › Remote daemons asks main to: every refusal comes before the daemon is asked to
 * enroll anything, the advertised fingerprints are what it is asked to pin, and a connection
 * that changed while the tailnet was read stops the request.
 */
import { generateKeyPairSync } from "node:crypto";
import { describe, expect, it, vi } from "vitest";
import type { RemotesEnrollParams, RemotesListResult, RemoteView } from "@orca/protocol";
import { hostKeyFingerprint, parseTailnetStatus, type TailnetRead } from "@orca/protocol/tailnet";
import { enrollFromTailnet } from "../src/main/remote-tailnet-enroll.js";

function ed25519Key(): string {
  const { publicKey } = generateKeyPairSync("ed25519");
  const raw = Buffer.from(publicKey.export({ format: "jwk" }).x!, "base64url");
  const field = (bytes: Buffer) => Buffer.concat([Buffer.from([0, 0, 0, bytes.length]), bytes]);
  return `ssh-ed25519 ${Buffer.concat([field(Buffer.from("ssh-ed25519")), field(raw)]).toString("base64")}`;
}
const buildKey = ed25519Key();

const peer = (overrides: Record<string, unknown>) => ({
  ID: "nBuild1",
  HostName: "build-1",
  DNSName: "build-1.example-tailnet.ts.net.",
  OS: "linux",
  Online: true,
  TailscaleIPs: ["100.101.102.103"],
  ...overrides,
});
const tailnet = (peers: Record<string, unknown>[]): TailnetRead =>
  parseTailnetStatus(
    JSON.stringify({
      BackendState: "Running",
      Self: { ID: "nSelf", DNSName: "laptop.example-tailnet.ts.net." },
      Peer: Object.fromEntries(peers.map((entry, index) => [`nodekey:${index}`, entry])),
    }),
  );

const remote = (over: Partial<RemoteView> = {}): RemoteView => ({
  id: "build-box",
  name: "Build box",
  destination: "ci@build-1",
  workflows: ["build"],
  pinned: [],
  jumpPinned: [],
  credentialSaved: false,
  enrollment: { state: "none" },
  ...over,
});

function deps(read: TailnetRead, over: { enabled?: boolean; remotes?: RemoteView[]; assertCurrent?: () => void } = {}) {
  const enroll = vi.fn(async (params: RemotesEnrollParams) => ({
    remote: remote({ pinned: params.hostKeys ?? [] }),
    warnings: [],
  }));
  return {
    enroll,
    deps: {
      enabled: over.enabled ?? true,
      read: async () => read,
      list: async (): Promise<RemotesListResult> => ({ remotes: over.remotes ?? [remote()], canIssue: true }),
      enroll,
      assertCurrent: over.assertCurrent ?? (() => {}),
    },
  };
}

describe("enrollFromTailnet (#1229)", () => {
  it("enrolls with the fingerprints the remote's host advertises, and says which machine they came from", async () => {
    const { deps: d, enroll } = deps(tailnet([peer({ sshHostKeys: [buildKey] })]));
    const result = await enrollFromTailnet({ id: "build-box" }, d);
    expect(enroll).toHaveBeenCalledWith({
      id: "build-box",
      hostKeys: [hostKeyFingerprint(buildKey)],
      jumpHostKeys: [],
    });
    expect(result.advertised).toEqual({
      machine: "build-1.example-tailnet.ts.net",
      fingerprints: [hostKeyFingerprint(buildKey)],
    });
  });

  it("passes a pasted credential and a rotate through, and never host keys from the renderer", async () => {
    const { deps: d, enroll } = deps(tailnet([peer({ sshHostKeys: [buildKey] })]));
    await enrollFromTailnet({ id: "build-box", credential: "orca1.token" }, d);
    expect(enroll.mock.calls[0]![0]).toMatchObject({ credential: "orca1.token" });
    await expect(enrollFromTailnet({ id: "build-box", hostKeys: ["SHA256:x"] }, d)).rejects.toThrow(/not valid/);
    expect(enroll).toHaveBeenCalledTimes(1);
  });

  it.each([
    [
      "the flag is off",
      { enabled: false },
      tailnet([peer({ sshHostKeys: [buildKey] })]),
      /not available in this build/,
    ],
    [
      "the remote is not configured",
      { remotes: [] },
      tailnet([peer({ sshHostKeys: [buildKey] })]),
      /No remote called build-box/,
    ],
    ["Tailscale is not running here", {}, { state: "stopped" as const }, /Tailscale is not installed, running/],
    [
      "its host is not on the tailnet",
      {},
      tailnet([peer({ DNSName: "other.example-tailnet.ts.net.", sshHostKeys: [buildKey] })]),
      /not a single machine on this computer's tailnet/,
    ],
    ["its host advertises no keys", {}, tailnet([peer({})]), /advertises no SSH host keys/],
    [
      "its host is shared in",
      {},
      tailnet([peer({ AltSharerUserID: 4, sshHostKeys: [buildKey] })]),
      /shared in from another tailnet/,
    ],
  ])("refuses, without asking the daemon to enroll, when %s", async (_, over, read, message) => {
    const { deps: d, enroll } = deps(read, over);
    await expect(enrollFromTailnet({ id: "build-box" }, d)).rejects.toMatchObject({
      error: { code: "DELEGATION_REFUSED", message: expect.stringMatching(message) },
    });
    expect(enroll).not.toHaveBeenCalled();
  });

  it("stops when the connection changed while the tailnet was read", async () => {
    let calls = 0;
    const { deps: d, enroll } = deps(tailnet([peer({ sshHostKeys: [buildKey] })]), {
      assertCurrent: () => {
        if (++calls === 2) throw new Error("The connection changed.");
      },
    });
    await expect(enrollFromTailnet({ id: "build-box" }, d)).rejects.toThrow(/connection changed/);
    expect(enroll).not.toHaveBeenCalled();
  });
});
