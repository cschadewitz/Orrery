/**
 * Those who watch while runs change (`dashboard.watch`, the page's event stream and `mobile.watch`): who is told
 * what is stale, how often at most, and what ends a watch.
 */
import { request } from "node:http";
import { headersOf } from "../daemon.mjs";
import { everyFeature } from "../features.mjs";
import { pair } from "../phone.mjs";
import { prepare as alerting } from "./phone-alerts.mjs";
import { settled } from "./permissions.mjs";

export const about = "browsers, phones and clients that watch while runs change, and lose what let them watch";
export const env = everyFeature;
export const prepare = alerting;

const API = "/dashboard/api";
/** A change of the same thing is told once in this time at most, less what a clock may be wrong by. */
const APART_MS = 1_000 - 50;
/** After this nothing that was held back is still to come. */
const REST_MS = 2_500;

/** One who may see the run that fails and nothing else. */
const ONLY = ["--workflow-scope", "fails", "--runs-scope", "all"];

const later = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

/**
 * What a watcher was told, by what it is about: how a burst is cut into messages is a matter of speed, and the
 * last position is not. Two reasons that fall into one message are a plain change (`mergeReason` in the daemon's
 * mobile-watch.ts), so two that came apart are one here as well.
 */
function told(messages) {
  const about = new Map();
  const others = [];
  for (const { at, message } of messages) {
    if (!/\.invalidated$/.test(message.method ?? "")) {
      others.push(message);
      continue;
    }
    const { seq, ...params } = message.params;
    const key = JSON.stringify([message.method, { ...params, reason: undefined }]);
    const one = about.get(key) ?? { method: message.method, params, apart: true, times: [] };
    if (one.params.reason !== params.reason) one.params = { ...params, reason: "changed" };
    // A position never goes back. What expired has none.
    one.forward = (one.forward ?? true) && !(seq < one.seq);
    one.seq = seq ?? one.seq;
    one.times.push(at);
    about.set(key, one);
  }
  const invalidated = [...about.values()].map(({ times, ...one }) => ({
    ...one,
    apart: times.every((at, i) => i === 0 || at - times[i - 1] >= APART_MS),
  }));
  const order = ({ method, params: { collection, runId = "" } }) => `${method} ${collection} ${runId === "" ? 0 : 1}`;
  return { others, invalidated: invalidated.sort((a, b) => (order(a) < order(b) ? -1 : 1)) };
}

export async function session({ start, cli }) {
  const issue = async (name, ...more) =>
    JSON.parse(await cli(["auth", "issue", name, "--preset", "viewer", ...more, "--json"]));
  const viewer = await issue("viewer");
  const narrow = await issue(
    "narrow",
    ...["runs.read", "artifacts.read"].flatMap((may) => ["--permission", may]),
    ...ONLY,
  );
  const telemetry = JSON.parse(await cli(["auth", "issue", "telemetry", "--preset", "dashboard", "--json"]));
  const daemon = await start({ args: ["--dashboard"] });
  const { must, call, until, record, url } = daemon;
  const watchers = new Map();

  /** A socket that watches with `method`, as `token`. */
  const socket = async (name, method, token, params = {}) => {
    const opened = await daemon.socket(`${name}: a socket`, { headers: { authorization: `Bearer ${token}` } });
    if (!opened) return;
    const messages = [];
    const seen = opened.messages;
    // The moment each came, which the messages themselves do not say.
    const { push } = seen;
    seen.push = (message) => {
      messages.push({ at: performance.now(), message });
      return push.call(seen, message);
    };
    record(`${name}: ${method}`, await opened.request(1, method, params));
    messages.splice(0);
    watchers.set(name, { messages, again: () => opened.request(2, method, params), close: () => opened.close() });
  };

  const page = {
    origin: url.origin,
    "x-orrery-dashboard": "1",
    "content-type": "application/json",
    "sec-fetch-site": "same-origin",
  };
  const signIn = async (name, credential) => {
    const answer = await daemon.http(`${name} signs in`, {
      path: `${API}/session`,
      headers: page,
      body: JSON.stringify({ credential }),
    });
    return answer.headers
      .find((line) => line.startsWith("set-cookie: "))
      .slice(12)
      .split(";")[0];
  };
  /** The event stream of the page with `cookie`. */
  const stream = (name, cookie) =>
    new Promise((resolve) => {
      const messages = [];
      const came = (message) => messages.push({ at: performance.now(), message });
      const headers = { ...page, cookie, accept: "text/event-stream" };
      const to = { host: url.hostname, port: url.port, path: `${API}/events`, headers, agent: false };
      const sent = request(to, (answer) => {
        let text = "";
        answer.setEncoding("utf8").on("data", (chunk) => {
          text += chunk;
          for (let end = text.indexOf("\n\n"); end >= 0; end = text.indexOf("\n\n")) {
            const [event, data] = text.slice(0, end).split("\n");
            text = text.slice(end + 2);
            // That it is still there is said now and then.
            if (event.startsWith(":")) continue;
            came(data === undefined ? { event } : { method: event.slice(7), params: JSON.parse(data.slice(6)) });
          }
        });
        answer.once("close", () => came({ ended: answer.complete, left: text }));
        record(`${name}: the event stream`, { status: answer.statusCode, headers: headersOf(answer.rawHeaders) });
        watchers.set(name, { messages, close: () => sent.destroy() });
        resolve();
      });
      sent.once("error", () => came({ broken: true }));
      sent.end();
    });

  /** Do `what`, let it rest, and record what everyone was told of it. */
  const watched = async (step, what) => {
    const result = await what();
    await later(REST_MS);
    for (const [name, { messages }] of watchers) record(`${step}: ${name}`, told(messages.splice(0)));
    return result;
  };
  /** Wait until all of `names` were told what `matches`: some of it only once the daemon looks at them again. */
  const heard = async (names, matches) => {
    const all = () => names.every((name) => watchers.get(name).messages.some(({ message }) => matches(message)));
    for (const end = Date.now() + 20_000; !all() && Date.now() < end;) await later(50);
  };
  /** Wait until these watch no more. */
  const over = (...names) => heard(names, (message) => "closed" in message || "ended" in message);
  let asked = 0;
  const admit = async (workflowId, vars = {}) =>
    (await must("runs.admit", { workflowId, vars, idempotencyKey: `watched-${++asked}` })).runId;
  const waits = async (runId) =>
    (await until("inputs.list", { runId }, ({ inputs }) => inputs.length > 0)).result.inputs[0];
  const ended = (runId) => until("runs.get", { runId }, settled);
  const fails = async () => ended(await admit("fails"));

  // Who may watch what.
  const phones = {};
  const scopes = {
    "a phone": undefined,
    "a narrow phone": { workflows: ["fails"], runs: "all" },
    "a phone of its own": { workflows: "*", runs: "owned" },
    "a phone to change": undefined,
    "a phone to lose": undefined,
  };
  for (const [name, scope] of Object.entries(scopes))
    phones[name] = await pair(daemon, name, { scope, quiet: true, confirming: true });
  // Shows which phone is which, before any is named by its id.
  await call("devices.list", {});
  const { token: phone } = phones["a phone"];
  await call("dashboard.watch", {});
  await call("mobile.watch", {}, { as: phone });
  await socket("the owner as a phone", "mobile.watch", daemon.token);
  await socket("a phone as a dashboard", "dashboard.watch", phone);
  await socket("too much said", "dashboard.watch", viewer.token, { more: true });
  await socket("too much said by a phone", "mobile.watch", phone, { more: true });
  for (const { close } of watchers.values()) close();
  watchers.clear();

  await socket("the owner", "dashboard.watch", daemon.token);
  await socket("a viewer", "dashboard.watch", viewer.token);
  await socket("a narrow viewer", "dashboard.watch", narrow.token);
  await socket("one with telemetry", "dashboard.watch", telemetry.token);
  for (const [name, { token }] of Object.entries(phones)) await socket(name, "mobile.watch", token);
  const cookies = {};
  for (const [name, { token }] of Object.entries({ "a page": viewer, "a narrow page": narrow, "a lost page": viewer }))
    await stream(name, (cookies[name] = await signIn(name, token)));
  for (const name of ["a viewer", "a phone"]) record(`${name} asks again`, await watchers.get(name).again());

  await watched("nothing happened", () => {});
  await watched("a run failed", fails);
  const waiting = await watched("a run waits", async () => {
    const runId = await admit("waits");
    return { runId, requestId: (await waits(runId)).id };
  });
  await watched("it was answered", async () => {
    await must("inputs.answer", { requestId: waiting.requestId, optionId: "approve" });
    await ended(waiting.runId);
  });
  const asking = () => admit("asks", { by: "asker", play: "one" });
  const live = await watched("an agent asks", async () => {
    const runId = await asking();
    return { runId, input: await waits(runId) };
  });
  await watched("it was allowed", async () => {
    await must("inputs.answer", { requestId: live.input.id, live: live.input.live.target, optionId: "allow" });
    await ended(live.runId);
  });
  await watched("a run was cancelled as its agent asked", async () => {
    const runId = await asking();
    await waits(runId);
    await must("runs.cancel", { runId });
    await ended(runId);
  });
  await watched("many runs in a row", async () => {
    const runs = [];
    for (let i = 0; i < 12; i++) runs.push(await admit("fails"));
    for (const runId of runs) await until("runs.get", { runId }, settled);
  });

  // What let them watch changes, and is taken away.
  const { enrollmentId } = phones["a phone to change"];
  await watched("a phone has another name", () => must("devices.rename", { enrollmentId, label: "Another" }));
  await watched("and a run failed", fails);
  await watched("a phone may do more", async () => {
    await must("devices.setMode", { enrollmentId, mode: "commands" });
    await heard(["a phone to change"], ({ params }) => params?.collection === "session");
  });
  await watched("and another run failed", fails);
  await watched("a phone is lost", async () => {
    await must("devices.revoke", { enrollmentId: phones["a phone to lose"].enrollmentId });
    await over("a phone to lose");
  });
  await watched("and one more run failed", fails);
  await watched("a page signs out", async () => {
    const headers = { ...page, cookie: cookies["a lost page"] };
    await daemon.http("a lost page signs out", { method: "DELETE", path: `${API}/session`, headers });
    await over("a lost page");
  });
  await watched("a credential is revoked", async () => {
    await cli(["auth", "revoke", narrow.credential.id]);
    await over("a narrow viewer", "a narrow page");
  });
  await watched("and a last run failed", fails);

  // More than there may be: of one page, and of one credential.
  for (let i = 1; i <= 5; i++) await stream(`stream ${i} of a page`, cookies["a page"]);
  for (let i = 1; i <= 17; i++) await socket(`socket ${i} of the owner`, "dashboard.watch", daemon.token);
  await watched("a run failed before so many", fails);

  await daemon.stop();
  await later(500);
  for (const [name, { messages }] of watchers) record(`the daemon stopped: ${name}`, told(messages.splice(0)));
}
