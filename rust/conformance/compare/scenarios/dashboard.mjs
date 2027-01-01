/** The daemon's own web page (the `daemon-dashboard` flag): signing in, its reads, its files and signing out. */
import { everyFeature } from "../features.mjs";

export const about = "the dashboard: sign-in by credential and by approval, its reads, events and files";
export const env = everyFeature;
export const args = ["--dashboard"];

const API = "/dashboard/api";

export async function run(daemon) {
  const { call, must, http, url, token } = daemon;
  await call("hello", { protocol: { major: 2, minor: 0 }, client: "compare/1.0.0" });
  await call("dashboard.status", {});
  await call("dashboard.sessions.list", {});
  for (const path of [
    "/dashboard",
    "/dashboard/",
    "/dashboard/nothing.js",
    "/dashboard/../secret",
    "/dashboard/%2e%2e/x",
  ])
    await http(`GET ${path}`, { method: "GET", path });
  await http("HEAD /dashboard/", { method: "HEAD", path: "/dashboard/" });
  await http("POST /dashboard/", { path: "/dashboard/", body: "{}" });

  const page = {
    origin: url.origin,
    "x-orrery-dashboard": "1",
    "content-type": "application/json",
    "sec-fetch-site": "same-origin",
  };
  const cookieOf = (answer) =>
    answer.headers
      ?.find((line) => /^set-cookie: /i.test(line))
      ?.slice("set-cookie: ".length)
      .split(";")[0] ?? "none=1";
  const ask = (step, method, path, { cookie, headers = page, body } = {}) =>
    http(step, { method, path: `${API}${path}`, headers: { ...headers, ...(cookie && { cookie }) }, body });

  await ask("sign in with nothing", "POST", "/session", { body: "{}" });
  await ask("sign in with a wrong token", "POST", "/session", { body: JSON.stringify({ credential: "orca1.x.y" }) });
  await ask("sign in as the owner", "POST", "/session", { body: JSON.stringify({ credential: token }) });
  for (const name of Object.keys(page)) {
    const { [name]: _, ...headers } = page;
    await ask(`a session without ${name}`, "GET", "/session", { headers });
  }
  await ask("a session from another page", "GET", "/session", { headers: { ...page, origin: "http://example.com" } });
  await ask("no session", "GET", "/session");

  // A browser that shows a code, and the owner who approves it.
  const start = async (name) => {
    const started = await ask(`${name} asks to sign in`, "POST", "/signin", { body: "{}" });
    return { cookie: cookieOf(started), code: started.body.code ?? started.body.result?.code ?? "none" };
  };
  const first = await start("a browser");
  await ask("it waits", "POST", "/signin/wait", { cookie: first.cookie, body: "{}" });
  await call("dashboard.signin.pending", {});
  await call("dashboard.signin.approve", { code: "AAAA-AAAA" });
  await must("dashboard.signin.approve", { code: first.code });
  const signedIn = await ask("it is in", "POST", "/signin/wait", { cookie: first.cookie, body: "{}" });
  const cookie = cookieOf(signedIn);
  const second = await start("another browser");
  await call("dashboard.signin.deny", { code: second.code });
  await call("dashboard.signin.deny", { code: second.code });
  await ask("the other one is refused", "POST", "/signin/wait", { cookie: second.cookie, body: "{}" });

  await ask("who it is", "GET", "/session", { cookie });
  const rpc = (method, params) =>
    ask(`the page asks ${method} ${JSON.stringify(params)}`, "POST", "/rpc", {
      cookie,
      body: JSON.stringify({ kind: "request", id: 7, method, params }),
    });
  const { runs } = await must("runs.list", {});
  for (const [method, params] of [
    ["dashboard.session", {}],
    ["dashboard.overview", {}],
    ["dashboard.runs", { limit: 2 }],
    ["dashboard.runs", { status: ["failed"] }],
    ["dashboard.runs", { limit: 0 }],
    ["dashboard.run", { runId: runs[0].id }],
    ["dashboard.run", { runId: "run_none" }],
    ["dashboard.attention", {}],
    ["dashboard.agents", {}],
    ["dashboard.fleet", {}],
    ["dashboard.files", { runId: runs[0].id }],
    ["dashboard.files", { runId: "run_none" }],
    ["runs.list", {}],
    ["runs.cancel", { runId: runs[0].id }],
  ]) {
    await rpc(method, params);
    await call(method, params);
  }
  await call("dashboard.sessions.list", {});
  const socket = await daemon.socket("a socket", {});
  await socket.request(1, "dashboard.watch", {});
  socket.drain("the answer to dashboard.watch");
  socket.close();
  await ask("it signs out", "DELETE", "/session", { cookie });
  await ask("it is out", "GET", "/session", { cookie });
  await call("dashboard.sessions.list", {});
}
