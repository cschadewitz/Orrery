/**
 * The listener that a proxy with TLS fronts: a Unix socket, which is `tailscale serve`'s with `--tailnet-ingress`
 * and a sidecar container's with `--proxy-socket`. What both do alike is here.
 */
import { chmodSync, chownSync, lstatSync, mkdirSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { Agent, request } from "node:http";
import { createServer } from "node:net";
import { join } from "node:path";
import { headersOf } from "./daemon.mjs";
import { pair } from "./phone.mjs";

const HELLO = { protocol: { major: 2, minor: 0 }, client: "compare/1.0.0" };
const NAME = "box.example.ts.net";

/** What `tailscale serve` says of a request that `client` sent it. */
export const forwarded = (client = "100.64.0.7", host = NAME) => ({
  "x-forwarded-for": client,
  "x-forwarded-host": host,
  "x-forwarded-proto": "https",
  "tailscale-user-login": "somebody@example.com",
  "tailscale-user-name": "Somebody",
});

/** `daemon`, asked through the socket `at` by a proxy that adds `headers` to what its clients send. */
export const behind = (daemon, at, headers = forwarded()) => ({
  ...daemon,
  call: (method, params, options) => daemon.call(method, params, { at, headers, ...options }),
  must: (method, params, options) => daemon.must(method, params, { at, headers, ...options }),
  http: (step, options) => daemon.http(step, { at, ...options, headers: { ...headers, ...options.headers } }),
  socket: (step, options = {}) => daemon.socket(step, { at, ...options, headers: { ...headers, ...options.headers } }),
});

/** A directory for the socket as the daemon wants it. */
export function privateDirectory(home, name = "door") {
  const directory = join(home, name);
  mkdirSync(directory, { mode: 0o700 });
  return directory;
}

/** What is at `path` now, and who may open it. */
export function lying(path) {
  const found = lstatSync(path, { throwIfNoEntry: false });
  return found ? { socket: found.isSocket(), mode: (found.mode & 0o7777).toString(8) } : "nothing";
}

/** Each `serve` that must refuse to open its socket there. `opening(path)` are the arguments that ask for it. */
export async function placesItRefuses({ workspace, home, attempt, record }, opening) {
  const here = ["--port", "0", "--cwd", workspace];
  const good = privateDirectory(home, "good");
  const [open, wide] = ["open", "wide"].map((name) => privateDirectory(home, name));
  chmodSync(open, 0o750);
  chmodSync(wide, 0o777);
  privateDirectory(wide, "within");
  symlinkSync(good, join(home, "link"));
  writeFileSync(join(good, "file"), "kept");
  mkdirSync(join(good, "directory"));
  symlinkSync(join(good, "nowhere"), join(good, "symlink"));
  const places = [
    ["no path", ""],
    ["a relative path", "door/socket"],
    ["a directory that is not there", join(home, "nowhere/socket")],
    ["a directory that others may read", join(open, "socket")],
    ["a directory below one that others may write", join(wide, "within/socket")],
    ["a symlink to a good directory", join(home, "link/socket")],
    ["a file as its directory", join(good, "file/socket")],
    ["a path that is too long", join(good, "s".repeat(108))],
    ["a path that is too long in bytes", join(good, "ß".repeat(54))],
    ["a file in its place", join(good, "file")],
    ["a directory in its place", join(good, "directory")],
    ["a symlink in its place", join(good, "symlink")],
  ];
  // Only root can give things away.
  if (process.getuid() === 0) {
    const another = privateDirectory(home, "another");
    chownSync(another, 65534, 65534);
    places.push(["another user's directory", join(another, "socket")]);
    const above = privateDirectory(home, "above");
    privateDirectory(above, "within");
    chownSync(above, 65534, 65534);
    places.push(["a directory below another user's", join(above, "within/socket")]);
  }
  for (const [step, path] of places) await attempt(`serve with ${step}`, [...here, ...opening(path)]);

  const taken = join(good, "taken");
  const server = createServer((socket) => socket.destroy());
  await new Promise((resolve) => server.listen(taken, resolve));
  await attempt("serve at a socket that somebody listens at", [...here, ...opening(taken)]);
  record("what is there", { taken: lying(taken), file: lying(join(good, "file")) });
  await new Promise((resolve) => server.close(resolve));
  for (const name of ["good", "open", "wide", "link", "another", "above"])
    rmSync(join(home, name), { recursive: true, force: true });
}

const rpc = (method, params = {}) => JSON.stringify({ kind: "request", id: 1, method, params });

/** Requests that differ from a good one in what the proxy says of them, and the paths there are. `also` adds what a proxy says too. */
export async function strangers(daemon, at, headers, also = []) {
  const good = { ...headers, "content-type": "application/json", authorization: `Bearer ${daemon.token}` };
  const without = (...names) => Object.fromEntries(Object.entries(good).filter(([name]) => !names.includes(name)));
  for (const [step, changed] of [
    ["as it should be", good],
    ["without a credential", without("authorization")],
    ["with a wrong credential", { ...good, authorization: "Bearer orca1.x.y" }],
    ["with two credentials", { ...good, authorization: [good.authorization, "Bearer orca1.x.y"] }],
    ["not said to be HTTPS", without("x-forwarded-proto")],
    ["by HTTP", { ...good, "x-forwarded-proto": "http" }],
    ["by HTTPS in capitals", { ...good, "x-forwarded-proto": " HTTPS " }],
    ["by HTTP, then HTTPS", { ...good, "x-forwarded-proto": "http, https" }],
    ["by HTTPS, then HTTP", { ...good, "x-forwarded-proto": ["https", "http"] }],
    ["from the internet", { ...good, "tailscale-funnel-request": "?1" }],
    ["from the internet, it says no", { ...good, "tailscale-funnel-request": "" }],
    ["from the internet, without a credential", { ...without("authorization"), "tailscale-funnel-request": "?1" }],
    ["from two addresses", { ...good, "x-forwarded-for": "1.2.3.4, 100.64.0.9" }],
    ["from IPv6", { ...good, "x-forwarded-for": "fd7a:115c:a1e0::7" }],
    ["from something else", { ...good, "x-forwarded-for": "100.64.0.9:1234", "x-forwarded-proto": "http" }],
    ["from nowhere", { ...without("x-forwarded-for"), "x-forwarded-proto": "http" }],
    ["for another host", { ...good, "x-forwarded-host": "example.com" }],
    ["with another Host", { ...good, host: "example.com" }],
    ["from a page", { ...good, origin: `https://${NAME}` }],
    ["from another page", { ...good, origin: "https://example.com" }],
    ...also.map(([step, more]) => [step, { ...good, ...more }]),
  ])
    await daemon.http(`a call ${step}`, { at, headers: changed, body: rpc("runs.list", { limit: 1 }) });
  for (const [method, path] of [
    ["GET", "/"],
    ["GET", "/health"],
    ["GET", "/rpc"],
    ["GET", "/socket"],
    ["POST", "/socket"],
    ["POST", "/rpc?token=x"],
    ["POST", "/session-rpc"],
    ["POST", "/link/proof"],
    ["GET", "/dashboard"],
    ["GET", "/dashboard/"],
    ["GET", "/dashboard/api/session"],
    ["GET", "/dashboard/?token=x"],
    ["OPTIONS", "/dashboard/api/session"],
  ])
    await daemon.http(`${method} ${path}`, {
      at,
      method,
      path,
      headers: good,
      body: method === "POST" ? "{}" : undefined,
    });
  await daemon.http("the health of it, asked by nobody", { at, method: "GET", path: "/health" });
}

/** Several requests on the one connection that a proxy keeps open. */
async function onOneConnection(daemon, at, headers) {
  const agent = new Agent({ keepAlive: true, maxSockets: 1 });
  const answers = [];
  const good = { ...headers, "content-type": "application/json", authorization: `Bearer ${daemon.token}` };
  for (const [more, body] of [
    [{}, rpc("hello", HELLO)],
    [{}, rpc("runs.list", { limit: 1 })],
    [{}, "x".repeat(100_000)],
    [{ "transfer-encoding": "chunked" }, rpc("runs.list", { limit: 1 })],
    [{ authorization: "Bearer orca1.x.y" }, rpc("runs.list")],
    [{}, rpc("runs.list", { limit: 1 })],
  ])
    answers.push(
      await new Promise((resolve) => {
        const to = { socketPath: at, method: "POST", path: "/rpc", headers: { ...good, ...more }, agent };
        const sent = request(to, (answer) => {
          const chunks = [];
          answer.on("data", (chunk) => chunks.push(chunk));
          answer.once("end", () =>
            resolve({
              reused: sent.reusedSocket,
              status: answer.statusCode,
              headers: headersOf(answer.rawHeaders),
              body: JSON.parse(Buffer.concat(chunks).toString()),
            }),
          );
        });
        sent.once("error", (error) => resolve({ hungUp: error.code ?? error.message }));
        sent.end(body);
      }),
    );
  agent.destroy();
  daemon.record("several calls on one connection", answers);
}

/** Those who come through the socket with a credential of their own: owner, viewer, a phone, and their sockets. */
export async function callers({ daemon, cli }, at, headers) {
  const through = behind(daemon, at, headers);
  const { call, must } = through;
  await call("hello", HELLO);
  await onOneConnection(daemon, at, headers);

  const issued = JSON.parse(await cli(["auth", "issue", "viewer", "--preset", "viewer", "--json"]));
  const viewer = { as: issued.token };
  await call("hello", HELLO, viewer);
  const { runs } = await must("runs.list", { limit: 3 }, viewer);
  await call("runs.get", { runId: runs[0].id }, viewer);
  await call("runs.cancel", { runId: runs[0].id }, viewer);
  await call("runs.start", { workflowId: "nothing", idempotencyKey: "the same" }, viewer);

  const bearer = { authorization: `Bearer ${issued.token}` };
  const watching = await through.socket("a viewer's socket", { headers: bearer });
  await watching.request(1, "hello", HELLO);
  await watching.request(2, "runs.get", { runId: runs[0].id });
  await watching.request(3, "runs.cancel", { runId: runs[0].id });
  watching.drain("what it was answered");
  const byProtocol = await through.socket("a socket that names its credential as a protocol", {
    protocols: ["orrery.v1", `orrery.bearer.${issued.token}`],
  });
  await byProtocol.request(1, "hello", HELLO);
  byProtocol.drain("what that was answered");
  byProtocol.close();
  for (const [step, more] of [
    ["without a credential", {}],
    ["not said to be HTTPS", { ...bearer, "x-forwarded-proto": "http" }],
    ["from the internet", { ...bearer, "tailscale-funnel-request": "?1" }],
    ["from another page", { ...bearer, origin: "https://example.com" }],
  ])
    await through.socket(`a socket ${step}`, { headers: more });

  const { token, enrollmentId } = await pair(through, "A phone", { confirming: true });
  const phone = { as: token };
  await call("hello", HELLO, phone);
  for (const method of ["mobile.session", "mobile.runs", "mobile.attention", "runs.list", "mobile.catalog"])
    await call(method, {}, phone);
  const told = await through.socket("a phone's socket", { headers: { authorization: `Bearer ${token}` } });
  await told.request(1, "mobile.watch", {});
  told.drain("a phone watches");
  await call("devices.list", {});
  await must("devices.revoke", { enrollmentId });
  await told.wait((message) => "closed" in message);
  told.drain("a phone that is revoked");
  await call("mobile.session", {}, phone);

  await cli(["auth", "revoke", issued.credential.id]);
  await watching.wait((message) => "closed" in message);
  watching.drain("a viewer who is revoked");
  await call("runs.list", { limit: 1 }, viewer);
}
