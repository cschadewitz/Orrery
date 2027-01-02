/**
 * Requests to the dashboard made up at random. Each is a good one in which some of what the daemon looks at
 * is replaced: the method, the path, every header that its gate reads, the cookie, the envelope and the
 * parameters. Between them the sessions they use are opened, looked at and ended.
 */
import { chance, exchangeRaw } from "../chance.mjs";
import { everyFeature } from "../features.mjs";
import { nextMillisecond } from "./wire-dashboard-browser.mjs";

export const about = "the dashboard's gate, sessions, reads and files, asked with requests made up at random";
export const env = everyFeature;

/** Each round is a daemon of its own: its limits count for a minute, so a round has to be shorter. */
const ROUNDS = 4;
const REQUESTS = 400;
/** A credential may read 120 times a minute. How soon it may again is a matter of speed. */
const READS = 110;
const PRINCIPALS = [
  ["watcher", "--preset", "viewer"],
  ["narrow", "--preset", "client", "--workflow-scope", "compare"],
  ["alice", "--preset", "client", "--runs-scope", "owned"],
];
const API = "/dashboard/api";
const STATUSES = ["waiting", "running", "succeeded", "failed", "canceled", "cancelled", "interrupted", "queued"];

export async function session({ start, cli }) {
  const random = chance();
  const issued = [];
  for (const [name, ...options] of PRINCIPALS)
    issued.push(JSON.parse(await cli(["auth", "issue", name, ...options, "--json"])).token);
  for (let round = 0; round < ROUNDS; round++) {
    const daemon = await start({ args: ["--dashboard"] });
    await play(daemon, random, [daemon.token, ...issued]);
    await daemon.stop();
  }
}

async function play(daemon, random, tokens) {
  const { url, record, call, must } = daemon;
  const { below, one, maybe, mostly } = random;
  const { runs } = await must("runs.list", {});
  /** Every session cookie there was, each with whose it is, and every cookie of a browser that waits. */
  const sessions = [];
  const waiting = [];
  const codes = [];
  const reads = new Map(tokens.map((token) => [token, 0]));
  /** What the reads answered that a later one may name. */
  const seen = { revisions: ["none"], cursors: ["none"] };
  const files = ["/dashboard/"];
  let signIns = 0;
  let asked = 0;

  const headers = ({ cookie, authority = url.host, type = "application/json" }) => {
    const wrong = 0.06;
    const list = [
      ["Host", mostly(wrong, [authority, ...HOSTS(url)])],
      ["Origin", mostly(wrong, [`http://${authority}`, ...ORIGINS(url)])],
      ["X-Orrery-Dashboard", mostly(wrong, ["1", "0", "", " 1 ", "1, 1", "true", "01", undefined])],
      [
        "Sec-Fetch-Site",
        mostly(wrong, ["same-origin", undefined, "none", "same-site", "cross-site", "Same-Origin", ""]),
      ],
      ["Content-Type", mostly(wrong, [type, ...TYPES])],
      ["Cookie", cookie],
    ];
    if (maybe(0.1)) list.push(one(MORE_HEADERS(url)));
    // A header sent twice, in any case, and in any order.
    if (maybe(0.04)) list.push(one(list));
    if (maybe(0.1)) list.sort(() => 0).reverse();
    return list
      .filter(([, value]) => value !== undefined)
      .map(([name, value]) => [mostly(0.1, [name, name.toLowerCase(), name.toUpperCase()]), value]);
  };

  /** What was sent, without what is new on each run in a form that the comparison does not know. */
  const plain = (text) =>
    [...tokens, ...tokens.map((token) => token.slice(0, -1)), url.port]
      .reduce((all, own, at) => all.replaceAll(own, own === url.port ? "port" : `<token ${at}>`), text)
      .replace(/x{100,}/, ({ length }) => `${length} times x`);

  /** Send it, and write down what was asked and answered. */
  const send = async (step, { method, path, body, ...rest }) => {
    const list = headers(rest);
    const bytes = Buffer.from(body ?? "", "utf8");
    if (body !== undefined || maybe(0.05)) list.push(["Content-Length", String(bytes.length)]);
    list.push(["Connection", "close"]);
    // The sessions are listed by when they were last used.
    await nextMillisecond();
    const head = [`${method} ${path} HTTP/1.1`, ...list.map(([name, value]) => `${name}: ${value}`)].join("\r\n");
    const answer = await exchangeRaw(url, Buffer.concat([Buffer.from(`${head}\r\n\r\n`, "latin1"), bytes]));
    // The daemon takes back the cookie of a session that is over.
    if (cookies(answer).includes("orrery-dash="))
      for (const session of sessions) if (rest.cookie === session.cookie) session.ended = true;
    if (answer.headers) answer.headers = answer.headers.map(untimed);
    // The revision of an answer with the host in it changes with the second sample of the processors.
    const { result } = answer.body ?? {};
    // A machine that is busy may not have it in time, and then says that.
    const { state, reason } = result?.data?.host ?? {};
    if (state === "ok" || reason === "busy") result.revision = typeof result.revision;
    record(`${step} #${++asked}`, { head: plain(head).split("\r\n"), body: body && plain(body), answer });
    return answer;
  };
  const cookies = (answer) => (answer.headers ?? []).flatMap((line) => /^set-cookie: ([^;]+)/.exec(line)?.[1] ?? []);
  const keep = (answer, token) => {
    for (const cookie of cookies(answer)) if (/^orrery-dash=./.test(cookie)) sessions.push({ cookie, token });
  };

  /** A cookie header around the session that is meant: alone, among others, spelled otherwise, or not at all. */
  const dressed = (cookie) => {
    const [name, value] = [cookie.slice(0, cookie.indexOf("=")), cookie.slice(cookie.indexOf("=") + 1)];
    return mostly(0.12, [
      cookie,
      undefined,
      "",
      `a=b; ${cookie}`,
      `${cookie}; ${cookie}`,
      `${cookie};${name}=`,
      `  ${name} = ${value} ;`,
      `${name}="${value}"`,
      `${name.toUpperCase()}=${value}`,
      `${name}=${value.slice(0, -1)}`,
      `${name}=${value}A`,
      `${name}=${encodeURIComponent(`${value}/`)}`,
      `${name}; ${cookie}`,
      `x${name}=1; =2; ${cookie}`,
      `__Host-${cookie}`,
      `${cookie}, ${cookie}`,
    ]);
  };
  /** One that is still open mostly, and now and then any there ever was. */
  const openOnes = () => sessions.filter(({ ended }) => !ended);
  const anySession = () => {
    const open = openOnes();
    return one(open.length > 0 && maybe(0.95) ? open : [...sessions, { cookie: "orrery-dash=none" }]);
  };

  const signIn = async () => {
    signIns++;
    const token = one(tokens);
    const credential = mostly(0.3, [token, `${token} `, token.slice(0, -1), "", 7, null, [token], daemon.home]);
    const body = mostly(0.2, [
      JSON.stringify({ credential }),
      "",
      "null",
      "[]",
      "{",
      JSON.stringify(token),
      JSON.stringify({ credential, more: 1 }),
      `{"credential":"x","credential":${JSON.stringify(credential)}}`,
      JSON.stringify({ credential, padding: "x".repeat(4096) }),
      JSON.stringify({ Credential: credential }),
      `\ufeff${JSON.stringify({ credential })}`,
    ]);
    const before = sessions.length > 0 && maybe(0.3) ? dressed(anySession().cookie) : undefined;
    keep(await send("sign in", { method: "POST", path: `${API}/session`, body, cookie: before }), token);
  };
  const askOwner = async () => {
    const answer = await send("ask to be let in", {
      method: "POST",
      path: `${API}/signin`,
      body: mostly(0.3, ["{}", "", "x", undefined]),
      cookie: waiting.length > 0 && maybe(0.3) ? dressed(one(waiting)) : undefined,
    });
    waiting.push(...cookies(answer));
    if (answer.body?.code) codes.push(answer.body.code);
  };
  const awaitOwner = async () => {
    const cookie = waiting.length > 0 ? dressed(one(waiting)) : undefined;
    keep(await send("wait for the owner", { method: "POST", path: `${API}/signin/wait`, body: "{}", cookie }));
  };
  const decide = async () => {
    const code = codes.length > 0 ? one(codes) : "AAAA-AAAA";
    const spelled = mostly(0.3, [code, code.toLowerCase(), code.replace("-", ""), ` ${code} `, "ABCD-EFGH", "", 7]);
    const method = `dashboard.signin.${one(["approve", "approve", "deny"])}`;
    record(`${method} #${++asked}`, await call(method, { code: spelled }, { quiet: true }));
  };

  const parameters = () => {
    const pick = (usual) => (maybe(0.2) ? one(JUNK) : usual());
    const fields = {
      limit: () => 1 + below(200),
      cursor: () => one(seen.cursors),
      since: () => one(seen.revisions),
      status: () => Array.from({ length: 1 + below(3) }, () => one(STATUSES)),
      runId: () => one(runs).id,
      daemon: () => one(["member", "this"]),
      protocol: () => one([{ major: 2, minor: 200 }, { major: 2, minor: 0 }, { major: 1, minor: 9 }, { major: 2 }]),
    };
    const method = mostly(0.1, [one(READ_METHODS), "runs.list", "dashboard.watch", "dashboard.status", "hello", "", 7]);
    const params = {};
    for (const name of FIELDS[method] ?? []) if (name === "runId" || maybe(0.3)) params[name] = pick(fields[name]);
    if (maybe(0.05)) params[one([...Object.keys(fields), "more", "__proto__", "constructor"])] = pick(fields.limit);
    return { method, params: maybe(0.05) ? one(JUNK) : params };
  };
  const envelope = ({ method, params }) => {
    const whole = { kind: "request", id: asked, method, params };
    if (maybe(0.1)) whole[one(["kind", "id", "method", "more"])] = one([...JUNK, "request", "response", -1, 0.5]);
    if (maybe(0.05)) delete whole[one(Object.keys(whole))];
    const text = JSON.stringify(whole);
    return mostly(0.06, [
      text,
      text.slice(0, -1),
      `${text}${text}`,
      `[${text}]`,
      ` \n${text}\t`,
      `\ufeff${text}`,
      `${text.slice(0, -1)},"method":"dashboard.session"}`,
      JSON.stringify({ ...whole, padding: "x".repeat(65_536) }),
      "",
      "null",
    ]);
  };
  const ask = async () => {
    const { cookie, token } = anySession();
    if ((reads.get(token) ?? 0) >= READS) return;
    reads.set(token, (reads.get(token) ?? 0) + 1);
    const read = parameters();
    const answer = await send(`${read.method} ${JSON.stringify(read.params)}`, {
      method: mostly(0.03, ["POST", "GET", "PUT", "post"]),
      path: mostly(0.05, [
        `${API}/rpc`,
        `${API}/rpc?x=1`,
        `${API}/rpc/`,
        `${API}/RPC`,
        `${API}//rpc`,
        `${API}/%72pc`,
        "/rpc",
      ]),
      body: envelope(read),
      cookie: dressed(cookie),
    });
    const { revision, data } = answer.body?.result ?? {};
    if (revision && revision !== "string") seen.revisions.push(revision);
    for (const page of Object.values(data ?? {})) if (page?.value?.nextCursor) seen.cursors.push(page.value.nextCursor);
  };

  const file = async () => {
    const path = one(files);
    const answer = await send("a file", {
      method: mostly(0.2, ["GET", "HEAD", "OPTIONS", "POST", "DELETE", "PATCH"]),
      path: mostly(0.5, [path, ...PATHS(path)]),
      cookie: maybe(0.2) ? dressed(anySession().cookie) : undefined,
      type: undefined,
    });
    if (files.length === 1 && typeof answer.body?.text === "string")
      files.push(
        ...[...answer.body.text.matchAll(/(?:src|href)="([^"]+)"/g)].map(
          ([, to]) => new URL(to, `${url.origin}/dashboard/`).pathname,
        ),
      );
  };
  const whoIs = () =>
    send("who it is", {
      method: mostly(0.2, ["GET", "HEAD", "OPTIONS", "PUT"]),
      path: mostly(0.1, [`${API}/session`, `${API}/session/`, `${API}/session?`, `${API}/Session`]),
      cookie: dressed(anySession().cookie),
    });
  const stream = () =>
    send("the events", {
      method: mostly(0.2, ["GET", "HEAD", "POST"]),
      path: `${API}/events`,
      cookie: dressed(anySession().cookie),
    });
  const signOut = () =>
    send("sign out", { method: "DELETE", path: `${API}/session`, cookie: dressed(anySession().cookie) });
  const revoke = async () => {
    const { sessions: open } = await must("dashboard.sessions.list", {});
    await call("dashboard.sessions.revoke", { id: open.length > 0 ? one(open).id : "ds_none" });
  };

  await signIn();
  for (let turn = 0; turn < REQUESTS; turn++) {
    const [share, open] = [below(100), openOnes().length];
    if (signIns < 5 && (open < 2 || share < 2)) await signIn();
    else if (share < 5) await askOwner();
    else if (share < 9) await decide();
    else if (share < 14) await awaitOwner();
    else if (share < 30) await file();
    else if (share < 38) await whoIs();
    else if (share < 41) await stream();
    else if (share < 43 && open > 1) await signOut();
    else if (share < 45 && open > 1) await revoke();
    else await ask();
  }
  await call("dashboard.sessions.list", {});
  await call("dashboard.signin.pending", {});
}

/** A header without how many seconds are left of a minute or of a week, which is a matter of speed. */
const untimed = (line) =>
  line.replace(/^(retry-after: )([1-5]?\d|60)$/, "$1soon").replace(/(; Max-Age=)604[78]\d\d$/, "$1a week");

const READ_METHODS = [
  "dashboard.session",
  "dashboard.overview",
  "dashboard.runs",
  "dashboard.runs",
  "dashboard.run",
  "dashboard.attention",
  "dashboard.agents",
  "dashboard.fleet",
  "dashboard.files",
];
const FIELDS = {
  "dashboard.overview": ["since", "protocol"],
  "dashboard.runs": ["status", "cursor", "limit", "since", "daemon"],
  "dashboard.run": ["runId", "since", "daemon"],
  "dashboard.attention": ["cursor", "limit", "since", "daemon"],
  "dashboard.agents": ["since", "daemon"],
  "dashboard.files": ["runId", "since", "daemon"],
};
/** What no parameter is. */
const JUNK = [
  null,
  true,
  0,
  -1,
  1.5,
  201,
  1e21,
  "",
  " ",
  "x",
  "é\u0000",
  "\ud800",
  "y".repeat(300),
  [],
  {},
  [[]],
  ["succeeded", "succeeded"],
  { length: 1 },
  { major: 2, minor: 0, more: 1 },
];
const HOSTS = ({ port }) => [
  undefined,
  "",
  `localhost:${port}`,
  `LOCALHOST:${port}`,
  `[::1]:${port}`,
  `127.1:${port}`,
  `127.0.0.1.:${port}`,
  "127.0.0.1",
  "localhost",
  `127.0.0.1:${port} `,
  `127.0.0.1:0${port}`,
  `example.com:${port}`,
  `127.0.0.1:${port}, localhost:${port}`,
  `user@127.0.0.1:${port}`,
  `127.0.0.1:${port}/x`,
];
const ORIGINS = ({ port }) => [
  undefined,
  "null",
  "",
  `HTTP://127.0.0.1:${port}`,
  `http://127.0.0.1:${port}/`,
  `https://127.0.0.1:${port}`,
  `http://localhost:${port}`,
  "http://127.0.0.1",
  "http://example.com",
  `http://127.0.0.1:${port} http://example.com`,
];
const TYPES = [
  undefined,
  "",
  "application/json; charset=utf-8",
  "Application/JSON ;x",
  "text/plain",
  "application/json, text/plain",
  "application/jsonp",
  ";application/json",
  "text/plain;application/json",
];
const MORE_HEADERS = ({ port }) => [
  ["X-Forwarded-For", "127.0.0.1"],
  ["X-Forwarded-For", ""],
  ["X-Forwarded-Host", `127.0.0.1:${port}`],
  ["X-Forwarded-Proto", "https"],
  ["Forwarded", "for=127.0.0.1"],
  ["X-Real-IP", "10.0.0.1"],
  ["Via", "1.1 box"],
  ["Tailscale-User-Login", "a@example.com"],
  ["Authorization", "Bearer x"],
  ["Accept-Encoding", "gzip, br"],
  ["Accept", "text/html"],
  ["Range", "bytes=0-3"],
  ["If-None-Match", "*"],
  ["If-Modified-Since", "Thu, 24 Dec 2026 00:00:00 GMT"],
  ["Upgrade-Insecure-Requests", "1"],
  ["X-HTTP-Method-Override", "DELETE"],
  ["Sec-Fetch-Mode", "navigate"],
  ["Referer", "http://example.com/"],
];
const PATHS = (path) => [
  "/dashboard",
  "/dashboard?x",
  "/dashboard/?x=1",
  `${path}?v=2`,
  `${path}/`,
  `${path}/..`,
  `/${path}`,
  path.toUpperCase(),
  path.replace("/dashboard/", "/dashboard//"),
  path.replace("/dashboard/", "/dashboard/./"),
  path.replace("/dashboard/", "/dashboard/x/../"),
  path.replace("/dashboard/", "/dashboard/%2e%2e/dashboard/"),
  path.replace("/dashboard/", "/dashboard%2f"),
  path.replace("/dashboard/", "/%64ashboard/"),
  path.replace("/dashboard/", "/dashboard;x/"),
  path.replace("/dashboard/", "/dashboard\\"),
  `${path}%00`,
  `${path}%`,
  `${path}%zz`,
  `${path};x`,
  `${path}.map`,
  "/dashboard/index.html",
  "/dashboard/assets/",
  "/dashboard/api",
  "/dashboard/api/",
  "/dashboard/api/nothing",
  "/dashboard/api/session",
  "/dashboard/api/events",
  "/dashboard/constructor",
  "/dashboard/__proto__",
  "/dashboards/",
  "/",
];
