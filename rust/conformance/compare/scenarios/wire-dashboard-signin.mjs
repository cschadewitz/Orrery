/** Signing in to the dashboard by a code that the owner approves: who may, what limits it, how it ends. */
import { everyFeature } from "../features.mjs";
import { needsAddresses } from "../systems.mjs";
import { auditOf, credentialsOf } from "./wire-auth.mjs";
import { nextMillisecond, pageOf } from "./wire-dashboard-browser.mjs";

export const about = "the dashboard's sign-in by approval: approvers, wrong codes, limits, and its notifications";
export const env = everyFeature;
export const args = ["--dashboard"];

const ADDRESSES = [2, 3, 4, 5, 6].map((last) => `127.0.0.${last}`);
export const prepare = () => needsAddresses(...ADDRESSES);

export async function run(daemon) {
  const { call, must, record } = daemon;
  const { issue, revoke } = credentialsOf(daemon, env);
  const everything = { workflows: "*", runs: "all" };
  await must("dashboard.status", {});
  const viewer = await issue("viewer", { preset: "viewer" });
  const screen = await issue("screen", { preset: "dashboard" });
  const operator = await issue("operator", { preset: "operator" });
  const writer = await issue("writer", { permissions: ["config.read", "config.write"], scope: everything });
  const granter = await issue("granter", {
    permissions: ["config.read", "config.write", "permissions.grant"],
    scope: everything,
  });
  const brief = await issue("brief", { preset: "owner", ttlMs: 3_600_000 });
  const audit = auditOf(daemon);
  const sockets = {};
  for (const [name, credential] of [["owner"], ["viewer", viewer], ["writer", writer]]) {
    sockets[name] = await daemon.socket(`${name} opens a socket`, {
      ...(credential && { headers: { authorization: `Bearer ${credential.token}` } }),
    });
    await sockets[name].request("told", "subscribe", { methods: ["dashboard.signin.changed"] });
    sockets[name].drain(`${name} wants to know who asks`);
  }
  let asked = 0;
  const section = async (step) => {
    for (const [name, socket] of Object.entries(sockets)) {
      // An answer after them shows that all there was to tell has come.
      await socket.request(++asked, "hello", {});
      record(
        `what ${name} was told: ${step}`,
        socket.messages.splice(0).filter(({ kind }) => kind === "notification"),
      );
    }
    await audit(step);
  };

  const pages = ADDRESSES.map((localAddress) =>
    pageOf(daemon, { connect: { localAddress }, name: `${localAddress}: ` }),
  );
  const [first, second, third, fourth, fifth] = pages;
  const begin = async (page, step, cookie) => {
    await nextMillisecond();
    const answer = await page.ask(`${step} asks`, "POST", "/signin", { body: "{}", cookie });
    return { page, step, code: answer.body.code ?? "none", cookie: page.cookiesOf(answer)[0] ?? "none=1" };
  };
  const wait = ({ page, step, cookie }, how = "", sent = cookie) =>
    page.ask(`${step} waits${how}`, "POST", "/signin/wait", { body: "{}", cookie: sent });
  const pending = () => call("dashboard.signin.pending", {});
  await pending();

  // Approved: with an end of its own, by a code typed as people type.
  const one = await begin(first, "one");
  await wait(one);
  await pending();
  for (const params of [
    { code: one.code, expiresAt: "2026-01-01T00:00:00.000Z" },
    { code: one.code, expiresAt: "2099-01-01T00:00:00.000Z" },
    { code: one.code, expiresAt: "tomorrow" },
    { code: one.code, preset: "owner" },
    { code: one.code, extra: true },
    { code: "0000-0000" },
    { code: "" },
    {},
  ])
    await call("dashboard.signin.approve", params);
  const typed = one.code.replace("-", " ").toLowerCase();
  const expiresAt = new Date(Date.now() + 3 * 3_600_000).toISOString();
  const approved = await call(
    "dashboard.signin.approve",
    { code: typed, preset: "viewer", expiresAt },
    { quiet: true },
  );
  record("one is approved by its code in small letters", approved);
  await call("dashboard.signin.approve", { code: one.code });
  const [session] = first.cookiesOf(await wait(one));
  await wait(one, " once more");
  await first.ask("who one is", "GET", "/session", { cookie: session });
  await call("dashboard.sessions.list", {});
  await section("one");

  // A cookie of somebody who waits is no session, and is good once, as it was given.
  const two = await begin(first, "two");
  const value = two.cookie.split("=")[1];
  for (const [how, sent] of [
    ["no cookie", undefined],
    ["a guessed one", `orrery-dash-pending=${"A".repeat(value.length)}`],
    ["it twice", `${two.cookie}; ${two.cookie}`],
    ["it under a session's name", `orrery-dash=${value}`],
    ["it under its name elsewhere", `__Host-orrery-dash-pending=${value}`],
    ["a session's cookie", session],
  ])
    await wait(two, ` with ${how}`, sent);
  for (const cookie of [two.cookie, `orrery-dash=${value}`]) {
    await first.ask("who two is before it is in", "GET", "/session", { cookie });
    await first.rpc("dashboard.overview", {}, { cookie });
    await first.ask("two's events before it is in", "GET", "/events", { cookie });
  }
  await call("dashboard.signin.deny", { code: two.code, extra: true });
  await call("dashboard.signin.deny", { code: two.code });
  await call("dashboard.signin.deny", { code: two.code });
  await wait(two);
  await section("two");

  // Three wrong codes, whoever typed them, end whoever waits.
  const three = await begin(first, "three");
  await begin(first, "a fourth from one address");
  for (const code of ["2222-2222", "3333-3333"]) await call("dashboard.signin.approve", { code });
  await wait(three);
  await call("dashboard.signin.deny", { code: "4444-4444" });
  await wait(three);
  await call("dashboard.signin.approve", { code: three.code });
  await section("three");

  // One browser has one request: a new one takes the place of its last.
  const four = await begin(second, "four");
  const again = await begin(second, "four", four.cookie);
  await pending();
  await wait(four, " with its older cookie");
  // Who may approve: only a credential that could issue what this makes.
  for (const [name, { token }] of Object.entries({ viewer, screen, operator, writer, granter }))
    for (const [method, params] of [
      ["dashboard.signin.pending", {}],
      ["dashboard.signin.approve", { code: again.code }],
      ["dashboard.signin.approve", { code: again.code, preset: "viewer" }],
    ]) {
      const { body } = await daemon.exchange({
        headers: { "content-type": "application/json", authorization: `Bearer ${token}` },
        body: JSON.stringify({ kind: "request", id: 1, method, params }),
      });
      record(`${name}: ${method} ${params.preset ?? ""}`, body);
    }
  await pending();
  // Nothing outlives who approved it.
  const { result } = await call("dashboard.signin.approve", { code: again.code }, { as: brief.token });
  await call("dashboard.status", {});
  // What was made for it is a credential like others: without it, it is not let in.
  if (result?.credentialId) await revoke(result.credentialId);
  await wait(again);
  await section("four");

  // Five wait at once, and no more, whoever asks.
  const waiting = [];
  for (const [page, name] of [
    [second, "five"],
    [third, "six"],
    [third, "seven"],
    [third, "eight"],
    [fourth, "nine"],
  ])
    waiting.push(await begin(page, name));
  await begin(fourth, "a sixth at once");
  await begin(fourth, "a seventh at once");
  await begin(fifth, "a thirteenth in a minute");
  await pending();
  await call("dashboard.signin.deny", { code: waiting[1].code });
  await must("dashboard.signin.approve", { code: waiting[0].code });
  await section("five at once");
  await pending();
  await wait(waiting[0]);
  for (const one of waiting.slice(1, 3)) await wait(one);
}
