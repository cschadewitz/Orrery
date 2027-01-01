/**
 * The dashboard on the local network (`--dashboard-lan`): a listener with TLS of its own. It needs a private
 * address of this machine. Where there is none, a network namespace has one (rust/conformance/README.md).
 */
import { execFileSync } from "node:child_process";
import { chmodSync, readFileSync, rmSync, statSync } from "node:fs";
import { connect as connectPlain, createServer } from "node:net";
import { networkInterfaces } from "node:os";
import { join } from "node:path";
import { checkServerIdentity as nameIsWrong, connect as connectTls } from "node:tls";
import { everyFeature } from "../features.mjs";

export const about = "the dashboard on the local network: its certificate, TLS, names and peers";
export const env = everyFeature;

const PRIVATE = /^(10\.|192\.168\.|172\.(1[6-9]|2\d|3[01])\.)/;
const ANSWER_MS = 5_000;

/** A certificate and key by OpenSSL, as an owner brings them. */
function owned(home, name, ...args) {
  const [cert, key] = [join(home, `${name}.crt`), join(home, `${name}.key`)];
  const made = ["-keyout", key, "-out", cert, "-days", "90", "-subj", `/CN=${name}`];
  execFileSync("openssl", ["req", "-x509", "-nodes", ...args, ...made], { stdio: "ignore" });
  return { cert, key };
}

/**
 * How the listener answers a TLS handshake of somebody who trusts the certificate in the file `trusted`
 * alone. The certificate is told by its fingerprint, and `name` says whether it is one for where they
 * went. Which alert it refuses with is up to the TLS library: OpenSSL and rustls have their own.
 */
const shake = (at, trusted, options) =>
  new Promise((resolve) => {
    let name;
    const checkServerIdentity = (...asked) => {
      name = nameIsWrong(...asked)?.code ?? "right";
    };
    const ca = readFileSync(trusted);
    const socket = connectTls({ host: at.hostname, port: at.port, ca, checkServerIdentity, ...options });
    const end = (value) => {
      socket.destroy();
      resolve(value);
    };
    socket.setTimeout(ANSWER_MS, () => end("no answer"));
    socket.once("error", (error) => end({ refused: /ALERT|^ECONNRESET$/.test(error.code) || error.code }));
    socket.once("secureConnect", () =>
      end({
        protocol: socket.getProtocol(),
        application: socket.alpnProtocol,
        certificate: socket.getPeerCertificate().fingerprint256,
        name,
      }),
    );
  });

/** A port of `address` that nothing listens on: `serve` takes no `0` here. */
const freePort = (address) =>
  new Promise((resolve, reject) => {
    const server = createServer().once("error", reject);
    server.listen(0, address, () => {
      const { port } = server.address();
      server.close(() => resolve(port));
    });
  });

/** Whether HTTP comes back on a connection without TLS. OpenSSL hangs up, and rustls sends an alert first. */
const speakPlainly = (at, text) =>
  new Promise((resolve) => {
    const socket = connectPlain(Number(at.port), at.hostname, () => socket.end(text));
    const chunks = [];
    socket.setTimeout(ANSWER_MS, () => socket.destroy(new Error("no answer")));
    socket.on("data", (chunk) => chunks.push(chunk));
    socket.once("error", (error) => resolve({ error: error.code ?? error.message }));
    socket.once("close", () => resolve({ answered: Buffer.concat(chunks).includes("HTTP/") }));
  });

export async function session({ workspace, home, start, attempt, cli, record }) {
  const held = Object.values(networkInterfaces()).flat();
  const address = held.find((one) => one.family === "IPv4" && !one.internal && PRIVATE.test(one.address))?.address;
  if (!address) throw new Error("this machine has no private address: see rust/conformance/README.md");
  const lan = `${address}:${await freePort(address)}`;
  const here = ["--port", "0", "--cwd", workspace, "--dashboard"];
  const elliptic = ["-newkey", "ec", "-pkeyopt", "ec_paramgen_curve:prime256v1"];
  const mine = owned(home, "mine", ...elliptic);
  const other = owned(home, "other", ...elliptic);
  const pem = ({ cert, key }) => ["--dashboard-tls-cert", cert, "--dashboard-tls-key", key];

  for (const args of [
    ["--dashboard-lan", "0.0.0.0:6723"],
    ["--dashboard-lan", "[::]:6723"],
    ["--dashboard-lan", "8.8.8.8:6723"],
    ["--dashboard-lan", "100.64.0.1:6723"],
    ["--dashboard-lan", "10.255.255.254:6723"],
    ["--dashboard-lan", "fe80::1:6723"],
    ["--dashboard-lan", "[fe80::1]:6723"],
    ["--dashboard-lan", "[fe80::1%nowhere]:6723"],
    ["--dashboard-lan", address],
    ["--dashboard-lan", `${address}:`],
    ["--dashboard-lan", `${address}:0`],
    ["--dashboard-lan", `${address}:65536`],
    ["--dashboard-lan", "orrery.lan:6723"],
    ["--dashboard-name", "orrery.lan"],
    ["--dashboard-lan", lan, "--dashboard-name", "https://orrery.lan"],
    ["--dashboard-lan", lan, "--dashboard-name", "192.168.1.1"],
    ["--dashboard-lan", lan, "--dashboard-allow", "0.0.0.0/0"],
    ["--dashboard-lan", lan, "--dashboard-allow", "100.64.0.0/10"],
    ["--dashboard-lan", lan, "--dashboard-allow", "10.0.0.0"],
    ["--dashboard-lan", lan, "--dashboard-allow", "10.0.0.0/33"],
    ["--dashboard-lan", lan, "--dashboard-tls-cert", mine.cert],
    ["--dashboard-lan", lan, ...pem({ cert: mine.cert, key: other.key })],
    ["--dashboard-lan", lan, ...pem({ cert: mine.key, key: mine.cert })],
    ["--dashboard-lan", lan, ...pem({ cert: join(home, "none.crt"), key: mine.key })],
    ["--dashboard-lan", lan, "--host", "0.0.0.0"],
  ])
    await attempt(`serve ${args.join(" ")}`, [...here, ...args]);

  const at = new URL(`https://${lan}`);
  // Windows keeps the two in a directory of their own, which only their owner can open.
  const auth = join(workspace, "auth", ...(process.platform === "win32" ? ["dashboard-lan"] : []));
  const [made, key] = ["cert", "key"].map((part) => join(auth, `dashboard-lan.${part}.pem`));
  const open = async (args, by) => {
    const daemon = await start({ args: ["--dashboard", "--dashboard-lan", lan, ...args], by });
    await daemon.call("dashboard.status", {});
    return daemon;
  };

  const daemon = await open(["--dashboard-name", "orrery.lan", "--dashboard-name", "Box.Example"]);
  await cli(["dashboard", "status"]);
  await cli(["dashboard", "status", "--json"]);
  for (const [step, options] of [
    ["TLS as it comes", {}],
    ["TLS 1.3 alone", { minVersion: "TLSv1.3" }],
    ["TLS 1.2 alone", { maxVersion: "TLSv1.2" }],
    ["TLS 1.1", { minVersion: "TLSv1", maxVersion: "TLSv1.1", ciphers: "DEFAULT@SECLEVEL=0" }],
    ["TLS for a name", { servername: "orrery.lan" }],
    ["TLS for another name", { servername: "example.com" }],
    ["TLS for HTTP/1.1", { ALPNProtocols: ["http/1.1"] }],
    ["TLS for HTTP/2 or HTTP/1.1", { ALPNProtocols: ["h2", "http/1.1"] }],
    ["TLS for HTTP/2 alone", { ALPNProtocols: ["h2"] }],
  ])
    record(step, await shake(at, made, options));
  record("no TLS", await speakPlainly(at, "GET /dashboard/ HTTP/1.1\r\nHost: x\r\n\r\n"));

  const page = {
    origin: at.origin,
    "x-orrery-dashboard": "1",
    "content-type": "application/json",
    "sec-fetch-site": "same-origin",
  };
  // Some of these ask for a host that the certificate does not name.
  const tls = { ca: readFileSync(made), checkServerIdentity: () => undefined };
  const ask = (step, method, path, { headers, body } = {}) =>
    daemon.http(step, { method, path, headers, body, at, tls });
  const signIn = JSON.stringify({ credential: daemon.token });
  for (const [method, path] of [
    ["GET", "/dashboard"],
    ["GET", "/dashboard/"],
    ["HEAD", "/dashboard/"],
    ["GET", "/dashboard/nothing.js"],
    ["GET", "/"],
    ["GET", "/health"],
    ["POST", "/rpc"],
    ["GET", "/socket"],
    ["POST", "/link/proof"],
    ["OPTIONS", "/dashboard/api/session"],
  ])
    await ask(`${method} ${path}`, method, path);
  const bearer = { authorization: `Bearer ${daemon.token}`, "content-type": "application/json" };
  const hello = JSON.stringify({ kind: "request", id: 1, method: "runs.list", params: {} });
  await ask("a call with the owner's token", "POST", "/rpc", { headers: bearer, body: hello });
  await ask("the page's call with the owner's token", "POST", "/dashboard/api/rpc", {
    headers: { ...page, ...bearer },
    body: hello,
  });

  // The address or a name it was given, with its port, and a page from there.
  for (const [host, origin] of [
    ["orrery.lan", "https://orrery.lan"],
    ["box.example", "https://box.example"],
    ["BOX.example", "https://box.example"],
    ["orrery.lan", "http://orrery.lan"],
    ["orrery.lan", "https://box.example"],
    ["example.com", "https://example.com"],
    ["127.0.0.1", "https://127.0.0.1"],
  ]) {
    const headers = { ...page, host: `${host}:${at.port}`, origin: `${origin}:${at.port}` };
    await ask(`a page of ${origin} at ${host}`, "POST", "/dashboard/api/session", { headers, body: signIn });
  }
  await ask("a name without the port", "GET", "/dashboard/", { headers: { host: "orrery.lan" } });
  await ask("forwarded by a proxy", "GET", "/dashboard/", { headers: { "x-forwarded-for": "127.0.0.1" } });

  const cookieOf = ({ headers }) =>
    headers
      .find((line) => line.startsWith("set-cookie: "))
      ?.slice(12)
      .split(";")[0];
  const signedIn = await ask("a browser signs in", "POST", "/dashboard/api/session", { headers: page, body: signIn });
  const inside = { ...page, cookie: cookieOf(signedIn) ?? "none=1" };
  await ask("who it is", "GET", "/dashboard/api/session", { headers: inside });
  const overview = JSON.stringify({ kind: "request", id: 7, method: "dashboard.attention", params: {} });
  await ask("the page asks", "POST", "/dashboard/api/rpc", { headers: inside, body: overview });
  const asked = await ask("a browser asks to be let in", "POST", "/dashboard/api/signin", {
    headers: page,
    body: "{}",
  });
  await cli(["dashboard", "pending"]);
  await cli(["dashboard", "approve", asked.body.code, "--json"]);
  await ask("it is in", "POST", "/dashboard/api/signin/wait", {
    headers: { ...page, cookie: cookieOf(asked) },
    body: "{}",
  });
  await cli(["dashboard", "sessions"]);
  await daemon.http("its cookie at the other listener", {
    method: "GET",
    path: "/dashboard/api/session",
    headers: { ...inside, origin: daemon.url.origin },
  });
  await daemon.stop();

  // The certificate stays while it says what is asked, and only if its key is the owner's alone.
  // The TypeScript daemon ("node") goes on with one that the daemon under comparison made, and the other way.
  const [box, orrery] = ["box.example", "orrery.lan"].map((name) => ["--dashboard-name", name]);
  for (const [step, args, by] of [
    ["the same names", [...box, ...orrery]],
    ["the same names, by the other daemon", [...box, ...orrery], "node"],
    ["other names", [...orrery, "--dashboard-allow", "10.0.0.0/8"], "node"],
    ["these names, by the other daemon", [...orrery, "--dashboard-allow", "10.0.0.0/8"]],
    ["other names again", box],
  ]) {
    const again = await open(args, by);
    record(`the certificate of ${step}`, await shake(at, made));
    await again.stop();
  }
  const { mode } = statSync(key);
  chmodSync(key, 0o644);
  await attempt("serve with a key that others can read", [...here, "--dashboard-lan", lan]);
  chmodSync(key, mode);

  // Certificates that the owner brings.
  const rsa = owned(home, "rsa", "-newkey", "rsa:2048");
  for (const [step, pair] of [
    ["an elliptic certificate of the owner's", mine],
    ["an RSA certificate of the owner's", rsa],
  ]) {
    const brought = await open(pem(pair));
    record(step, await shake(at, pair.cert));
    await brought.stop();
  }
  // Their keys are new each time, and no daemon made them.
  for (const pair of [mine, other, rsa]) for (const file of Object.values(pair)) rmSync(file);
}
