/**
 * #2009: the page's requests, in #2006's route shape. Same-origin, `X-Orrery-Dashboard: 1`, a
 * JSON body only where there is one, the credential only in the sign-in body and never in a URL,
 * and each answer reduced to a fixed word.
 */
import { describe, expect, it } from "vitest";
import { daemonClient, readAsked, readAwaited } from "../src/client.js";

interface Sent {
  url: string;
  init: RequestInit;
}
function fake(reply: (sent: Sent) => Response | Promise<Response>) {
  const sent: Sent[] = [];
  const client = daemonClient(async (url, init) => {
    const one = { url, init };
    sent.push(one);
    return reply(one);
  });
  return { client, sent };
}
const json = (status: number, body: unknown, headers: Record<string, string> = {}) =>
  new Response(JSON.stringify(body), { status, headers: { "content-type": "application/json", ...headers } });

describe("daemonClient", () => {
  it("signs in with the credential in a JSON body, never in the URL", async () => {
    const { client, sent } = fake(() => json(200, { principal: "viewer-a", credentialId: "c1" }));
    expect(await client.signIn("orr_secret")).toEqual({ ok: true, value: { principal: "viewer-a" } });
    const [{ url, init }] = sent as [Sent];
    expect(url).toBe("/dashboard/api/session");
    expect(url).not.toContain("orr_secret");
    expect(init.method).toBe("POST");
    expect(init.credentials).toBe("same-origin");
    expect(init.headers).toEqual({ "x-orrery-dashboard": "1", "content-type": "application/json" });
    expect(JSON.parse(init.body as string)).toEqual({ credential: "orr_secret" });
  });

  it("reads a refused or limited sign-in as a word", async () => {
    expect(await fake(() => json(401, {})).client.signIn("x")).toEqual({
      ok: false,
      kind: "refused",
      code: "AUTH_INVALID",
    });
    expect(await fake(() => json(429, {}, { "retry-after": "12" })).client.signIn("x")).toEqual({
      ok: false,
      kind: "rate-limited",
      retryAfterMs: 12_000,
    });
    expect(
      await fake(() => {
        throw new TypeError("network");
      }).client.signIn("x"),
    ).toEqual({ ok: false, kind: "offline" });
  });

  it("asks who the session is without a body, and signs out with DELETE", async () => {
    const { client, sent } = fake((s) =>
      s.init.method === "GET" ? json(401, {}) : new Response(null, { status: 204 }),
    );
    expect(await client.whoAmI()).toEqual({ ok: false, kind: "signed-out" });
    await client.signOut();
    expect(sent.map((s) => [s.init.method, s.url, s.init.body, s.init.headers])).toEqual([
      ["GET", "/dashboard/api/session", undefined, { "x-orrery-dashboard": "1" }],
      ["DELETE", "/dashboard/api/session", "{}", { "x-orrery-dashboard": "1", "content-type": "application/json" }],
    ]);
  });

  it("reads a sign-out as done only on the route's 204", async () => {
    const empty = (status: number) => () => new Response(null, { status });
    expect(await fake(empty(204)).client.signOut()).toEqual({ ok: true, value: undefined });
    // A 200 or a bare 401 (an ingress in front of the daemon can answer one) confirms nothing.
    expect(await fake(() => json(200, {})).client.signOut()).toEqual({ ok: false, kind: "offline" });
    expect(await fake(empty(401)).client.signOut()).toEqual({ ok: false, kind: "offline" });
    expect(await fake(() => json(403, {})).client.signOut()).toEqual({
      ok: false,
      kind: "refused",
      code: "AUTH_FORBIDDEN",
    });
    expect(await fake(empty(503)).client.signOut()).toEqual({ ok: false, kind: "offline" });
    expect(
      await fake(() => {
        throw new TypeError("network");
      }).client.signOut(),
    ).toEqual({ ok: false, kind: "offline" });
  });

  it("sends one request envelope per read and maps each answer", async () => {
    let reply: Response = json(200, { kind: "response", id: 1, ok: true, result: { kind: "overview" } });
    const { client, sent } = fake(() => reply);
    expect(await client.call("dashboard.overview", { since: "r1" })).toEqual({ ok: true, value: { kind: "overview" } });
    expect(sent[0]!.url).toBe("/dashboard/api/rpc");
    expect(JSON.parse(sent[0]!.init.body as string)).toEqual({
      kind: "request",
      id: 1,
      method: "dashboard.overview",
      params: { since: "r1" },
    });
    reply = json(200, { kind: "response", id: 2, ok: false, error: { code: "RATE_LIMITED", message: "x" } });
    expect(await client.call("dashboard.overview", {})).toEqual({ ok: false, kind: "rate-limited" });
    reply = json(200, {
      kind: "response",
      id: 3,
      ok: false,
      error: { code: "AUTH_FORBIDDEN", message: "secret text" },
    });
    expect(await client.call("dashboard.overview", {})).toEqual({ ok: false, kind: "refused", code: "AUTH_FORBIDDEN" });
    reply = json(401, { kind: "response", id: 0, ok: false, error: { code: "AUTH_INVALID" } });
    expect(await client.call("dashboard.overview", {})).toEqual({ ok: false, kind: "signed-out" });
    reply = new Response("<html>proxy error</html>", { status: 502 });
    expect(await client.call("dashboard.overview", {})).toEqual({ ok: false, kind: "offline" });
    reply = new Response("not json", { status: 200 });
    expect(await client.call("dashboard.overview", {})).toEqual({ ok: false, kind: "offline" });
  });

  it("asks the owner with an empty JSON body and no credential, and reads the code (#2018)", async () => {
    const asked = { code: "K7QM-4XRT", expiresAt: "2026-12-11T12:05:00.000Z", pollMs: 2000 };
    const { client, sent } = fake(() => json(200, asked));
    expect(await client.askOwner!()).toEqual({ ok: true, value: asked });
    const [{ url, init }] = sent as [Sent];
    expect(url).toBe("/dashboard/api/signin");
    expect(init.method).toBe("POST");
    expect(init.headers).toEqual({ "x-orrery-dashboard": "1", "content-type": "application/json" });
    expect(JSON.parse(init.body as string)).toEqual({});
    expect(await fake(() => json(429, {}, { "retry-after": "60" })).client.askOwner!()).toEqual({
      ok: false,
      kind: "rate-limited",
      retryAfterMs: 60_000,
    });
  });

  it("waits for the owner, reading only waiting or a signed-in answer (#2018)", async () => {
    const { client, sent } = fake(() => json(200, { state: "waiting", expiresAt: "2026-12-11T12:05:00.000Z" }));
    expect(await client.awaitOwner!()).toEqual({
      ok: true,
      value: { state: "waiting", expiresAt: "2026-12-11T12:05:00.000Z" },
    });
    expect(sent[0]!.url).toBe("/dashboard/api/signin/wait");
    expect(await fake(() => json(401, {})).client.awaitOwner!()).toEqual({ ok: false, kind: "signed-out" });
    expect(
      await fake(() => json(200, { state: "approved", session: { principal: "browser-main-x", credentialId: "c" } }))
        .client.awaitOwner!(),
    ).toEqual({ ok: true, value: { state: "approved", who: { principal: "browser-main-x" } } });
  });

  it("refuses an answer that is not a code or a wait it reads (#2018)", () => {
    const at = "2026-12-11T12:05:00.000Z";
    for (const code of ["k7qm-4xrt", "K7QM4XRT", "K7QM-4XR0", "K7QM-4XRT-", 12345678, undefined])
      expect(readAsked({ code, expiresAt: at, pollMs: 2000 }).ok, String(code)).toBe(false);
    expect(readAsked({ code: "K7QM-4XRT", expiresAt: "soon" }).ok).toBe(false);
    // A poll interval out of bounds falls back to the contract's.
    expect(readAsked({ code: "K7QM-4XRT", expiresAt: at, pollMs: 1 })).toEqual({
      ok: true,
      value: { code: "K7QM-4XRT", expiresAt: at, pollMs: 2000 },
    });
    for (const value of [
      { state: "waiting" },
      { state: "approved" },
      { state: "approved", session: { principal: "" } },
      { state: "denied" },
      null,
    ])
      expect(readAwaited(value).ok, JSON.stringify(value)).toBe(false);
  });
});
