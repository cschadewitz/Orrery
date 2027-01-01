/** The command line's credentials and the dashboard's people: what `orrery auth` and `orrery dashboard` do to a daemon. */
import { readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { everyFeature } from "../features.mjs";
import { replaced } from "../workspace.mjs";
import { HELLO, auditOf, credentialsOf } from "./wire-auth.mjs";
import { commandsOf } from "./wire-cli.mjs";
import { pageOf } from "./wire-dashboard-browser.mjs";

export const about = "orrery auth, ping and dashboard: credentials by the command line, sessions, sign-ins, redirects";
export const env = everyFeature;

export async function session({ start, workspace, cli, record }) {
  let daemon = await start({ args: ["--dashboard"] });
  const { line, typed } = commandsOf(daemon, cli);
  const audit = auditOf(daemon);
  const auth = (...words) => cli(["auth", ...words], env);

  // Credentials, as the command line gives them out and takes them back: what the daemon then lets each do.
  const issued = async (...words) => {
    const made = JSON.parse(await auth("issue", ...words, "--json"));
    return { token: made.token, id: made.credential.id };
  };
  const may = async (step, token) => {
    const { result, error } = await daemon.call("hello", HELLO, { as: token, quiet: true });
    record(`what ${step} may call`, result ? [...result.methods].sort() : error);
  };
  const bot = await issued(
    "bot",
    "--workflow-scope",
    "build",
    "--label",
    "a bot",
    "--expires-at",
    "2027-06-01T00:00:00Z",
  );
  await may("the bot", bot.token);
  const planner = await issued("planner", "--plan-scope", "sso", "--plan-scope", "sso");
  await may("the planner", planner.token);
  await auth("issue", "watcher", "--preset", "viewer", "--runs-scope", "owned", "--plan-scope", "sso");
  await auth("list");
  const rotated = JSON.parse(await auth("rotate", bot.id, "--json"));
  await may("the bot's old token", bot.token);
  await may("the bot's new token", rotated.token);
  await auth("revoke", rotated.credential.id);
  await may("the bot, revoked", rotated.token);
  // An id that begins like an option was once given out.
  const file = join(workspace, "auth", "credentials.json");
  const dashed = "-given0once0";
  replaced(file, readFileSync(file, "utf8").replaceAll(planner.id, dashed));
  await auth("revoke", dashed);
  const local = JSON.parse(readFileSync(file, "utf8")).credentials.find(({ principal }) => principal === "local-owner");
  await auth("rotate", local.id);
  await audit("credentials by the command line");

  // A command asks the daemon there is, as who it is; it does not go on by itself when that says no.
  const { issue } = credentialsOf(daemon, env);
  const viewer = await issue("viewer", { preset: "viewer" });
  const owner = await issue("carol", { preset: "owner" });
  await line(["agents"]);
  await line(["ping", "nobody"], { as: owner.token });
  await line(["ping", "nobody"], { as: viewer.token });
  await line(["ping", "nobody"], { as: `orca1.${"a".repeat(12)}.${"b".repeat(43)}` });
  await line(["ping", "nobody"], { as: "secret-invalid-value" });

  // Browsers: who is signed in, who waits, and what the owner does about it.
  const dashboard = (...words) => cli(["dashboard", ...words], env);
  const status = () =>
    typed("orrery dashboard status", ["dashboard", "status"], {
      by: env,
      printed: (text) => text.replace(/\(pid \d+,/, "(pid of its own,"),
    });
  const page = pageOf(daemon);
  const cookie = await page.signIn("a viewer signs in", viewer.token);
  await status();
  await dashboard("sessions");
  const [open] = JSON.parse(await dashboard("sessions", "--json"));
  await dashboard("sessions", "revoke", open.id);
  await page.ask("whose session was ended", "GET", "/session", { cookie });
  await dashboard("sessions", "revoke", open.id);
  const waits = async (step) => {
    const answer = await page.ask(`${step} asks to sign in`, "POST", "/signin", { body: "{}" });
    const own = page.cookiesOf(answer)[0];
    const wait = () => page.ask(`${step} waits`, "POST", "/signin/wait", { body: "{}", cookie: own });
    return { code: answer.body.code, wait };
  };
  const one = await waits("one browser");
  await dashboard("pending");
  await dashboard("approve", one.code, "--preset", "owner");
  const small = one.code.replace("-", "").toLowerCase();
  // The id it prints is told nowhere before: that it is the new credential's is all there is to compare.
  const newest = () => JSON.parse(readFileSync(file, "utf8")).credentials.at(-1).id;
  await typed("orrery dashboard approve, in small letters", ["dashboard", "approve", small], {
    by: env,
    printed: (text) => text.replaceAll(newest(), "(the new credential)"),
  });
  await one.wait();
  const two = await waits("another browser");
  const viewing = ["approve", two.code, "--preset", "viewer", "--json", "--expires-at"];
  await dashboard(...viewing, "2099-06-01T00:00:00Z");
  await dashboard(...viewing, new Date(Date.now() + 20 * 86_400_000).toISOString());
  await two.wait();
  const three = await waits("a third browser");
  await dashboard("deny", three.code, "--json");
  await three.wait();
  await dashboard("deny", three.code);
  await dashboard("approve", three.code);
  await auth("list");
  await audit("browsers");

  // The hub's members are read at the start: a change since then needs another one.
  const config = join(workspace, "orrery.config.yaml");
  const text = readFileSync(config, "utf8");
  const remote = { id: "build-box", destination: "ci@build-box.example" };
  writeFileSync(
    config,
    `${text.replace(/^remotes:.*\n/m, "").trimEnd()}\nremotes: ${JSON.stringify([remote])}\ndashboard: { members: [build-box] }\n`,
  );
  await status();
  writeFileSync(config, text);

  // Where the command line's own credential may not, it is told so.
  const stored = JSON.parse(readFileSync(file, "utf8"));
  const mine = stored.credentials.findLast(({ principal, revokedAt }) => principal === "local-owner" && !revokedAt);
  mine.permissions = ["runs.read", "workflows.read"];
  writeFileSync(file, JSON.stringify(stored));
  await dashboard("sessions");
  await status();
  await dashboard("pending");
  await dashboard("approve", three.code);
  await daemon.stop();

  // Another start gives the command line another token, which it finds by itself.
  daemon = await start();
  await commandsOf(daemon, cli).line(["agents"]);
  await daemon.stop();
}
