/**
 * Enroll a delegation remote with the host keys this computer's tailnet advertises (#1229), for
 * Config › Remote daemons: the app's side of `orrery remote enroll <id> --tailnet`.
 *
 * The request carries the binding of the remote the person reviewed (`remotes.binding`'s, as
 * `expect`). Main reads the remote again on the connection the request was made on, and refuses
 * when it no longer has that binding: the advertised keys are only ever read for the machine
 * that was reviewed. It refuses, before the daemon is asked to enroll anything, when the
 * `tailnet-hosts` flag is off, the remote is gone or changed, Tailscale is not running here,
 * the remote's host is not a single machine on this tailnet, it was shared in from another
 * tailnet, or it advertises no host keys. Otherwise the advertised fingerprints go to
 * `remotes.enroll` as the host keys, with the same `expect`: the daemon checks the binding
 * again before it contacts anything, and checks the key its server presents against them (and
 * any key already pinned), refusing on a mismatch as for a typed fingerprint.
 *
 * Electron-free, so each refusal is a plain test.
 */
import { z } from "zod";
import type { RemotesBindingResult, RemotesEnrollParams, RemotesEnrollResult } from "@orrery/protocol";
import { advertisedEnrollmentKeys, type TailnetRead } from "@orrery/protocol/tailnet";
import { DaemonClientError } from "../client/daemon-client.js";

/** What the renderer sends: everything `remotes.enroll` takes except the host keys, and the binding. */
export const TailnetEnrollParamsSchema = z
  .object({
    id: z.string().min(1).max(200),
    /** The binding of the remote the person reviewed. Required: nothing is enrolled without one. */
    expect: z.string().regex(/^sha256:[0-9a-f]{64}$/),
    jumpHostKeys: z.array(z.string().trim().min(1).max(100)).max(8).default([]),
    credential: z.string().max(4096).optional(),
    rotate: z.boolean().optional(),
  })
  .strict()
  .refine((p) => !(p.credential !== undefined && p.rotate), {
    message: "rotate asks the remote to issue a credential; it cannot be combined with a saved one",
    path: ["rotate"],
  });
export type TailnetEnrollParams = z.input<typeof TailnetEnrollParamsSchema>;

/** The daemon's answer, and the keys the tailnet advertised that it was enrolled with. */
export interface TailnetEnrollResult extends RemotesEnrollResult {
  advertised: { machine: string; fingerprints: string[] };
}

export interface TailnetEnrollDeps {
  /** The `tailnet-hosts` flag, as main reads it. */
  enabled: boolean;
  /** One read of this computer's tailnet (`readTailnet`). */
  read: () => Promise<TailnetRead>;
  /**
   * The connection's daemon, captured once for the whole request: `remotes.tailnetBinding`, or
   * `remotes.binding` on a daemon without it (which cannot have a bound remote). `tailnet` is the
   * node a bound remote is bound to: its keys are read for that node only.
   */
  binding: (id: string) => Promise<RemotesBindingResult & { tailnet?: { node: string; name: string } | undefined }>;
  enroll: (params: RemotesEnrollParams) => Promise<RemotesEnrollResult>;
  /** Throws when the connection the request was made on is no longer the current one. */
  assertCurrent: () => void;
}

const refuse = (message: string, reason?: string) =>
  new DaemonClientError({ code: "DELEGATION_REFUSED", message, ...(reason ? { details: { reason } } : {}) });

export async function enrollFromTailnet(raw: unknown, deps: TailnetEnrollDeps): Promise<TailnetEnrollResult> {
  if (!deps.enabled)
    throw refuse(
      "Enrolling from your tailnet is turned off. Turn on Tailnet hosts under Config, App preferences, and restart the app.",
    );
  const parsed = TailnetEnrollParamsSchema.safeParse(raw);
  if (!parsed.success) throw refuse("That enrollment request is not valid.");
  const params = parsed.data;
  const { remote, binding, tailnet } = await deps.binding(params.id);
  deps.assertCurrent();
  if (binding !== params.expect)
    throw refuse(
      `Remote ${remote.id} changed since you reviewed it. Nothing was sent to it; review it again and enroll.`,
      "remote-changed",
    );
  const read = await deps.read();
  deps.assertCurrent();
  if (read.state !== "running")
    throw refuse("Tailscale is not installed, running and signed in on this computer, so it advertises no host keys.");
  // A bound remote's keys come from the node the daemon dials, never from whatever machine its
  // name finds now (#1229).
  const found = advertisedEnrollmentKeys(read.snapshot, tailnet?.name ?? remote.destination, tailnet?.node);
  if (!found.ok) {
    const instead = "Enter its host key fingerprint instead.";
    throw refuse(
      found.reason === "unknown"
        ? tailnet
          ? `${tailnet.name}, the machine remote ${remote.id} is bound to, is not on this computer's tailnet. ${instead}`
          : `${found.host} is not a single machine on this computer's tailnet. ${instead}`
        : found.reason === "shared-in"
          ? `${found.host} is shared in from another tailnet, which your tailnet does not vouch for. ${instead}`
          : `${found.host} advertises no SSH host keys on your tailnet (it does not run Tailscale SSH). ${instead}`,
    );
  }
  const result = await deps.enroll({
    id: remote.id,
    expect: params.expect,
    hostKeys: found.fingerprints,
    jumpHostKeys: params.jumpHostKeys,
    ...(params.credential !== undefined ? { credential: params.credential } : {}),
    ...(params.rotate ? { rotate: true } : {}),
  });
  return { ...result, advertised: { machine: found.peer.dnsName, fingerprints: found.fingerprints } };
}
