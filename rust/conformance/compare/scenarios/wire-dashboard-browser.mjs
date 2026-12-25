/** What a browser may send the dashboard and what it is refused: cookies, origins, bodies, methods, addresses. */
import { everyFeature } from "../features.mjs";
import { needsAddresses } from "../systems.mjs";
import { auditOf, credentialsOf, send } from "./wire-auth.mjs";

export const about = "the dashboard's border: cookies, other sites, bodies, methods it refuses, paths of files";
export const env = everyFeature;
export const args = ["--dashboard"];
export const prepare = () => needsAddresses("127.0.0.2", "127.0.0.3", "127.0.0.4", "127.0.0.5");

const API = "/dashboard/api";

/** When to come back is counted from the first of several requests, and how long these took is not the point. */
const patient = (line) => line.replace(/^(retry-after: )(5[1-9]|60)$/, "$1within the minute");

/**
 * Lists of what browsers have here are the newest first, and two of one millisecond the older first. Whether
 * two that follow each other are of one is a matter of speed.
 */
export async function nextMillisecond() {
  await new Promise((resolve) => setTimeout(resolve, 2));
}

/**
 * A page of the dashboard at `origin`, reached through `connect` (see `send`). Its requests are recorded,
 * and the cookies it was given come back from them. `without` leaves a header out; `headers` adds to them.
 */
export function pageOf(daemon, { connect = {}, origin = daemon.url.origin, name = "" } = {}) {
  const to = { host: daemon.url.hostname, port: daemon.url.port, ...connect };
  const own = {
    origin,
    "x-orrery-dashboard": "1",
    "content-type": "application/json",
    "sec-fetch-site": "same-origin",
  };
  const ask = async (step, method, path, { cookie, headers, without = [], body } = {}) => {
    const all = { host: new URL(origin).host, ...own, ...headers, ...(cookie !== undefined && { cookie }) };
    for (const header of without) delete all[header];
    if (body !== undefined) all["content-length"] = String(Buffer.byteLength(body));
    const answer = await send(to, {
      method,
      path: path.startsWith("/dashboard") ? path : API + path,
      headers: all,
      body,
    }).answer;
    if (step) daemon.record(`${name}${step}`, { ...answer, headers: answer.headers?.map(patient) });
    return answer;
  };
  const cookiesOf = (answer) =>
    (answer.headers ?? [])
      .filter((line) => line.startsWith("set-cookie: "))
      .map((line) => line.slice("set-cookie: ".length).split(";")[0]);
  const signIn = async (step, credential, options) => {
    await nextMillisecond();
    const answer = await ask(step, "POST", "/session", { ...options, body: JSON.stringify({ credential }) });
    return cookiesOf(answer)[0];
  };
  /** One read as the page makes it. */
  const rpc = (method, params, options = {}) =>
    ask(options.quiet ? undefined : `asks ${method} ${JSON.stringify(params) ?? ""}`, "POST", "/rpc", {
      ...options,
      body: JSON.stringify({ kind: "request", id: 7, method, params }),
    });
  return { ask, signIn, rpc, cookiesOf, connect: to, own };
}

export async function run(daemon) {
  const { url, token, must, record } = daemon;
  const { issue, revoke } = credentialsOf(daemon, env);
  const viewer = await issue("viewer", { preset: "viewer" });
  const screen = await issue("screen", { preset: "dashboard" });
  const client = await issue("alice", { preset: "client" });
  const gone = await issue("gone", { preset: "viewer" });
  await revoke(gone.id);
  const audit = auditOf(daemon);
  const page = pageOf(daemon);
  const { ask, rpc } = page;
  const cookie = await page.signIn("the owner signs in", token);
  const value = cookie.split("=")[1];
  const read = JSON.stringify({ kind: "request", id: 7, method: "dashboard.session", params: {} });

  // What is a session: this cookie, once, by this name, whole.
  const others = await pageOf(daemon, { connect: { localAddress: "127.0.0.2" } }).signIn(
    "a viewer signs in",
    viewer.token,
  );
  for (const [step, sent] of [
    ["no cookie", undefined],
    ["an empty cookie", "orrery-dash="],
    ["a guessed cookie", `orrery-dash=${"A".repeat(value.length)}`],
    ["a cookie cut short", `orrery-dash=${value.slice(0, -1)}`],
    ["a longer cookie", `orrery-dash=${value}A`],
    ["the cookie twice", `${cookie}; ${cookie}`],
    ["the cookie beside another's", `${cookie}; ${others}`],
    ["the cookie by the name it has elsewhere", `__Host-orrery-dash=${value}`],
    ["the cookie by its older name", `orca-dash=${value}`],
    ["the cookie in quotes", `orrery-dash="${value}"`],
    ["the cookie in capitals", `ORRERY-DASH=${value}`],
    ["the token as the cookie", `orrery-dash=${token}`],
    ["the cookie among others", ` a=b;; =; c ;${cookie};x=${value}`],
  ]) {
    await ask(`who it is with ${step}`, "GET", "/session", { cookie: sent });
    await ask(`a read with ${step}`, "POST", "/rpc", { cookie: sent, body: read });
  }
  const bearer = { authorization: `Bearer ${token}` };
  await ask("a read with the token as a header", "POST", "/rpc", { headers: bearer, body: read });
  await ask("the events with the token as a header", "GET", "/events", { headers: bearer });
  await audit("cookies");

  // And nothing but the dashboard takes it.
  const body = JSON.stringify({ kind: "request", id: 1, method: "runs.list", params: {} });
  await daemon.http("/rpc with the cookie", { headers: { ...page.own, cookie }, body });
  await daemon.http("/rpc with the cookie, from no page", {
    headers: { cookie, "content-type": "application/json" },
    body,
  });
  await daemon.socket("/socket with the cookie", { headers: { cookie } });
  await daemon.socket("a socket at the dashboard", { path: `${API}/events`, headers: { cookie } });

  // Every request says where it came from.
  const elsewhere = [
    ["another origin", { origin: "https://evil.example" }],
    ["no origin of its own", { origin: "null" }],
    ["its origin over TLS", { origin: `https://${url.host}` }],
    ["its origin at another port", { origin: "http://127.0.0.1:1" }],
    ["its origin by another name", { origin: `http://localhost:${url.port}` }],
    ["another site", { "sec-fetch-site": "cross-site" }],
    ["the same site", { "sec-fetch-site": "same-site" }],
    ["nobody's page", { "sec-fetch-site": "none" }],
    ["another header", { "x-orrery-dashboard": "true" }],
    ["a rebound name", { host: "evil.example", origin: "http://evil.example" }],
    ["localhost as its name", { host: `localhost:${url.port}`, origin: `http://localhost:${url.port}` }],
    ["a relay's word", { "x-forwarded-for": "203.0.113.9" }],
    ["a relay's host", { "x-forwarded-host": "evil.example", "x-forwarded-proto": "https" }],
    ["Funnel", { "tailscale-funnel-request": "?1" }],
  ];
  const routes = [
    ["GET", "/session"],
    ["DELETE", "/session"],
    ["POST", "/session", "{}"],
    ["POST", "/rpc", read],
    ["POST", "/signin", "{}"],
    ["POST", "/signin/wait", "{}"],
    ["GET", "/events"],
  ];
  // The two that would be let in take what they ask for: a sign-in, an ended session, an open stream.
  const harmless = (name, [method, path]) =>
    name !== "localhost as its name" || (method === "GET" && path === "/session") || path === "/rpc";
  for (const [name, headers] of elsewhere)
    for (const [method, path, body] of routes)
      if (harmless(name, [method, path]))
        await ask(`${method} ${path} from ${name}`, method, path, { cookie, headers, body });
  for (const without of ["origin", "sec-fetch-site", "x-orrery-dashboard", "content-type"])
    for (const [method, path, body] of [routes[0], routes[3]])
      await ask(`${method} ${path} without ${without}`, method, path, { cookie, without: [without], body });
  await ask("a page that only says who linked to it", "POST", "/rpc", {
    cookie,
    without: ["origin"],
    headers: { referer: `${url.origin}/dashboard/` },
    body: read,
  });
  for (const type of ["text/plain", "application/x-www-form-urlencoded", "multipart/form-data; boundary=x", "", "json"])
    await ask(`a read as ${type || "nothing"}`, "POST", "/rpc", {
      cookie,
      headers: { "content-type": type },
      body: read,
    });
  await ask("a read as JSON in UTF-8", "POST", "/rpc", {
    cookie,
    headers: { "content-type": "Application/JSON ; charset=utf-8" },
    body: read,
  });
  for (const [method, path] of [
    ["OPTIONS", "/rpc"],
    ["OPTIONS", "/session"],
    ["PUT", "/session"],
    ["GET", "/rpc"],
    ["HEAD", "/session"],
    ["POST", "/events"],
    ["GET", "/signin"],
    ["GET", "/nothing"],
    ["GET", ""],
    ["GET", "/"],
  ])
    await ask(`${method} ${API}${path}`, method, `${API}${path}`, {
      cookie,
      headers: { "access-control-request-method": "POST", "access-control-request-headers": "x-orrery-dashboard" },
    });
  for (const [method, path] of [
    ["GET", "/session"],
    ["POST", "/rpc"],
    ["GET", "/dashboard/"],
  ])
    await ask(`${method} ${path} with a token in the URL`, method, `${path}?token=${token}`, {
      cookie,
      ...(method === "POST" && { body: read }),
    });
  await audit("where a request came from");

  // Bodies: too large, no JSON, no request, and one that comes too slowly.
  const large = (bytes) => JSON.stringify({ credential: "A".repeat(bytes - 17) });
  const flood = pageOf(daemon, { connect: { localAddress: "127.0.0.3" } });
  for (const bytes of [4096, 4097])
    await flood.ask(`a sign-in of ${bytes} bytes`, "POST", "/session", { body: large(bytes) });
  for (const bytes of [65_536, 65_537])
    await ask(`a read of ${bytes} bytes`, "POST", "/rpc", { cookie, body: read + " ".repeat(bytes - read.length) });
  for (const text of [
    "",
    "null",
    "[]",
    `[${read}]`,
    `[${read},${body}]`,
    '{"kind":"notification","method":"runs.cancel","params":{}}',
    '{"kind":"request","id":7,"method":"dashboard.session","method":"runs.list","params":{}}',
    '{"kind":"request","id":7,"method":"runs.list","method":"dashboard.session","params":{}}',
    '{"kind":"request","id":7,"method":"toString","params":{}}',
    '{"kind":"request","id":7,"method":"dashboard.runs","params":{"daemon":"none"}}',
    '{"kind":"request","id":7,"method":"dashboard.session","params":{"extra":1}}',
  ])
    await ask(`the body ${text.slice(0, 120)}`, "POST", "/rpc", { cookie, body: text });
  const slow = (path, sent) => {
    const headers = { ...page.own, cookie, "content-length": "100" };
    return send(page.connect, { path: API + path, headers, first: sent }).answer;
  };
  const late = await Promise.all([slow("/session", '{"credential'), slow("/rpc", read.slice(0, 20))]);
  record("a sign-in and a read that never end", late);
  await audit("bodies");

  // Whoever signed in, no method but the dashboard's own is for a page: not one that reads either.
  const { methods } = await must("hello", { protocol: { major: 2, minor: 171 }, client: "compare/1.0.0" });
  const sessions = { owner: cookie, viewer: others };
  for (const [name, credential, address] of [
    ["the screen's", screen, "127.0.0.4"],
    ["a client", client, "127.0.0.5"],
  ])
    sessions[name] = await pageOf(daemon, { connect: { localAddress: address } }).signIn(
      `${name} signs in`,
      credential.token,
    );
  for (const [name, own] of Object.entries(sessions)) {
    const answers = {};
    const asked = name === "owner" ? methods : methods.filter((method) => /^(dashboard|runs|config)\./.test(method));
    for (const method of asked) {
      const { status, body } = await rpc(method, { nothing: "sensible" }, { cookie: own, quiet: true });
      answers[method] = { status, body };
    }
    record(`each method as ${name}`, answers);
  }
  await audit("methods");

  // The page's files, by every spelling of a path.
  const files = await ask("the page", "GET", "/dashboard/");
  const asset = /\/dashboard\/(assets\/[\w.-]+)/.exec(files.body?.text ?? "")?.[1] ?? "assets/none.js";
  for (const [path, options] of [
    ["/dashboard"],
    ["/dashboard?x=1"],
    ["/dashboard/index.html"],
    ["/dashboard/runs"],
    ["/dashboard/runs/run_1/"],
    ["/dashboard/deep/er/still"],
    [`/dashboard/${asset}`],
    [`/dashboard/${asset}`, { headers: { "if-none-match": '"x"' } }],
    [`/dashboard/${asset}/`],
    ["/dashboard/assets"],
    ["/dashboard/assets/"],
    ["/dashboard/assets/nothing.js"],
    ["/dashboard/favicon.ico"],
    ["/dashboard/robots.txt"],
    ["/dashboard/robots.txt/"],
    ["/dashboard/assets/../index.html"],
    ["/dashboard/assets/%2e%2e%2findex.html"],
    ["/dashboard/%69ndex.html"],
    [`/dashboard/${asset}%00`],
    ["/dashboard/.env"],
    ["/dashboard/./index.html"],
    ["/dashboard/../etc/passwd"],
    ["/dashboard/..%2f..%2fetc%2fpasswd"],
    ["/dashboard/%2e%2e/%2e%2e/etc/passwd"],
    ["/dashboard/%252e%252e/etc/passwd"],
    ["/dashboard/..\\..\\etc\\passwd"],
    ["/dashboard//etc/passwd"],
    ["/dashboard/assets//x.js"],
    ["/dashboard/%00"],
    ["/dashboard/%ff"],
    ["/dashboard/index.html;a=b"],
    ["/dashboard/~root"],
    ["/dashboardx"],
    ["/Dashboard/"],
    ["//dashboard/"],
    ["/dashboard/package.json"],
  ])
    await daemon.http(`the file ${path}${options ? " again" : ""}`.replace(asset, "ASSET"), {
      method: "GET",
      path,
      ...options,
    });
  for (const method of ["HEAD", "POST", "PUT", "OPTIONS", "DELETE"])
    await daemon.http(`${method} of a file`, { method, path: `/dashboard/${asset}` });
  for (const [name, headers] of [
    ["its own origin", { origin: url.origin }],
    ["another origin", { origin: "https://evil.example" }],
    ["no origin of its own", { origin: "null" }],
    [
      "a page elsewhere, as part of it",
      { "sec-fetch-site": "cross-site", "sec-fetch-mode": "no-cors", "sec-fetch-dest": "script" },
    ],
    ["a frame elsewhere", { "sec-fetch-site": "cross-site", "sec-fetch-mode": "navigate", "sec-fetch-dest": "iframe" }],
    [
      "a link elsewhere",
      { "sec-fetch-site": "cross-site", "sec-fetch-mode": "navigate", "sec-fetch-dest": "document" },
    ],
    ["the address bar", { "sec-fetch-site": "none", "sec-fetch-mode": "navigate", "sec-fetch-dest": "document" }],
    ["a rebound name", { host: "evil.example" }],
    ["a relay", { "x-forwarded-for": "203.0.113.9" }],
  ])
    for (const path of ["/dashboard/", `/dashboard/${asset}`])
      await daemon.http(`${path.replace(asset, "ASSET")} for ${name}`, { method: "GET", path, headers });
  await audit("files");
}
