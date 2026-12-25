/**
 * The record of a coordinator's link: what is refused once it, or the credential, is another, also in the middle of
 * a call; how a link is taken back; and what delegation's own enrollment has to do with it: nothing.
 * `wire-coordinator-link-issued` asks how a record comes to be.
 */
import { readFileSync, rmSync, writeFileSync } from "node:fs";
import { hostname } from "node:os";
import { join } from "node:path";
import { everyFeature } from "../features.mjs";
import { pendingOf } from "./wire-coordinator-link-issued.mjs";
import { linked, prepare as prepareLinked, withoutLinks } from "./wire-coordinator-linked.mjs";
import { agentOf } from "./wire-coordinator.mjs";
import { delegates, enrollAt, kept } from "./wire-remotes.mjs";

export const about = "the record of a coordinator's link: changed, also in the middle of a call, and taken back";
export const env = everyFeature;

export function prepare(workspace, home) {
  prepareLinked(workspace, home);
  delegates(workspace, { "at-builder": "builder" });
}

export const session = (context) => linked(context, records, ["builder"]);

const inDays = (days) => new Date(Date.now() + days * 24 * 60 * 60_000).toISOString();

async function records({ cli, start, workspace, home, near, daemon: first, there, people, as, listed, thread, audit }) {
  let daemon = first;
  const { record } = daemon;
  const issuedThere = join(near.daemons.builder.dir, "auth", "credentials.json");
  const way = near.ways.builder;
  const { hostKeys } = near;
  const at = (name) => join(workspace, "auth", "remotes", name);
  const file = at("builder.coordinator.json");
  const enroll = (more = {}, name = "carol") =>
    enrollAt(daemon, { id: "builder", purpose: "coordinator", hostKeys, ...more }, people[name].token);
  const left = (step) => record(`to be taken back: ${step}`, pendingOf(file));
  const edit = (change) => {
    const stored = JSON.parse(readFileSync(file, "utf8"));
    change(stored);
    writeFileSync(file, JSON.stringify(stored, null, 2));
  };

  // Delegation has a credential of its own: neither is touched by what becomes of the other.
  await enrollAt(daemon, { id: "builder", hostKeys }, people.carol.token);
  const own = () => readFileSync(at("builder.json"), "utf8");
  const before = own();
  await enroll();
  await enroll({ rotate: true });
  record("delegation's record is as it was", own() === before);
  const { use, decide } = await thread("carol", "Records");
  await use("list_runs", { daemon: "builder", limit: 1 });
  await decide("approve");
  const { credentials, ...rest } = JSON.parse(readFileSync(issuedThere, "utf8"));
  const delegation = credentials.findLast((one) => !one.revokedAt && one.label?.startsWith("orrery-delegation"));
  delegation.revokedAt = new Date().toISOString();
  writeFileSync(issuedThere, JSON.stringify({ ...rest, credentials }));
  await use("list_runs", { daemon: "builder", limit: 1 });
  await enroll();
  await enrollAt(daemon, { id: "builder" }, people.carol.token);

  // Whatever the record no longer says as it was enrolled, nothing is sent, and it is said why.
  const said = readFileSync(file, "utf8");
  const enrolled = JSON.parse(said);
  const token = at(enrolled.tokenFile);
  const secret = readFileSync(token, "utf8");
  const second = await thread("carol", "Another");
  await second.use("list_runs", { daemon: "builder" });
  way.sent();
  const lock = `${file}.lock`;
  const holder = JSON.stringify({ pid: process.pid, host: hostname(), since: inDays(0), nonce: "n" });
  for (const [step, change] of [
    ["names nobody who enrolled it", () => edit((one) => delete one.enrolledBy)],
    ["names another person", () => edit((one) => (one.enrolledBy = "robin"))],
    ["is over", () => edit((one) => (one.expiresAt = inDays(-1)))],
    ["is of another remote", () => edit((one) => (one.profile = "spare"))],
    ["was made over another route", () => edit((one) => (one.route.remotePort = 1))],
    ["was made for another workspace", () => edit((one) => (one.principalId = `coordinator-${"0".repeat(36)}`))],
    ["is for another purpose", () => edit((one) => (one.purpose = "dashboard"))],
    ["is no record", () => writeFileSync(file, "{")],
    ["is gone", () => rmSync(file)],
    ["has no credential", () => rmSync(token)],
    ["has another credential", () => writeFileSync(token, `orca1.${"A".repeat(12)}.${"B".repeat(43)}\n`)],
    ["is being made", () => writeFileSync(lock, holder)],
    ["is being made, for any purpose", () => writeFileSync(at("builder.json.lock"), holder)],
  ]) {
    change();
    await listed(`the record ${step}`);
    await use("list_runs", { daemon: "builder" });
    if (step.startsWith("names")) {
      await use("list_runs", { daemon: "all", limit: 1 });
      await use("watch_run", { daemon: "builder", runId: there, until: ["finished"] });
      await use("cancel_run", { daemon: "builder", runId: there, reason: "Not needed." });
      await use("list_daemons");
      await second.decide("approve");
    }
    record("what the builder was sent", way.sent());
    writeFileSync(file, said);
    writeFileSync(token, secret);
    for (const one of [lock, at("builder.json.lock")]) rmSync(one, { force: true });
  }
  await listed("the record is as it was");
  way.sent();
  await use("list_runs", { daemon: "builder", limit: 1 });
  record("what the builder was sent for a read after a look at it", way.sent({ all: true }));

  // Each purpose has a record of its own, and none is taken for another's. Only a coordinator's says whose it is.
  const { enrolledBy, ...nobodys } = {
    ...enrolled,
    purpose: "dashboard",
    label: enrolled.label.replace("coordinator", "dashboard"),
    tokenFile: enrolled.tokenFile.replace("coordinator", "dashboard"),
  };
  for (const [step, name, text] of [
    ["the coordinator's in delegation's place", "builder.json", said],
    ["delegation's in the coordinator's place", "builder.coordinator.json", before],
    ["the coordinator's in the dashboard's place", "builder.dashboard.json", said],
    ["the dashboard's own", "builder.dashboard.json", nobodys],
    ["the dashboard's own, which says whose it is", "builder.dashboard.json", { ...nobodys, enrolledBy }],
  ]) {
    writeFileSync(at(name), typeof text === "string" ? text : JSON.stringify(text));
    const { result, error } = await as("carol", "remotes.list", {}, { quiet: true });
    record(`the remotes with ${step}`, result ?? error);
    writeFileSync(at("builder.json"), before);
    writeFileSync(file, said);
    rmSync(at("builder.dashboard.json"), { force: true });
  }

  // One look at it is enough for many who ask at once; with another record it is looked at again.
  await enroll({ rotate: true });
  way.sent();
  const all = () => as("carol", "coordinator.daemons.list", {}, { quiet: true });
  await Promise.all([all(), all(), all(), all(), all()]);
  record("what the builder was sent for five at once", way.sent({ all: true }));
  await enroll({ rotate: true });
  way.sent();
  await listed("another credential");
  record("what the builder was sent for that", way.sent({ all: true }));

  // The record becomes another one while the daemon there is being asked. Each time it is a new one to begin with,
  // or what was heard of the last would do.
  let days = 30;
  const again = () => edit((one) => (one.expiresAt = inDays(days++)));
  const during = async (step, method, change, ask) => {
    again();
    const now = readFileSync(file, "utf8");
    way.instead = async (one) => (one.method === method ? await change() : undefined);
    await ask();
    way.instead = undefined;
    record(`what the builder was sent: ${step}`, way.sent({ all: true }));
    writeFileSync(file, now);
  };
  const once = (change) => {
    let done = false;
    return async () => {
      if (done) return;
      done = true;
      await change();
    };
  };
  const list = () => listed("the daemons, changed meanwhile");
  const read = () => use("list_runs", { daemon: "builder", limit: 1 });
  await during("once, to list them", "operator.discover", once(again), list);
  await during("each time, to list them", "operator.discover", again, list);
  for (const [step, change] of [
    ["over by then", () => edit((one) => (one.expiresAt = inDays(-1)))],
    ["another person's by then", () => edit((one) => (one.enrolledBy = "robin"))],
    ["of another workspace by then", () => edit((one) => (one.principalId = `coordinator-${"0".repeat(36)}`))],
    ["gone by then", () => rmSync(file)],
  ])
    await during(step, "operator.discover", once(change), list);
  way.instead = once(() => enroll({ rotate: true }));
  again();
  await list();
  way.instead = undefined;
  record("what the builder was sent: another credential by then", way.sent({ all: true }));
  await during("before it was asked what it is", "hello", once(again), read);
  await during("before it was asked to read", "operator.discover", once(again), read);
  await during("when it was asked to read", "operator.page", once(again), read);

  // The connection is lost: before it was asked, or when nobody can say any more what it did.
  for (const method of ["hello", "operator.discover", "operator.page"])
    await during(`cut at ${method}`, method, () => "cut", read);
  await read();

  // An answer that names another store is withheld.
  way.change = ({ method }, body) => {
    if (method === "operator.page" && body.result?.target)
      body.result.target.workspaceId = "00000000-0000-4000-8000-000000000000";
    return body;
  };
  await read();
  way.change = undefined;
  // Started again it is another one: what was approved for the one before is not read there.
  const third = await thread("carol", "Started again");
  await third.use("list_runs", { daemon: "builder" });
  await way.offline();
  await near.daemons.builder.stop();
  await near.daemons.builder.start();
  await way.online();
  await third.decide("approve");
  await third.use("list_runs", { daemon: "builder" });
  await third.decide("approve");
  await audit("records of a link");

  // Taken back while the daemon there is away: it is no longer used at once, and revoked when it is back.
  await way.offline();
  await cli(["remote", "unenroll", "builder", "--coordinator"], {});
  left("the builder is away");
  await listed("taken back");
  record("the builder still has it", near.issued("builder").slice(-1));
  await way.online();
  await cli(["remote", "unenroll", "builder", "--coordinator"], {});
  left("the builder is back");
  await cli(["remote", "unenroll", "builder", "--coordinator"], {});
  record("the builder has it no more", near.issued("builder").slice(-1));
  record("delegation's record is still as it was", own() === before);
  record("what is kept", kept(workspace));
  await audit("a link taken back");
  await daemon.stop();

  // The coordinator without its links: nothing is enrolled for them.
  way.sent();
  daemon = await start({ env: withoutLinks });
  await daemon.call("remotes.list", {}, { as: people.carol.token });
  await enroll();
  const off = agentOf(daemon, home, { threadId: second.id, as: people.carol.token });
  await off.use("list_runs", { daemon: "builder" });
  record("what the builder was sent", way.sent());
  await daemon.stop();
}
