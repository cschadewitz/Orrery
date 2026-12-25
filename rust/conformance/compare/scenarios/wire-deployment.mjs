/** Where a daemon stands: behind a proxy, beside a sidecar on a socket, in an image, on a link that asks for proof. */
import { chmodSync, existsSync, lstatSync, mkdirSync, readFileSync, symlinkSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { askLinkProof, linkProofNonce } from "../../../../packages/daemon/dist/auth/link-proof.js";
import { everyFeature } from "../features.mjs";
import { needsAddresses, needsPosix } from "../systems.mjs";
import { HELLO, auditOf, credentialsOf, send, withWorkflows } from "./wire-auth.mjs";
import { portFor } from "./wire-dashboard-lan.mjs";

export const about = "trusted proxies, the sidecar's socket, allowed origins, the image it runs from, link proofs";
export const env = everyFeature;
/** Where the proxy asks from. */
const PROXY = "127.0.0.2";

export function prepare(workspace) {
  needsPosix("a proxy's socket needs file modes");
  needsAddresses(PROXY);
  withWorkflows(workspace);
}

const HELLO_BODY = JSON.stringify({ kind: "request", id: 1, method: "hello", params: HELLO });
const JSON_TYPE = { "content-type": "application/json" };

/** What the audit log got, from a daemon that none of our own calls reach: once nothing comes any more. */
function logOf(daemon) {
  const file = join(daemon.workspace, "auth", "audit.jsonl");
  const lines = () => (existsSync(file) ? readFileSync(file, "utf8").split("\n").filter(Boolean) : []);
  let seen = lines().length;
  return async (step) => {
    let count = -1;
    while (count !== lines().length) {
      count = lines().length;
      await new Promise((next) => setTimeout(next, 700));
    }
    const added = lines().slice(seen);
    daemon.record(
      `the audit log: ${step}`,
      added.map((line) => JSON.parse(line)),
    );
    seen += added.length;
  };
}

export async function session({ start, attempt, workspace, home }) {
  let daemon = await start();
  const { issue, revoke } = credentialsOf(daemon, env);
  const { record } = daemon;
  const laptop = await issue("laptop", { preset: "client" });
  const owner = await issue("carol", { preset: "owner" });
  const viewer = await issue("viewer", { preset: "viewer" });
  const hub = await issue("hub", { preset: "dashboard" });
  const { identity } = (await daemon.call("hello", HELLO, { as: owner.token, quiet: true })).result;

  // A daemon proves which one it is to who holds a credential of it, before that is sent.
  const audit = auditOf(daemon);
  const to = { host: daemon.url.hostname, port: daemon.url.port };
  const proof = (step, headers = {}, more = {}) =>
    send(more.connect ?? to, {
      path: "/link/proof",
      ...more,
      headers: { "content-length": "0", ...headers },
    }).answer.then((answer) => {
      if (step) record(`a proof ${step}`, answer);
      return answer;
    });
  const asking = (id, nonce = linkProofNonce()) => ({ "orrery-link-credential": id, "orrery-link-nonce": nonce });
  const ask = (path, headers) => send(to, { path, headers: { "content-length": "0", ...headers } }).answer;
  const proven = async (step, token, workspaceId = identity.workspaceId) =>
    record(`who asks ${step} finds it`, await askLinkProof(ask, { token, workspaceId }));
  await proven("as it should", hub.token);
  await proven("for another workspace", hub.token, "00000000-0000-4000-8000-000000000000");
  await proven("with a credential it never issued", `orca1.${"A".repeat(12)}.${"B".repeat(43)}`);
  const nonce = linkProofNonce();
  const [first, second] = [
    await proof(undefined, asking(hub.id, nonce)),
    await proof(undefined, asking(hub.id, nonce)),
  ];
  record("the same is proved twice", first.body.proof === second.body.proof);
  await proof("for an id it does not hold", asking("AAAAAAAAAAAA"));
  await revoke(hub.id);
  await proven("once the credential is revoked", hub.token);
  for (const [step, headers] of [
    ["asked with nothing", {}],
    ["asked without a nonce", { "orrery-link-credential": hub.id }],
    ["asked without an id", { "orrery-link-nonce": nonce }],
    ["asked with a short id", asking("short")],
    ["asked with a long id", asking(`${hub.id}x`)],
    ["asked with a short nonce", asking(hub.id, "too-short")],
    ["asked with a padded nonce", asking(hub.id, `${nonce}=`)],
    ["asked for by another name", { ...asking(hub.id), host: "member.example" }],
    ["asked for through a relay", { ...asking(hub.id), "x-forwarded-for": "203.0.113.9" }],
    ["asked for by a page", { ...asking(hub.id), origin: "https://evil.example" }],
    ["asked for by a page of its own", { ...asking(hub.id), origin: daemon.url.origin }],
    ["asked for by a page from nowhere", { ...asking(hub.id), origin: "null" }],
  ])
    await proof(step, headers);
  await proof("with a credential in the address", asking(hub.id), { path: "/link/proof?token=x" });
  for (const method of ["GET", "PUT", "DELETE"]) await proof(`by ${method}`, asking(hub.id), { method });
  for (const path of ["/link", "/link/", "/link/proof/", "/link/proof/x", "/link/prove"])
    await proof(`at ${path}`, asking(hub.id), { path });
  const said = (await proof(undefined, asking(laptop.id))).body.proof;
  for (const authorization of [undefined, `Bearer ${said}`, `Bearer orca1.${laptop.id}.${said}`]) {
    const headers = { ...JSON_TYPE, ...asking(laptop.id), ...(authorization && { authorization }) };
    const answer = await send(to, { headers, body: HELLO_BODY }).answer;
    record("a proof is no credential", { status: answer.status, error: answer.body.error });
  }
  await audit("proofs");
  let answered = 0;
  let refused;
  for (; answered < 200 && !refused; answered++) {
    const answer = await proof(undefined, asking(hub.id));
    if (answer.status !== 200) refused = answer;
  }
  const wait = /^(retry-after: )\d+$/;
  const details = refused?.body.error.details;
  if (details?.retryAfterMs > 0) details.retryAfterMs = "some milliseconds";
  record("asked for without end", {
    ...refused,
    headers: refused?.headers.map((line) => line.replace(wait, "$1some seconds")),
    enough: answered > 1,
  });
  await daemon.stop();

  // Behind a proxy only the proxy is spoken to, only as it says over https, and the client is who it names.
  const behind = { "x-forwarded-proto": "https", "x-forwarded-for": "198.51.100.1, 203.0.113.9" };
  const bearer = (token) => ({ authorization: `Bearer ${token}` });
  for (const host of ["127.0.0.1", "0.0.0.0"]) {
    // The port of an address that is not this machine's own is compared, so it is the same both times.
    const port = host === "0.0.0.0" ? ["--port", String(portFor(workspace))] : [];
    const trusted = ["--trusted-proxy", PROXY, "--allow-origin", "https://ok.example"];
    daemon = await start({ args: ["--host", host, ...port, ...trusted] });
    const log = logOf(daemon);
    const from = (localAddress) => ({ host: "127.0.0.1", port: daemon.url.port, localAddress });
    for (const [step, address, headers] of [
      ["past the proxy", "127.0.0.1", { ...bearer(owner.token), ...behind }],
      ["from the proxy, not over https", PROXY, bearer(owner.token)],
      ["from the proxy, over http", PROXY, { ...bearer(owner.token), ...behind, "x-forwarded-proto": "http" }],
      ["from the proxy, over https", PROXY, { ...bearer(owner.token), ...behind }],
      ["from the proxy, by the public name", PROXY, { ...bearer(viewer.token), ...behind, host: "orrery.example" }],
      ["from the proxy, for nobody", PROXY, behind],
      ["from the proxy, with no client named", PROXY, { "x-forwarded-proto": "https" }],
      ["from an allowed page", PROXY, { ...bearer(viewer.token), ...behind, origin: "https://ok.example" }],
      ["from another page", PROXY, { ...bearer(viewer.token), ...behind, origin: "https://ok.example:444" }],
      ["with a credential in the address", PROXY, behind],
    ]) {
      const path = step.includes("address") ? `/rpc?token=${owner.token}` : "/rpc";
      const {
        status,
        headers: got,
        body,
      } = await send(from(address), {
        path,
        headers: { ...JSON_TYPE, ...headers },
        body: HELLO_BODY,
      }).answer;
      record(`${host}: hello ${step}`, { status, headers: got, ok: body?.ok, error: body?.error });
    }
    await proof(`${host}: from the proxy`, { ...asking(laptop.id), ...behind }, { connect: from(PROXY) });
    for (const address of ["127.0.0.1", PROXY])
      record(
        `${host}: /health from ${address}`,
        await send(from(address), { method: "GET", path: "/health", headers: {} }).answer,
      );
    await log(`behind a proxy at ${host}`);
    await daemon.stop();
  }

  // A sidecar reaches it over a socket of its own, which only its user may open.
  const dir = join(home, "sidecar");
  mkdirSync(dir, { mode: 0o700 });
  const socketPath = join(dir, "proxy.sock");
  const here = ["--port", "0", "--cwd", workspace, "--proxy-socket"];
  await attempt("a sidecar's socket without credentials", [...here, socketPath, "--unauthenticated-loopback"]);
  await attempt("a sidecar's socket beside the tailnet's", [...here, socketPath, "--tailnet-ingress", `${dir}/other`]);
  await attempt("a sidecar's socket at a path that is not whole", [...here, "proxy.sock"]);
  await attempt("a sidecar's socket in a directory that is not there", [...here, join(dir, "none", "proxy.sock")]);
  chmodSync(dir, 0o750);
  await attempt("a sidecar's socket in a directory others may read", [...here, socketPath]);
  chmodSync(dir, 0o700);
  writeFileSync(socketPath, "mine");
  await attempt("a sidecar's socket where a file is", [...here, socketPath]);
  record("the file that was there", readFileSync(socketPath, "utf8"));
  symlinkSync(socketPath, join(dir, "link.sock"));
  await attempt("a sidecar's socket where a link is", [...here, join(dir, "link.sock")]);
  const own = join(dir, "own.sock");
  // No daemon opens it on another system.
  if (process.platform !== "linux") await attempt("a sidecar's socket", [...here, own]);
  else {
    daemon = await start({ args: ["--proxy-socket", own] });
    const log = logOf(daemon);
    record("its socket may be opened by", (lstatSync(own).mode & 0o777).toString(8));
    const caddy = { "x-forwarded-proto": "https", "x-forwarded-for": "192.0.2.10", host: "orrery.example.test" };
    const token = bearer(laptop.token);
    for (const [step, headers] of [
      ["with a credential", { ...token, ...caddy }],
      ["over http", { ...token, ...caddy, "x-forwarded-proto": "http" }],
      ["without a credential", caddy],
      ["through a funnel", { ...token, ...caddy, "tailscale-funnel-request": "?1" }],
      ["with a header of the tailnet", { ...token, ...caddy, "tailscale-app-capabilities": "{}" }],
      ["from a page", { ...token, ...caddy, origin: "https://orrery.example.test" }],
    ]) {
      const answer = await send({ socketPath: own }, { headers: { ...JSON_TYPE, ...headers }, body: HELLO_BODY })
        .answer;
      record(`the sidecar ${step}`, { ...answer, body: { ok: answer.body?.ok, error: answer.body?.error } });
    }
    await proof("over the sidecar's socket", { ...asking(laptop.id), ...caddy }, { connect: { socketPath: own } });
    await log("a sidecar");
    await attempt("a second one at the socket of the first", [
      "--port",
      "0",
      "--cwd",
      workspace,
      "--proxy-socket",
      own,
    ]);
    await daemon.stop();
    record("its socket is gone with it", !existsSync(own));
  }

  // What it says of the image it runs from, and to whom.
  const digest = `sha256:${"0f".repeat(32)}`;
  const image = `ghcr.io/example/orrery-server:0.9.0@${digest}`;
  for (const [step, more] of [
    ["in an image", { ORRERY_DEPLOYMENT_KIND: "container", ORRERY_DEPLOYMENT_IMAGE: image }],
    ["in an image without a digest", { ORRERY_DEPLOYMENT_KIND: "container", ORRERY_DEPLOYMENT_IMAGE: "one:1" }],
    ["in an image it does not name", { ORRERY_DEPLOYMENT_KIND: "container" }],
    [
      "kept by another",
      { ORRERY_DEPLOYMENT_ADAPTER: "wire", ORRERY_DEPLOYMENT_MANIFEST: "m-1", ORRERY_DEPLOYMENT_RING: "two" },
    ],
  ]) {
    daemon = await start({ env: more });
    for (const [name, as, minor] of [
      ["the owner", owner.token, 171],
      ["an older owner", owner.token, 159],
      ["a client", laptop.token, 171],
      ["a viewer", viewer.token, 171],
    ]) {
      const { result } = await daemon.call("hello", { ...HELLO, protocol: { major: 2, minor } }, { as, quiet: true });
      record(`${step}: what ${name} is told of it`, {
        deployment: result.deployment ?? null,
        minor: result.protocol.minor,
      });
    }
    await daemon.stop();
  }

  // With nothing turned on there is no proof, and no sidecar's socket.
  daemon = await start({ env: { ORRERY_EXPERIMENTAL: "", ORRERY_INCUBATING: "" } });
  await proof("where it is not offered", asking(laptop.id), {
    connect: { host: daemon.url.hostname, port: daemon.url.port },
  });
  await daemon.stop();
  daemon = await start({ args: ["--unauthenticated-loopback"] });
  await proof("where there are no credentials", asking(laptop.id), {
    connect: { host: daemon.url.hostname, port: daemon.url.port },
  });
  await daemon.stop();
}
