/** Sessions of the dashboard: how many, how each ends, what a failed sign-in costs, and a daemon without them. */
import { everyFeature } from "../features.mjs";
import { needsAddresses } from "../systems.mjs";
import { HELLO, auditOf, credentialsOf, editCredential } from "./wire-auth.mjs";
import { pageOf } from "./wire-dashboard-browser.mjs";

export const about = "the dashboard's sessions: the cap, ends of every kind, failed sign-ins, and where there are none";
export const env = everyFeature;
export const prepare = () => needsAddresses("127.0.1.1", ...Array.from({ length: 11 }, (_, i) => `127.0.1.${20 + i}`));

const TTL = { ttlMs: 3_600_000 };

export async function session({ start, attempt, workspace }) {
  let daemon = await start({ args: ["--dashboard"] });
  const { issue, revoke } = credentialsOf(daemon, env);
  const { call, record } = daemon;
  const audit = auditOf(daemon);
  const from = (last, of = daemon) => pageOf(of, { connect: { localAddress: `127.0.1.${last}` } });
  const people = {};
  for (const [name, options] of [
    ["viewer", { preset: "viewer" }],
    ["screen", { preset: "dashboard" }],
    ["to be revoked", { preset: "viewer" }],
    ["to expire", { preset: "viewer", ...TTL }],
    ["to be narrowed", { preset: "viewer" }],
    ["to be scoped", { preset: "viewer" }],
    ["agents only", { permissions: ["agents.read"], scope: { workflows: "*", runs: "all" } }],
  ])
    people[name] = await issue(name.replaceAll(" ", "-"), options);
  const page = from(1);
  const cookies = {};
  for (const [name, { token }] of Object.entries(people)) cookies[name] = await page.signIn(`${name} signs in`, token);
  const list = () => call("dashboard.sessions.list", {});
  const who = (name) => page.ask(`who ${name} is`, "GET", "/session", { cookie: cookies[name] });
  await list();
  await call("dashboard.status", {});

  // The owner's methods are the owner's, on any credential's page too.
  for (const name of ["viewer", "screen"])
    for (const method of ["dashboard.status", "dashboard.sessions.list", "dashboard.sessions.revoke"])
      await call(method, {}, { as: people[name].token });

  // A session follows its credential, from one request to the next.
  await revoke(people["to be revoked"].id);
  editCredential(workspace, people["to expire"].id, (one) => (one.expiresAt = "2026-01-01T00:00:00Z"));
  editCredential(workspace, people["to be narrowed"].id, (one) => (one.permissions = ["agents.read"]));
  editCredential(workspace, people["to be scoped"].id, (one) => (one.scope = { workflows: [], runs: "owned" }));
  for (const name of ["to be revoked", "to expire", "to be narrowed", "to be scoped"]) {
    await who(name);
    await page.rpc("dashboard.overview", {}, { cookie: cookies[name] });
    await who(name);
  }
  await audit("credentials that changed");

  // Signing in again ends the session before it; signing out ends this one, once.
  const next = await page.signIn("the viewer signs in again", people.viewer.token, { cookie: cookies.viewer });
  await who("viewer");
  cookies.viewer = next;
  await who("viewer");
  for (const step of ["the viewer signs out", "the viewer signs out again"])
    await page.ask(step, "DELETE", "/session", { cookie: next });
  await who("viewer");
  await page.ask("nobody signs out", "DELETE", "/session");
  await audit("in and out");

  // By its public id, which is not its cookie.
  const { result } = await list();
  const target = result.sessions.find(({ principal }) => principal === "screen");
  for (const id of ["none", cookies.screen.split("=")[1], "", 7, target.id, target.id])
    record("a session is revoked by its id", await call("dashboard.sessions.revoke", { id }, { quiet: true }));
  await who("screen");
  // One whose credential ended is not listed, and that is when it ends.
  cookies.last = await page.signIn(
    "the last one signs in",
    (people.last = await issue("last", { preset: "viewer" })).token,
  );
  await list();
  await revoke(people.last.id);
  await list();
  await call("dashboard.status", {});
  await audit("revoked");

  // Thirty-two at once: one more takes the place of the one that was used least lately.
  const { token } = await issue("many", { preset: "dashboard" });
  const crowd = [];
  for (let i = 0; i < 31; i++) crowd.push(await page.signIn(undefined, token));
  await call("dashboard.status", {});
  await page.ask("the first of many is still in", "GET", "/session", { cookie: crowd[0] });
  for (let i = 0; i < 3; i++) await page.signIn(`one more than there may be (${i})`, token);
  for (const i of [0, 1, 2, 3]) await page.ask(`number ${i} of many`, "GET", "/session", { cookie: crowd[i] });
  await call("dashboard.status", {});
  await audit("many");

  // Five failures a minute for an address, thirty for the daemon, however good the next one is.
  const wrong = JSON.stringify({ credential: `orca1.${"A".repeat(12)}.${"B".repeat(43)}` });
  const fails = (last, times) =>
    Promise.all(Array.from({ length: times }, () => from(last).ask(undefined, "POST", "/session", { body: wrong })));
  const statuses = (answers) => answers.map(({ status }) => status).sort();
  record("eight wrong ones at once from one address", statuses(await fails(20, 8)));
  await from(20).signIn("a right one after them", token);
  await from(21).signIn("a right one from elsewhere", token);
  await page.ask("a session that was there before", "GET", "/session", { cookie: crowd[0] });
  for (const last of [22, 23, 24, 25]) record(`five wrong ones from another address`, statuses(await fails(last, 5)));
  record("three from the last", statuses(await fails(26, 3)));
  await from(27).signIn("a right one while there is room", token);
  record("ten more from two others", statuses([...(await fails(28, 2)), ...(await fails(29, 2))]).length);
  await from(30).signIn("a right one from an address that never failed", token);
  await audit("wrong ones", { counted: true });
  await daemon.stop();

  // No session outlives its daemon, and no other daemon has the owner's way to end one.
  daemon = await start({ args: ["--dashboard", "--read-only"] });
  await from(1).ask("a session of the daemon before", "GET", "/session", { cookie: crowd[0] });
  await from(1).signIn("the same credential signs in", token);
  for (const path of ["/signin", "/signin/wait"])
    await from(1).ask(`POST ${path} where nothing is written`, "POST", path, { body: "{}" });
  const named = async (step) => {
    const { result } = await daemon.call("hello", HELLO, { quiet: true });
    const own = (all) => all.filter((name) => name.startsWith("dashboard."));
    record(`the dashboard's methods ${step}`, { methods: own(result.methods), features: result.features ?? null });
  };
  await named("on a daemon that only reads");
  for (const [method, params] of [
    ["dashboard.status", {}],
    ["dashboard.sessions.list", {}],
    ["dashboard.sessions.revoke", { id: target.id }],
    ["dashboard.signin.pending", {}],
  ])
    await daemon.call(method, params);
  await daemon.stop();

  // Its flag on and no listener for it, then no flag: nothing answers there.
  for (const [step, args, more] of [
    ["with nothing to serve them on", [], {}],
    ["with the feature off", [], { ORRERY_INCUBATING: "", ORRERY_EXPERIMENTAL: "" }],
  ]) {
    daemon = await start({ args, env: more });
    await named(step);
    await daemon.call("dashboard.status", {});
    await daemon.call("dashboard.session", {});
    await daemon.call("dashboard.signin.pending", {});
    for (const [method, path, body] of [
      ["GET", "/session"],
      ["POST", "/session", JSON.stringify({ credential: daemon.token })],
      ["POST", "/signin", "{}"],
      ["GET", "/dashboard/"],
      ["GET", "/dashboard"],
    ])
      await from(1, daemon).ask(`${method} ${path} ${step}`, method, path, { body });
    await daemon.stop();
  }
  for (const [step, args, more] of [
    ["a dashboard without credentials", ["--dashboard", "--unauthenticated-loopback"]],
    ["a dashboard behind a proxy", ["--dashboard", "--trusted-proxy", "127.0.0.1"]],
    ["a dashboard with the feature off", ["--dashboard"], { ORRERY_INCUBATING: "", ORRERY_EXPERIMENTAL: "" }],
  ])
    await attempt(step, ["--port", "0", "--cwd", workspace, ...args], { env: more });
}
