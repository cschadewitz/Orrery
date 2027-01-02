/** The dashboard's listener on the local network: TLS, its own routes and cookies, whom it lets in. */
import { mkdirSync, writeFileSync } from "node:fs";
import { networkInterfaces } from "node:os";
import { join } from "node:path";
import { checkServerIdentity } from "node:tls";
import { makeLanCertificate } from "../../../../packages/daemon/dist/dashboard/lan-certificate.js";
import { everyFeature } from "../features.mjs";
import { oneFile } from "./dashboard-files.mjs";
import { auditOf, credentialsOf, send } from "./wire-auth.mjs";
import { pageOf } from "./wire-dashboard-browser.mjs";

export const about = "the dashboard on the local network: TLS, routes, cookies, peers, relays, and binds it refuses";
export const env = everyFeature;

const NAME = "orrery.lan";

/** An address of this machine that a local network could have, or nothing to ask this scenario with. */
export function lanAddress() {
  const own = Object.values(networkInterfaces())
    .flat()
    .find(
      ({ address, family, internal }) =>
        !internal && family === "IPv4" && /^(10|192\.168|172\.(1[6-9]|2\d|3[01]))\./.test(address),
    );
  if (!own) throw new Error("this machine has no private IPv4 address for --dashboard-lan");
  return own.address;
}
/** A port that both daemons of a comparison take, one after the other: any other would show as a difference. */
export const portFor = (text) =>
  21_000 + ([...text].reduce((sum, one) => (sum * 31 + one.charCodeAt(0)) >>> 0, 7) % 9000);

// Made once: a new one for each daemon would have another fingerprint each time.
let made;
const pairs = () => (made ??= [0, 1].map(() => makeLanCertificate({ addresses: [lanAddress()], names: [NAME] })));

/** The address of the one file there is. */
let file;

export async function prepare(workspace) {
  file = await oneFile(workspace);
  const tls = join(workspace, "tls");
  mkdirSync(tls, { recursive: true });
  const [pair, other] = pairs();
  const files = { "own.cert": pair.cert, "own.key": pair.key, "other.key": other.key, "text.cert": "no certificate\n" };
  for (const [name, text] of Object.entries(files)) writeFileSync(join(tls, name), text, { mode: 0o600 });
}

export async function session({ start, attempt, workspace }) {
  const address = lanAddress();
  const [pair] = pairs();
  const port = portFor(workspace);
  const tls = (cert, key) => [
    "--dashboard-tls-cert",
    join(workspace, "tls", cert),
    "--dashboard-tls-key",
    join(workspace, "tls", key),
  ];
  const bind = ["--dashboard", "--dashboard-lan", `${address}:${port}`];
  const daemon = await start({ args: [...bind, "--dashboard-name", NAME, ...tls("own.cert", "own.key")] });
  const { record, url, token } = daemon;
  const { issue } = credentialsOf(daemon, env);
  const viewer = await issue("viewer", { preset: "viewer" });
  const audit = auditOf(daemon);
  await daemon.call("dashboard.status", {});

  // A request may name any host it likes; the certificate is still the one of this address.
  const trust = (name) => ({ ca: pair.cert, checkServerIdentity: (_, cert) => checkServerIdentity(name, cert) });
  const connect = { host: address, port, tls: trust(address) };
  const page = pageOf(daemon, { connect, origin: `https://${address}:${port}`, name: "lan: " });
  const named = pageOf(daemon, {
    connect: { host: address, port, tls: { ...trust(NAME), servername: NAME } },
    origin: `https://${NAME}:${port}`,
    name: "lan by name: ",
  });
  const main = pageOf(daemon);
  const read = JSON.stringify({ kind: "request", id: 7, method: "dashboard.session", params: {} });

  // A session of its own, by a cookie that only TLS carries, and that no other listener takes.
  const cookie = await page.signIn("the viewer signs in", viewer.token);
  await page.signIn("nobody signs in", "orca1.none.none");
  await page.ask("who it is", "GET", "/session", { cookie });
  await page.rpc("dashboard.session", {}, { cookie });
  await page.rpc("runs.list", {}, { cookie });
  const byName = await named.signIn("the viewer signs in", viewer.token);
  await named.rpc("dashboard.session", {}, { cookie: byName });
  const picture = { without: ["origin", "x-orrery-dashboard", "content-type"] };
  await page.ask("a file", "GET", file, { cookie, ...picture });
  await named.ask("a file", "GET", file, { cookie: byName, ...picture });
  await page.ask("a file with no cookie", "GET", file, picture);
  for (const site of ["cross-site", "same-site", "none"])
    await page.ask(`a file, ${site}`, "GET", file, { cookie, ...picture, headers: { "sec-fetch-site": site } });
  const loopback = await main.signIn("the viewer signs in on loopback", viewer.token);
  const value = (of) => of.split("=")[1];
  for (const [step, of, sent] of [
    ["the loopback cookie", page, loopback],
    ["the loopback session by the cookie's name here", page, `__Host-orrery-dash=${value(loopback)}`],
    ["this session by the loopback cookie's name", page, `orrery-dash=${value(cookie)}`],
    ["the cookie of the local network, on loopback", main, cookie],
    ["its session by the loopback name, on loopback", main, `orrery-dash=${value(cookie)}`],
  ]) {
    await of.ask(step, "POST", "/rpc", { cookie: sent, body: read });
    await of.ask(`a file with ${step}`, "GET", file, { cookie: sent, ...picture });
  }
  await daemon.call("dashboard.sessions.list", {});
  const asks = await page.ask("a browser asks to sign in", "POST", "/signin", { body: "{}" });
  await page.ask("it waits", "POST", "/signin/wait", { cookie: page.cookiesOf(asks)[0], body: "{}" });
  await main.ask("it waits on loopback", "POST", "/signin/wait", { cookie: page.cookiesOf(asks)[0], body: "{}" });
  await daemon.call("dashboard.signin.pending", {});
  await daemon.must("dashboard.signin.approve", { code: asks.body.code });
  await page.ask("it is in", "POST", "/signin/wait", { cookie: page.cookiesOf(asks)[0], body: "{}" });
  await audit("sessions");

  // The dashboard is all there is here.
  const bearer = { authorization: `Bearer ${token}`, "content-type": "application/json" };
  const host = `${address}:${port}`;
  const plain = async (step, options) => record(step, await send(connect, { method: "GET", ...options }).answer);
  for (const [method, path] of [
    ["GET", "/"],
    ["GET", "/health"],
    ["POST", "/rpc"],
    ["POST", "/link/proof"],
    ["GET", "/socket"],
    ["GET", "/dashboard"],
    ["GET", "/dashboard/"],
    ["GET", "/dashboard/api/nothing"],
  ])
    await plain(`lan: ${method} ${path}`, {
      method,
      path,
      headers: { host, ...bearer },
      ...(method === "POST" && { body: JSON.stringify({ kind: "request", id: 1, method: "hello", params: {} }) }),
    });
  await plain("lan: a token in the URL", { path: `/dashboard/?token=${token}`, headers: { host } });
  await audit("other routes");

  // Its own page only, by a name it has, from an address that is near, with nobody in between.
  for (const [step, headers] of [
    ["the loopback page's origin", { origin: url.origin }],
    ["its origin without TLS", { origin: `http://${host}` }],
    ["its other name's origin", { origin: `https://${NAME}:${port}` }],
    ["no origin of its own", { origin: "null" }],
    ["a name it does not have", { host: `evil.example:${port}`, origin: `https://evil.example:${port}` }],
    ["localhost", { host: `localhost:${port}`, origin: `https://localhost:${port}` }],
    ["its address without the port", { host: address, origin: `https://${address}` }],
    ["another port", { host: `${address}:1`, origin: `https://${address}:1` }],
    ["another site", { "sec-fetch-site": "cross-site" }],
    ...["x-forwarded-for", "x-forwarded-host", "x-forwarded-proto", "forwarded", "x-real-ip"],
    ...["cf-connecting-ip", "true-client-ip", "via", "tailscale-funnel-request"],
  ].map((one) => (typeof one === "string" ? [one, { [one]: "192.168.7.7" }] : one))) {
    await page.ask(`who it is with ${step}`, "GET", "/session", { cookie, headers });
    await plain(`lan: the page with ${step}`, { path: "/dashboard/", headers: { host, ...headers } });
  }
  const far = { ...connect, localAddress: "127.0.0.1" };
  record(
    "from an address elsewhere",
    await send(far, { method: "GET", path: "/dashboard/", headers: { host } }).answer,
  );
  await audit("who may come in");

  // No TLS, or one that is too old: no answer of the dashboard's.
  const old = {
    ...connect,
    tls: { ...trust(address), maxVersion: "TLSv1.1", minVersion: "TLSv1", ciphers: "ALL:@SECLEVEL=0" },
  };
  for (const [step, to] of [
    ["TLS 1.1", old],
    ["no TLS", { host: address, port }],
  ]) {
    const answer = await send(to, { method: "GET", path: "/dashboard/", headers: { host } }).answer;
    record(`lan: ${step}`, { answered: answer.status !== undefined, body: answer.body ?? null });
  }
  await daemon.stop();

  const at = (where) => ["--dashboard", "--dashboard-lan", `${where}:${port}`];
  const off = { env: { ORRERY_EXPERIMENTAL: "", ORRERY_INCUBATING: "" } };
  for (const [step, args, more] of [
    ["every address", at("0.0.0.0")],
    ["every IPv6 address", at("[::]")],
    ["a public address", at("203.0.113.9")],
    ["an address of the tailnet", at("100.64.0.9")],
    ["an address this machine does not have", at("192.168.254.253")],
    ["callers without credentials", [...bind, "--unauthenticated-loopback"]],
    ["a start with the feature off", bind, off],
    ["peers from anywhere", [...bind, "--dashboard-allow", "0.0.0.0/0"]],
    ["a key of another certificate", [...bind, ...tls("own.cert", "other.key")]],
  ])
    await attempt(`the local network refuses ${step}`, ["--port", "0", "--cwd", workspace, ...args], more);
}
