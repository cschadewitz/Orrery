/** The dashboard's page in Chromium from the local network: over TLS, as a phone or another computer opens it. */
import { createServer } from "node:net";
import { networkInterfaces } from "node:os";
import { everyFeature } from "../features.mjs";
import { credentialsOf, paused, withWorkflows } from "./wire-auth.mjs";
import { HEADING, browserOf, go, signIn } from "./dashboard-page.mjs";

export const about = "the dashboard's page in Chromium over the local network's TLS, a restart and a new certificate";
export const env = everyFeature;
export const prepare = (workspace) => withWorkflows(workspace);
export const needs = ["ORRERY_CHROMIUM"];

const PRIVATE = /^(10\.|192\.168\.|172\.(1[6-9]|2\d|3[01])\.)/;

const freePort = (address) =>
  new Promise((resolve, reject) => {
    const server = createServer().once("error", reject);
    server.listen(0, address, () => {
      const { port } = server.address();
      server.close(() => resolve(port));
    });
  });

export async function session({ start, cli, record }) {
  const held = Object.values(networkInterfaces()).flat();
  const address = held.find((one) => one.family === "IPv4" && !one.internal && PRIVATE.test(one.address))?.address;
  if (!address) throw new Error("this machine has no private address: see rust/conformance/README.md");
  const lan = `${address}:${await freePort(address)}`;
  const open = () => start({ args: ["--dashboard", "--dashboard-lan", lan] });
  let daemon = await open();
  const { issue } = credentialsOf(daemon, env);
  const { token } = await issue("viewer", { preset: "viewer" });
  const strict = await browserOf({ record });
  const browser = await browserOf({ record, trusting: true });
  try {
    // Nobody vouches for its certificate, so a browser warns first; whoever goes on sees the page.
    const wary = await (await strict.visit("a wary browser")).tab();
    record(
      "a wary browser is told",
      await wary.page.goto(`https://${lan}/dashboard/`).then(
        () => "nothing",
        (error) => /ERR_\w+/.exec(error.message)?.[0],
      ),
    );
    const visit = await browser.visit("a phone", { width: 390, height: 844 });
    const tab = await visit.tab();
    await tab.page.goto(`https://${lan}/dashboard/`);
    await tab.look("before it signs in", "Sign in");
    await signIn(tab, token);
    await tab.look("signed in", HEADING.Overview);
    for (const screen of ["Attention", "Agents", "Runs"]) {
      await go(tab, screen);
      await tab.look(screen.toLowerCase(), HEADING[screen]);
    }
    const { result } = await daemon.call("runs.admit", { workflowId: "wire-gate", vars: {} });
    await paused(daemon, result.runId);
    await tab.page.locator(`a[href$="/runs/${result.runId}"]`).click();
    await tab.look("a run that came meanwhile", ["Steps", "waiting"]);
    for (let i = 0; i < 5; i++) await tab.page.reload();
    await tab.look("loaded again and again", ["Steps", "waiting"]);
    // As many tabs as a browser opens connections to one host, each with a stream of its own.
    const more = [];
    for (let i = 0; i < 4; i++) {
      const one = await visit.tab(`the phone's tab ${i + 2}`);
      await one.page.goto(`https://${lan}/dashboard/runs`);
      await one.look("signed in already", "wire-gate");
      more.push(one);
    }
    await daemon.must("runs.cancel", { runId: result.runId });
    await tab.look("the run was cancelled", ["paragraph: cancelled", "Nothing waits on a person"]);
    for (const one of more) await one.look("the run was cancelled", "cancelled");
    record(
      "its cookies",
      (await visit.context.cookies()).map(({ value: _, expires: __, ...cookie }) => cookie),
    );
    const secure = await tab.page.evaluate(() => [
      globalThis.isSecureContext,
      performance.getEntriesByType("navigation")[0].nextHopProtocol,
    ]);
    record("a secure context, and what it speaks", secure);
    tab.asked("over the local network");
    await daemon.stop();
    await tab.look("the daemon has ended", /reconnecting/i);
    daemon = await open();
    await tab.look("it was started again", "The daemon restarted");
    for (const one of more) await one.look("it was started again", "Credential");
    await signIn(tab, token);
    await tab.look("signed in again", ["Steps", "cancelled"]);
    await tab.page.getByRole("button", { name: "Sign out" }).click();
    await tab.look("signed out", "Credential");
    await cli(["dashboard", "status", "--json"]);
    await daemon.stop();
  } finally {
    await browser.close();
    await strict.close();
  }
}
