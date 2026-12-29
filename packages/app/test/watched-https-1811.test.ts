/**
 * Watching saved HTTPS connections (#1811): only the credential sealed for that exact endpoint is
 * ever sent, none means no request at all, a changed connection's old credential stops working at
 * once, and SSH profiles and connections share one limit.
 */
import { PROTOCOL_VERSION } from "@orrery/protocol";
import type { SecretCipher } from "@orrery/protocol/remote-access";
import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, expect, it, vi } from "vitest";
import { HttpsConnections } from "../src/main/https-connections.js";
import { httpsTargets, openWatchedHttps } from "../src/main/watched-https.js";
import { MAX_WATCHED_MACHINES } from "../src/preferences/schema.js";

const TOKEN = "orrery_live_0123456789abcdefghij";
const URL_A = "https://lab.tailnet-1234.ts.net";
const cipher: SecretCipher = {
  isEncryptionAvailable: () => true,
  encryptString: (value) => Buffer.from(value),
  decryptString: (value) => value.toString(),
};
const dirs: string[] = [];
afterEach(() => {
  for (const dir of dirs.splice(0)) rmSync(dir, { recursive: true, force: true });
  vi.unstubAllEnvs();
});
function store(): HttpsConnections {
  const dir = mkdtempSync(join(tmpdir(), "orrery-watched-https-"));
  dirs.push(dir);
  return new HttpsConnections({ dir, cipher, platform: "darwin" });
}
/** A daemon that answers every call with an empty run list, and what it was sent. */
function daemon() {
  const sent: { url: string; authorization: string | null }[] = [];
  const answer = vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
    sent.push({
      url: input instanceof Request ? input.url : String(input),
      authorization: new Headers(init?.headers).get("authorization"),
    });
    const { id } = JSON.parse(init?.body as string) as { id: unknown };
    const result = { runs: [], total: 0, asOf: new Date(0).toISOString() };
    return Response.json({ jsonrpc: "2.0", protocol: PROTOCOL_VERSION, id, ok: true, result });
  });
  return { sent, fetch: answer as unknown as typeof fetch };
}
const hooks = { onHello: () => {} };

it("reads with the credential sealed for that endpoint, until the connection changes", async () => {
  const connections = store();
  const { id } = connections.save({ name: "Lab", url: URL_A });
  await connections.importCredential(connections.ticket(id), TOKEN);
  const [target] = httpsTargets(connections, [id], 0);
  const server = daemon();
  const { client } = await openWatchedHttps(connections, target!, hooks, server);
  await client.runsList({}).catch(() => undefined);
  expect(server.sent).toHaveLength(1);
  expect(server.sent[0]!.url.startsWith(`${URL_A}/`)).toBe(true);
  expect(server.sent[0]!.authorization).toBe(`Bearer ${TOKEN}`);

  // Forgotten: the client that is still open sends nothing more, and the target has moved on.
  connections.forgetCredential(id);
  await expect(client.runsList({})).rejects.toThrow();
  expect(server.sent).toHaveLength(1);
  expect(httpsTargets(connections, [id], 0)[0]!.revision).toBeGreaterThan(target!.revision);
});

it("sends nothing without a saved credential, whatever the environment holds", async () => {
  vi.stubEnv("ORRERY_DAEMON_TOKEN", TOKEN);
  const connections = store();
  const { id } = connections.save({ name: "Lab", url: URL_A });
  const server = daemon();
  await expect(openWatchedHttps(connections, httpsTargets(connections, [id], 0)[0]!, hooks, server)).rejects.toThrow(
    /No credential is saved/,
  );
  expect(server.sent).toEqual([]);
});

it("skips a connection that is gone, and shares one limit with the watched profiles", () => {
  const connections = store();
  const ids = Array.from(
    { length: 3 },
    (_, i) => connections.save({ name: `Lab ${i}`, url: `https://lab-${i}.example.com` }).id,
  );
  expect(httpsTargets(connections, ["gone", ...ids], 0).map((target) => target.id)).toEqual(ids);
  expect(httpsTargets(connections, ids, MAX_WATCHED_MACHINES - 1).map((target) => target.id)).toEqual([ids[0]]);
  expect(httpsTargets(connections, ids, MAX_WATCHED_MACHINES)).toEqual([]);
});
