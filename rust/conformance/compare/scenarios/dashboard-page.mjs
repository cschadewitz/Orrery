/**
 * The dashboard's own page in Chromium: what a person reads on each screen, what the browser asks for it and what it
 * complains of, while runs move, a member of the fleet goes and comes, the daemon is started again and rights end.
 */
import { createRequire } from "node:module";
import { everyFeature } from "../features.mjs";
import { credentialsOf, paused, withWorkflows } from "./wire-auth.mjs";
import { configured, endOf, enrollAt, neighbours } from "./wire-remotes.mjs";

export const about = "the dashboard's page in Chromium: every screen, live changes, a restart, ended rights";
export const env = everyFeature;
export const prepare = (workspace) => withWorkflows(workspace);
/** Playwright's own Chromium, or any other: `ORRERY_CHROMIUM=/path/to/chromium`. */
export const needs = ["ORRERY_CHROMIUM"];

const TIME = /\b\d{1,2} [A-Z][a-z]{2,3} \d{4}, \d\d:\d\d:\d\d\b/g;
const WHILE = /under a minute|\d+\s(?:d|h) \d+\s(?:h|min)/g;
/** The page shows the end of an id, and the whole of it in the link. */
const SHORT = /\b(run|step) [0-9A-Za-z]{6}\b/g;
/** What a machine measured of itself, in the words of the page. */
const MEASURED = /\b\d+(?:\.\d+)?\s?(?:%|(?:[KMGT]iB|B|bytes)\b)/g;
/** The code that the owner is asked to approve, also as it is read out, and until when. */
const CODE =
  /(?<=approve )[0-9A-Z]{4}-[0-9A-Z]{4}\b|\b[0-9A-Z] [0-9A-Z] [0-9A-Z] [0-9A-Z] - [0-9A-Z] [0-9A-Z] [0-9A-Z] [0-9A-Z]\b/g;
const UNTIL = /Waiting until \d\d:\d\d/;
/** It takes two looks to know how busy it is. */
const BUSY = /Unknown \(warming-up\)|\[measured\] busy · \d+ cores?/;

/** The page as an accessibility tree in words, without the times and without what the machine measured. */
export function calmed(tree) {
  const lines = [];
  let warnings;
  for (const line of tree.split("\n")) {
    const depth = line.search(/\S/);
    if (warnings !== undefined && depth > warnings) continue;
    warnings = /- list "Warnings"/.test(line) ? depth : undefined;
    if (warnings !== undefined) continue;
    lines.push(
      line
        .replace(CODE, "[code]")
        .replace(TIME, "[time]")
        .replace(WHILE, "[while]")
        .replace(SHORT, "$1 [id]")
        .replace(MEASURED, "[measured]")
        .replace(BUSY, "[busy]")
        .replace(UNTIL, "Waiting until [time]"),
    );
  }
  return lines;
}

/** A browser of its own: `look` records the page, `asked` what went over the wire since the last time. */
export async function browserOf({ record, trusting = false }) {
  const { chromium } = createRequire(import.meta.url)("@playwright/test");
  const browser = await chromium.launch({ executablePath: process.env.ORRERY_CHROMIUM, args: ["--no-sandbox"] });
  const visit = async (name, size = { width: 1280, height: 900 }) => {
    const context = await browser.newContext({
      locale: "en-GB",
      timezoneId: "UTC",
      viewport: size,
      ignoreHTTPSErrors: trusting,
    });
    const tab = async (title) => {
      const page = await context.newPage();
      const wire = [];
      const said = new Set();
      const requests = new Map();
      const devtools = await context.newCDPSession(page);
      await devtools.send("Network.enable");
      devtools.on("Network.requestWillBeSent", ({ requestId, request }) => {
        const { pathname, search } = new URL(request.url);
        let method;
        if (pathname.endsWith("/rpc")) method = JSON.parse(request.postData ?? "{}").method;
        requests.set(requestId, [request.method, `${pathname}${search}`, method].filter(Boolean).join(" "));
      });
      // The status on the wire: a file that did not change says 304 here and 200 to the page.
      devtools.on("Network.responseReceivedExtraInfo", ({ requestId, statusCode }) =>
        wire.push([requestId, statusCode]),
      );
      devtools.on("Network.loadingFailed", ({ requestId, errorText, canceled }) => {
        if (!canceled) wire.push([requestId, errorText]);
      });
      page.on("console", (message) => said.add(`${message.type()}: ${message.text()}`));
      page.on("pageerror", (error) => said.add(`thrown: ${error.message}`));
      const at = () => new URL(page.url()).pathname + new URL(page.url()).search;
      const main = page.locator("body");
      const tree = async () => calmed(await main.ariaSnapshot());
      /** Wait until the page says `shows` (and not `without`), then record all of it. */
      const look = async (step, shows, { without, patience = 90_000 } = {}) => {
        const end = Date.now() + patience;
        let now = await tree();
        const holds = () => {
          const text = now.join("\n");
          const has = (what) => (what instanceof RegExp ? what.test(text) : text.includes(what));
          return [shows].flat().every(has) && !(without && has(without)) && !/Reading /.test(text);
        };
        while (!holds() && Date.now() < end) {
          await new Promise((next) => setTimeout(next, 50));
          now = await tree();
        }
        record(`${title}: ${step}`, { at: at(), title: await page.title(), ...(!holds() && { late: true }), now });
        return now;
      };
      const asked = (step) => {
        const ends = wire.splice(0).flatMap(([id, end]) => (requests.has(id) ? `${requests.get(id)}: ${end}` : []));
        // The page reads each screen again by the clock: which of these reads fell before a step ended says nothing.
        const once = [...new Set(ends)].filter((line) => !/\/rpc \S+: 200$/.test(line));
        record(`${title}: what the browser asked, ${step}`, once.sort());
        record(`${title}: what the browser said, ${step}`, [...said].sort());
        said.clear();
      };
      return { page, look, asked, at };
    };
    return { context, tab: (title = name) => tab(title) };
  };
  return { visit, close: () => browser.close() };
}

/** What each screen has for its title. */
export const HEADING = {
  Fleet: 'heading "Fleet"',
  Overview: 'heading "Overview"',
  Runs: 'heading "Runs"',
  Attention: 'heading "Waiting on a person" [level=1]',
  Agents: 'heading "Agents" [level=1]',
};

export const signIn = async ({ page }, token) => {
  await page.getByLabel("Credential").fill(token);
  await page.getByRole("button", { name: "Sign in" }).click();
};
export const go = ({ page }, name) =>
  page.getByRole("navigation", { name: "Dashboard" }).getByRole("link", { name, exact: true }).click();

export async function session({ start, workspace, record }) {
  const near = await neighbours(workspace, ["builder", "spare"], { args: {} });
  const browser = await browserOf({ record });
  try {
    await looking({ start, workspace, near, browser });
  } finally {
    await browser.close();
    await near.close();
  }
}

async function looking({ start, workspace, near, browser }) {
  const { builder } = near.daemons;
  configured(workspace, { remotes: near.remotes, dashboard: { members: ["builder", "spare"] } });
  let daemon = await start({ args: ["--dashboard"] });
  const { record } = daemon;
  const { port, origin } = daemon.url;
  const { issue, revoke } = credentialsOf(daemon, env);
  const all = { workflows: "*", runs: "all" };
  const people = {};
  for (const [name, options] of [
    ["owner", { preset: "owner" }],
    ["viewer", { preset: "viewer" }],
    ["alice", { preset: "client", scope: { workflows: ["wire-gate"], runs: "owned" } }],
    ["runs-only", { permissions: ["runs.read"], scope: all }],
    ["agents-only", { permissions: ["agents.read"], scope: all }],
  ])
    people[name] = await issue(name, options);
  const begin = async (on, workflowId = "wire-gate") => {
    const { result } = await on.call("runs.admit", { workflowId, vars: {} });
    if (on === daemon) await paused(daemon, result.runId);
    else
      for (const end = Date.now() + 60_000; Date.now() < end; await new Promise((next) => setTimeout(next, 100)))
        if ((await on.call("runs.get", { runId: result.runId })).result?.run.status === "waiting") break;
    return result.runId;
  };

  // Nobody is signed in; a wrong credential; the right one; a hub shows the fleet first.
  const viewer = await browser.visit("the viewer");
  const tab = await viewer.tab();
  await tab.page.goto(`${origin}/dashboard/`);
  await tab.look("before it signs in", "Sign in");
  await signIn(tab, "orca1.none.wrong");
  await tab.look("a wrong credential", /refused|not accepted|didn't|did not/i);
  await signIn(tab, people.viewer.token);
  await tab.look("the fleet, nobody enrolled", ["The builder", "The spare", /not enrolled|enroll/i]);
  tab.asked("signing in");
  const { hostKeys } = near;
  for (const id of ["builder", "spare"])
    if (!(await enrollAt(daemon, { id, purpose: "dashboard", hostKeys }, people.owner.token)).ok)
      throw new Error(`${id} should have been enrolled`);
  await tab.look("the fleet", "Over 3 of 3 daemons");

  // Every screen of the store as it was left, each way to get there, and each run in it.
  await go(tab, "Overview");
  await tab.look("the overview", ["Host", "Agents by health"]);
  for (const name of ["Attention", "Agents", "Runs"]) {
    await go(tab, name);
    await tab.look(name.toLowerCase(), HEADING[name]);
  }
  tab.asked("the screens");
  const { runs } = await daemon.must("runs.list", {});
  for (const { id } of runs) {
    await tab.page.goto(`${origin}/dashboard/runs/${encodeURIComponent(id)}`);
    await tab.look(`the run ${id}`, "Steps");
  }
  tab.asked("each run");
  for (const status of ["running", "waiting", "blocked", "held", "stale", "succeeded", "failed", "cancelled"]) {
    await go(tab, "Overview");
    await tab.look(`the overview, for ${status}`, "Agents by health");
    await tab.page.locator(`a[href$="/runs?status=${status}"]`).first().click();
    await tab.look(`runs that are ${status}`, "Every run");
  }
  await tab.page.goBack();
  await tab.look("one back", "Agents by health");
  await tab.page.goForward();
  await tab.look("and forward", "Every run");
  await tab.page.reload();
  await tab.look("loaded again", "Every run");
  for (const path of ["runs/run_none", "runs/%2e%2e", "nothing/here", "runs?status=odd", "fleet", "agents"]) {
    await tab.page.goto(`${origin}/dashboard/${path}`);
    await tab.look(`the address ${path}`, /heading "(?:Run|Runs|Overview|Fleet|Agents)"/);
  }
  tab.asked("addresses");

  // What moves while the page is open, without loading it again.
  await go(tab, "Runs");
  await tab.look("runs, before", "Recent");
  const runId = await begin(daemon);
  const row = tab.page.locator(`a[href$="/runs/${runId}"]`);
  await row.waitFor();
  await tab.look("a run waits", /waiting/i);
  await go(tab, "Attention");
  await tab.look("it waits on a person", "1 ask waiting");
  await tab.page.locator(`a[href$="/runs/${runId}"]`).first().click();
  await tab.look("its own page", "Steps");
  const { inputs } = await daemon.must("inputs.list", { runId });
  await daemon.must("inputs.answer", { requestId: inputs[0].id, runId, optionId: "ship" });
  await tab.look("it was answered", ["paragraph: succeeded", "Nothing waits on a person"]);
  const parent = await begin(daemon, "wire-parent");
  await go(tab, "Runs");
  await tab.page.locator(`a[href$="/runs/${parent}"]`).waitFor();
  await tab.look("one with a child", "wire-parent");
  await tab.page.locator(`a[href$="/runs/${parent}"]`).click();
  await tab.look("the parent", ["Steps", /waits on/i]);
  await daemon.must("runs.cancel", { runId: parent });
  await tab.look("the parent, cancelled", ["paragraph: cancelled", "cancelled child step"]);
  await go(tab, "Overview");
  await tab.look("the overview, after", ["Agents by health", 'link "waiting 0"', 'link "0 asks waiting"']);
  tab.asked("while runs moved");

  // More than a page of runs: older and newer.
  for (let i = 0; i < 55; i++) await daemon.must("runs.admit", { workflowId: "wire-gate", vars: {} });
  await daemon.until(
    "runs.list",
    { limit: 500 },
    ({ runs }) => runs.filter((one) => one.status === "waiting").length > 54,
  );
  await go(tab, "Runs");
  await tab.look("many runs", 'button "Older"');
  const pager = tab.page.getByRole("button", { name: "Older" }).first();
  await pager.click();
  await tab.look("the older ones", /button "Newer"(?! \[disabled\])/);
  await tab.page.getByRole("button", { name: "Newer" }).first().click();
  await tab.look("the newer ones again", /Older/);
  await go(tab, "Attention");
  await tab.look("much that waits", /Older/);
  tab.asked("pages");

  // A member's own rows, the member gone and back.
  const there = await begin(builder);
  await go(tab, "Fleet");
  await tab.look("the fleet, one waits there", ["Over 3 of 3 daemons", 'link "1 ask waiting"']);
  for (const path of ["runs", `runs/${there}`, "attention", "agents"]) {
    await tab.page.goto(`${origin}/dashboard/daemons/builder/${path}`);
    await tab.look(`the builder's ${path}`, "builder");
  }
  await go(tab, "Fleet");
  await near.ways.builder.offline();
  await tab.look("the builder is lost", ["Last heard", "Over 2 of 3 daemons"]);
  await tab.page.goto(`${origin}/dashboard/daemons/builder/runs`);
  await tab.look("the builder's runs, lost", "builder");
  await near.ways.builder.online();
  await go(tab, "Fleet");
  await tab.look("the builder is back", "Over 3 of 3 daemons", { without: "Last heard" });
  tab.asked("the fleet");

  // Others see what they may. One asks the owner, with a code; one is told no.
  for (const name of ["owner", "alice", "runs-only", "agents-only"]) {
    const one = await (await browser.visit(name, { width: 390, height: 844 })).tab();
    await one.page.goto(`${origin}/dashboard/`);
    await signIn(one, people[name].token);
    for (const screen of ["Fleet", "Overview", "Runs", "Attention", "Agents"]) {
      await go(one, screen);
      await one.look(screen.toLowerCase(), [HEADING[screen], ...(screen === "Fleet" ? ["spare"] : [])]);
    }
    if (name === "alice") {
      await one.page.getByRole("button", { name: "Sign out" }).click();
      await one.look("signed out", "Credential");
      await one.page.goBack();
      await one.look("one back, signed out", "Credential");
    }
    one.asked("its screens");
    if (name === "owner") people.ownersTab = one;
  }
  const asker = await (await browser.visit("somebody")).tab();
  await asker.page.goto(`${origin}/dashboard/runs`);
  const code = async (step) => {
    await asker.page.getByRole("button", { name: /ask/i }).click();
    await asker.look(step, "orrery dashboard approve");
    return /orrery dashboard approve ([A-Z0-9-]+)/.exec(await asker.page.locator("body").innerText())[1];
  };
  await daemon.call("dashboard.signin.deny", { code: await code("asks the owner") });
  await asker.look("told no", "Credential", { without: "orrery dashboard approve" });
  await code("asks again");
  await asker.page.getByRole("button", { name: "Cancel" }).click();
  await asker.look("asks no more", "Credential", { without: "orrery dashboard approve" });
  await daemon.call("dashboard.signin.approve", { code: await code("asks once more") });
  await asker.look("let in, where it wanted to be", "Recent");
  asker.asked("asking");

  // Two tabs of one browser: signed out in one, both are.
  const second = await viewer.tab("the viewer's second tab");
  await second.page.goto(`${origin}/dashboard/runs`);
  await second.look("signed in already", "Recent");

  // A right that ends, and the daemon ended and started again: each open page says so by itself.
  await revoke(people.owner.id);
  await people.ownersTab.look("its credential was revoked", "Credential");
  tab.asked("before the end");
  second.asked("before the end");
  await daemon.stop();
  await tab.look("the daemon has ended", /reconnecting/i);
  await second.look("the daemon has ended", /reconnecting/i);
  await tab.look("it stays away", /disconnected/i);
  daemon = await start({ args: ["--dashboard", "--port", port] });
  await tab.look("it was started again", "Credential");
  await second.look("it was started again", "Credential");
  await signIn(tab, people.viewer.token);
  await tab.look("signed in again", "Over 3 of 3 daemons");
  await daemon.stop("SIGKILL");
  await tab.look("the daemon was killed", /reconnecting/i);
  daemon = await start({ args: ["--dashboard", "--port", port] });
  await tab.look("after the kill", "Credential");
  await daemon.stop();
  endOf(workspace, record);
}
