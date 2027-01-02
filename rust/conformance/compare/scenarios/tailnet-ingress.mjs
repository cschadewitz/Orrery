/**
 * The listener for `tailscale serve` (`--tailnet-ingress`, the `tailnet-https` flag), which phones and browsers of
 * a tailnet come through. The daemon asks the Tailscale at a fixed path of the machine what it is, so a stand-in has
 * to lie there (rust/conformance/README.md): with a real one this scenario is not played.
 */
import { existsSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { request } from "node:http";
import { join } from "node:path";
import { TAILSCALE_CLI } from "../../../../packages/protocol/dist/tailnet.js";
import { headersOf } from "../daemon.mjs";
import { behind, callers, forwarded, lying, placesItRefuses, privateDirectory, strangers } from "../door.mjs";
import { everyFeature, noFeature } from "../features.mjs";
import { needsLinux } from "../systems.mjs";
import { oneFile } from "./dashboard-files.mjs";

const TAILSCALE = TAILSCALE_CLI.linux;
const STAND_IN = new URL("../tailscale/tailscale", import.meta.url);
const standsIn = () => existsSync(TAILSCALE) && readFileSync(TAILSCALE).equals(readFileSync(STAND_IN));

export const about = "the listener for `tailscale serve`: which Tailscale it takes, and phones and browsers through it";
export const env = everyFeature;
/** The address of the one file there is. */
let file;
export async function prepare(workspace) {
  needsLinux("no daemon opens this listener elsewhere");
  file = await oneFile(workspace);
}
export const programs = standsIn() ? [] : [`stand-in at ${TAILSCALE}`];

const NAME = "box.example.ts.net";
const CAPABILITY = "example.com/cap/orrery";
const API = "/dashboard/api";

const VERSION = {
  majorMinorPatch: "1.104.6",
  short: "1.104.6",
  long: "1.104.6-tabc1234def",
  isDev: false,
  daemonLong: "1.104.6-tabc1234def",
};
const STATUS = { BackendState: "Running", CertDomains: [NAME] };

export async function session(session) {
  const { workspace, home, start, attempt, cli, record } = session;
  const here = ["--port", "0", "--cwd", workspace];
  mkdirSync(join(home, "tailscale"));
  /** What `tailscale <command>` prints, or the script it is. */
  const tailscale = (command, answer) => {
    const text = typeof answer === "string" ? answer : `cat <<'END'\n${JSON.stringify(answer)}\nEND\n`;
    writeFileSync(join(home, "tailscale", command), text);
  };
  tailscale("version", VERSION);
  tailscale("status", STATUS);
  tailscale("serve", {});

  const opening = (path) => ["--tailnet-ingress", path];
  await placesItRefuses(session, opening);
  const socket = join(privateDirectory(home), "ingress.sock");
  for (const [step, args, more] of [
    ["the flag for it", opening(socket), { env: noFeature }],
    ["authentication", [...opening(socket), "--unauthenticated-loopback"]],
    ["the socket of its capability", ["--tailnet-app-capability", CAPABILITY]],
    ["a name for its capability", [...opening(socket), "--tailnet-app-capability", ""]],
    ["a domain for its capability", [...opening(socket), "--tailnet-app-capability", "orrery"]],
    ["a good domain for it", [...opening(socket), "--tailnet-app-capability", "Example.com/cap/orrery"]],
  ])
    await attempt(`serve without ${step}`, [...here, ...args], more);

  // What Tailscale says it is.
  const { daemonLong: _, ...alone } = VERSION;
  const both = (short, stamp = "-tabc1234def") => ({
    ...VERSION,
    majorMinorPatch: short,
    short,
    daemonLong: `${short}${stamp}`,
  });
  for (const [step, answer] of [
    ["an older release", both("1.104.3")],
    ["a newer one", both("1.106.0")],
    ["a newer one with another stamp", both("1.106.0", "-tabc1234def-h123")],
    ["a later major", both("2.104.6")],
    ["an earlier line", both("1.94.6")],
    ["a daemon of another release", { ...VERSION, daemonLong: "1.104.5-tabc1234def" }],
    ["no daemon", alone],
    ["a daemon of an unstable build", { ...VERSION, daemonLong: "1.104.6-dev20260101-tabc1234def" }],
    ["a daemon without a stamp", { ...VERSION, daemonLong: "1.104.6" }],
    ["a program of an unstable build", { ...VERSION, isDev: true }],
    ["a program that says two things", { ...VERSION, short: "1.104.6-dev" }],
    ["a program without a release", { daemonLong: VERSION.daemonLong }],
    ["a number for its release", { ...VERSION, majorMinorPatch: 1.104, short: 1.104 }],
    ["a list", [VERSION]],
    ["null", null],
    ["nothing", ":\n"],
    ["something else than JSON", "echo 1.104.6\n"],
    ["it, and fails", `cat <<'END'\n${JSON.stringify(VERSION)}\nEND\nexit 1\n`],
    ["it, and is killed", `cat <<'END'\n${JSON.stringify(VERSION)}\nEND\nkill -9 $$\n`],
    ["too much", `head -c 9000000 /dev/zero | tr '\\0' ' '; cat <<'END'\n${JSON.stringify(VERSION)}\nEND\n`],
    ["nothing for too long", "exec sleep 60\n"],
  ]) {
    tailscale("version", answer);
    await attempt(`serve where Tailscale says ${step}`, [...here, ...opening(socket)]);
  }
  record("what those leave", lying(socket));

  // The oldest that is taken, a stamp of another repository, a program that says more on its error output.
  tailscale("version", both("1.104.4", "-t0123456789-gabcdef0123"));

  // The name of this machine: without one there is no page through this door.
  const names = [
    ["no name", { CertDomains: null }],
    ["no names", { CertDomains: [] }],
    ["names that are none", { CertDomains: [7, "", "a b"] }],
    ["a name with a dash at its end", { CertDomains: ["box.example-"] }],
    ["something else than JSON", "echo no\n"],
    ["a name, and fails", `echo '${JSON.stringify(STATUS)}'\nexit 1\n`],
  ];
  for (const [step, answer] of names) {
    tailscale("status", answer);
    await attempt(`serve the page where Tailscale says ${step}`, [...here, ...opening(socket), "--dashboard"]);
  }
  for (const [step, answer] of [names[0], ["a name in capitals", { CertDomains: ["", "Box.Example.TS.net"] }]]) {
    tailscale("status", answer);
    const plain = await start({ args: opening(socket) });
    record(`the socket where Tailscale says ${step}`, lying(socket));
    await behind(plain, socket).call("runs.list", { limit: 1 });
    await behind(plain, socket).http("the page of a daemon that serves none", { method: "GET", path: "/dashboard/" });
    await plain.stop();
  }

  // With the page, and with a capability that the tailnet has to give.
  tailscale("status", STATUS);
  tailscale("serve", { AllowFunnel: { "Box.Example.ts.net:443": true } });
  const daemon = await start({
    args: [...opening(socket), "--tailnet-app-capability", CAPABILITY, "--dashboard"],
  });
  await cli(["dashboard", "status"]);
  await cli(["dashboard", "status", "--json"]);
  const granted = (value) => ({ "tailscale-app-capabilities": value });
  const headers = { ...forwarded(), ...granted(`{"${CAPABILITY}":[{}]}`) };
  await strangers(daemon, socket, headers, [
    ["without the capability", granted("{}")],
    ["with another capability", granted('{"example.com/cap/other":[{}]}')],
    ["with the capability and nothing in it", granted(`{"${CAPABILITY}":null}`)],
    ["with a name every object has", granted('{"__proto__":1}')],
    ["with a list of it", granted(`["${CAPABILITY}"]`)],
    ["with the name alone", granted(CAPABILITY)],
    ["with an encoded capability", granted(`=?utf-8?q?{"${CAPABILITY}":[]}?=`)],
    ["with no capabilities", granted("")],
    ["with the capability twice", granted([`{"${CAPABILITY}":[]}`, "{}"])],
  ]);
  await callers({ daemon, cli }, socket, headers);
  await browser({ daemon, cli, at: socket, headers });
  await daemon.stop();
  record("the socket of a daemon that stopped", lying(socket));

  // The one goes on with the sessions, the phones and the socket that the other left.
  for (const [by, signal] of [
    ["node", "SIGKILL"],
    [undefined, "SIGKILL"],
    ["node", "SIGTERM"],
  ]) {
    const next = await start({ args: [...opening(socket), "--dashboard"], by });
    await behind(next, socket).call("dashboard.sessions.list", {});
    await browser({ daemon: next, cli, at: socket, headers: forwarded(), ends: signal === "SIGTERM" });
    await next.stop(signal);
    record(`the socket after ${signal}`, lying(socket));
  }
}

const cookieOf = ({ headers }) =>
  headers
    ?.find((line) => line.startsWith("set-cookie: "))
    ?.slice(12)
    .split(";")[0] ?? "none=1";

/** The start of the event stream that a page gets through the socket. */
const stream = (at, headers) =>
  new Promise((resolve) => {
    const sent = request({ socketPath: at, path: `${API}/events`, headers, agent: false }, (answer) => {
      let text = "";
      const end = () => {
        sent.destroy();
        resolve({ status: answer.statusCode, headers: headersOf(answer.rawHeaders), text });
      };
      const timer = setTimeout(end, 10_000);
      answer.setEncoding("utf8").on("data", (more) => {
        text += more;
        if (!text.includes("\n\n")) return;
        clearTimeout(timer);
        end();
      });
      answer.once("end", end);
      answer.once("error", () => {});
    });
    sent.once("error", (error) => resolve({ hungUp: error.code ?? error.message }));
    sent.end();
  });

/** A browser at the name that the tailnet gives this machine: the page, both ways to sign in, and out again. */
async function browser({ daemon, cli, at, headers, ends = true }) {
  const through = behind(daemon, at, headers);
  const page = {
    origin: `https://${NAME}`,
    "x-orrery-dashboard": "1",
    "content-type": "application/json",
    "sec-fetch-site": "same-origin",
  };
  const signIn = JSON.stringify({ credential: daemon.token });
  const ask = (step, method, path, more = {}, body = undefined) =>
    through.http(step, { method, path, headers: { ...page, ...more }, body });
  for (const [step, more] of [
    ["under another name", { "x-forwarded-host": "example.com" }],
    ["under no name", { "x-forwarded-host": "" }],
    ["under its name in capitals", { "x-forwarded-host": NAME.toUpperCase() }],
    ["under its name with a port", { "x-forwarded-host": `${NAME}:443` }],
    ["under two names", { "x-forwarded-host": `example.com, ${NAME}` }],
    ["of another origin", { origin: "https://example.com" }],
    ["of the same name without TLS", { origin: `http://${NAME}` }],
    ["of the loopback listener", { origin: daemon.url.origin }],
    ["from another site", { "sec-fetch-site": "cross-site" }],
    ["from the internet", { "tailscale-funnel-request": "?1" }],
  ]) {
    await ask(`a page ${step}`, "GET", "/dashboard/", more);
    await ask(`a page ${step} signs in`, "POST", `${API}/session`, more, signIn);
  }
  const signedIn = await ask("a browser signs in", "POST", `${API}/session`, {}, signIn);
  const cookie = { cookie: cookieOf(signedIn) };
  await ask("who it is", "GET", `${API}/session`, cookie);
  for (const method of ["dashboard.overview", "dashboard.attention", "runs.cancel"])
    await ask(
      `it asks ${method}`,
      "POST",
      `${API}/rpc`,
      cookie,
      JSON.stringify({ kind: "request", id: 7, method, params: {} }),
    );
  const picture = Object.fromEntries(["origin", "x-orrery-dashboard", "content-type"].map((name) => [name, undefined]));
  for (const [step, more] of [
    ["a file", cookie],
    ["a file without its cookie", {}],
    ["a file for another site", { ...cookie, "sec-fetch-site": "cross-site" }],
    ["a file under another name", { ...cookie, "x-forwarded-host": "example.com" }],
    ["a file from the internet", { ...cookie, "tailscale-funnel-request": "?1" }],
  ]) {
    const sent = Object.fromEntries(
      Object.entries({ ...page, ...picture, ...more }).filter(([, value]) => value !== undefined),
    );
    await through.http(step, { method: "GET", path: file, headers: sent });
  }
  daemon.record("its event stream", await stream(at, { ...headers, ...page, ...cookie, accept: "text/event-stream" }));
  // A cookie of one door opens no other.
  await daemon.http("its cookie at the loopback listener", {
    method: "GET",
    path: `${API}/session`,
    headers: { ...page, ...cookie, origin: daemon.url.origin },
  });
  const asked = await ask("a browser asks to be let in", "POST", `${API}/signin`, {}, "{}");
  await cli(["dashboard", "pending"]);
  await cli(["dashboard", "approve", asked.body.code ?? "none", "--json"]);
  const pending = { cookie: cookieOf(asked) };
  const letIn = await ask("it is in", "POST", `${API}/signin/wait`, pending, "{}");
  await ask("who that is", "GET", `${API}/session`, { cookie: cookieOf(letIn) });
  await through.call("dashboard.sessions.list", {});
  if (!ends) return;
  await ask("it signs out", "DELETE", `${API}/session`, cookie);
  await ask("it is out", "GET", `${API}/session`, cookie);
}
