/**
 * Enrolling a delegation remote with the host keys this computer's tailnet advertises (#1229),
 * as Config › Remote daemons asks main to: every refusal comes before the daemon is asked to
 * enroll anything, the advertised fingerprints are what it is asked to pin, and a connection
 * that changed while the tailnet was read stops the request. A remote that no longer has the
 * binding the person reviewed is refused before the tailnet is read or the daemon asked.
 */
import { generateKeyPairSync } from "node:crypto";
import { describe, expect, it, vi } from "vitest";
import type { RemotesEnrollParams, RemoteView } from "@orrery/protocol";
import { hostKeyFingerprint, parseTailnetStatus, type TailnetRead } from "@orrery/protocol/tailnet";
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

const REVIEWED = `sha256:${"a".repeat(64)}`;
const CHANGED = `sha256:${"b".repeat(64)}`;

function deps(
  read: TailnetRead,
  over: {
    enabled?: boolean;
    resolved?: RemoteView;
    binding?: string;
    missing?: boolean;
    assertCurrent?: () => void;
    /** The node the daemon says the remote is bound to (`remotes.tailnetBinding`). */
    bound?: { node: string; name: string };
  } = {},
) {
  const enroll = vi.fn(async (params: RemotesEnrollParams) => ({
    remote: remote({ pinned: params.hostKeys ?? [] }),
    warnings: [],
  }));
  const reads = vi.fn(async () => read);
  return {
    enroll,
    reads,
    deps: {
      enabled: over.enabled ?? true,
      read: reads,
      binding: async (id: string) => {
        if (over.missing) throw new Error(`No remotes[] entry in the active configuration has id ${id}.`);
        return {
          remote: over.resolved ?? remote(),
          binding: over.binding ?? REVIEWED,
          ...(over.bound ? { tailnet: over.bound } : {}),
        };
      },
      enroll,
      assertCurrent: over.assertCurrent ?? (() => {}),
    },
  };
}

const otherKey = ed25519Key();

describe("enrollFromTailnet for a remote bound to a tailnet node (#1229)", () => {
  const bound = { node: "nBuild1", name: "build-1.example-tailnet.ts.net" };

  it("reads the keys of the bound node after it was renamed, though its old name finds nothing", async () => {
    const { deps: d, enroll } = deps(
      tailnet([peer({ DNSName: "renamed.example-tailnet.ts.net.", HostName: "renamed", sshHostKeys: [buildKey] })]),
      { bound },
    );
    const result = await enrollFromTailnet({ id: "build-box", expect: REVIEWED }, d);
    expect(enroll.mock.calls[0]![0].hostKeys).toEqual([hostKeyFingerprint(buildKey)]);
    expect(result.advertised.machine).toBe("renamed.example-tailnet.ts.net");
  });

  it("never reads the keys of another machine that now holds the old name", async () => {
    // The old name is reused by nImpostor; the bound node is still there under a new name.
    const { deps: d, enroll } = deps(
      tailnet([
        peer({ ID: "nImpostor", sshHostKeys: [otherKey] }),
        peer({ DNSName: "moved.example-tailnet.ts.net.", HostName: "moved", sshHostKeys: [buildKey] }),
      ]),
      { bound },
    );
    await enrollFromTailnet({ id: "build-box", expect: REVIEWED }, d);
    expect(enroll.mock.calls[0]![0].hostKeys).toEqual([hostKeyFingerprint(buildKey)]);
  });

  it("refuses before enrollment when the bound node left, even though a machine holds its name", async () => {
    const { deps: d, enroll } = deps(tailnet([peer({ ID: "nImpostor", sshHostKeys: [otherKey] })]), { bound });
    await expect(enrollFromTailnet({ id: "build-box", expect: REVIEWED }, d)).rejects.toMatchObject({
      error: { code: "DELEGATION_REFUSED", message: expect.stringMatching(/the machine remote build-box is bound to/) },
    });
    expect(enroll).not.toHaveBeenCalled();
  });

  it("keeps the name lookup for an unbound remote", async () => {
    const { deps: d, enroll } = deps(tailnet([peer({ ID: "nOther", sshHostKeys: [otherKey] })]));
    await enrollFromTailnet({ id: "build-box", expect: REVIEWED }, d);
    expect(enroll.mock.calls[0]![0].hostKeys).toEqual([hostKeyFingerprint(otherKey)]);
  });
});

describe("enrollFromTailnet (#1229)", () => {
  it("enrolls the reviewed remote with the fingerprints its host advertises, holding the daemon to the same binding", async () => {
    const { deps: d, enroll } = deps(tailnet([peer({ sshHostKeys: [buildKey] })]));
    const result = await enrollFromTailnet({ id: "build-box", expect: REVIEWED }, d);
    expect(enroll).toHaveBeenCalledWith({
      id: "build-box",
      expect: REVIEWED,
      hostKeys: [hostKeyFingerprint(buildKey)],
      jumpHostKeys: [],
    });
    expect(result.advertised).toEqual({
      machine: "build-1.example-tailnet.ts.net",
      fingerprints: [hostKeyFingerprint(buildKey)],
    });
  });

  it("passes a pasted credential through, and takes neither host keys from the renderer nor a request without a binding", async () => {
    const { deps: d, enroll } = deps(tailnet([peer({ sshHostKeys: [buildKey] })]));
    await enrollFromTailnet({ id: "build-box", expect: REVIEWED, credential: "orca1.token" }, d);
    expect(enroll.mock.calls[0]![0]).toMatchObject({ credential: "orca1.token" });
    await expect(enrollFromTailnet({ id: "build-box", expect: REVIEWED, hostKeys: ["SHA256:x"] }, d)).rejects.toThrow(
      /not valid/,
    );
    await expect(enrollFromTailnet({ id: "build-box" }, d)).rejects.toThrow(/not valid/);
    expect(enroll).toHaveBeenCalledTimes(1);
  });

  it("is inert when the remote changed since it was reviewed: no tailnet read, no enrollment", async () => {
    // The same id now points at another machine: the advertised keys are never looked up for it,
    // and the pasted credential is never handed to the daemon.
    const {
      deps: d,
      enroll,
      reads,
    } = deps(tailnet([peer({ sshHostKeys: [buildKey] })]), {
      resolved: remote({ destination: "ci@other-box" }),
      binding: CHANGED,
    });
    await expect(
      enrollFromTailnet({ id: "build-box", expect: REVIEWED, credential: "orca1.token" }, d),
    ).rejects.toMatchObject({
      error: { code: "DELEGATION_REFUSED", details: { reason: "remote-changed" } },
    });
    expect(reads).not.toHaveBeenCalled();
    expect(enroll).not.toHaveBeenCalled();
  });

  it.each([
    [
      "the flag is off",
      { enabled: false },
      tailnet([peer({ sshHostKeys: [buildKey] })]),
      /turned off\. Turn on Tailnet hosts/,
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
    await expect(enrollFromTailnet({ id: "build-box", expect: REVIEWED }, d)).rejects.toMatchObject({
      error: { code: "DELEGATION_REFUSED", message: expect.stringMatching(message) },
    });
    expect(enroll).not.toHaveBeenCalled();
  });

  it("refuses a remote that is no longer configured, without reading the tailnet", async () => {
    const { deps: d, enroll, reads } = deps(tailnet([peer({ sshHostKeys: [buildKey] })]), { missing: true });
    await expect(enrollFromTailnet({ id: "build-box", expect: REVIEWED }, d)).rejects.toThrow(/No remotes\[\] entry/);
    expect(reads).not.toHaveBeenCalled();
    expect(enroll).not.toHaveBeenCalled();
  });

  it("stops when the connection changed while the tailnet was read", async () => {
    let calls = 0;
    const { deps: d, enroll } = deps(tailnet([peer({ sshHostKeys: [buildKey] })]), {
      assertCurrent: () => {
        if (++calls === 2) throw new Error("The connection changed.");
      },
    });
    await expect(enrollFromTailnet({ id: "build-box", expect: REVIEWED }, d)).rejects.toThrow(/connection changed/);
    expect(enroll).not.toHaveBeenCalled();
  });
});
