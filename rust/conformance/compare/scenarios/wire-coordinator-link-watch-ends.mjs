/**
 * How a watch on a linked daemon ends without the run there: the link, the store, the credential or the thread is not
 * what it was, also between two pages of one read, or its time is up. The daemon is started again for each, as in
 * `wire-coordinator-link-watches`.
 */
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { everyFeature } from "../features.mjs";
import { replaced } from "../workspace.mjs";
import { events, over, watched } from "./wire-coordinator-link-watches.mjs";
import { link, prepare } from "./wire-coordinator-linked.mjs";

export const about =
  "watches on a linked daemon that end: another person's, another store, revoked, linked no more, over";
export const env = everyFeature;
export { prepare };

export const session = (context) => watched(context, ending);

async function ending({ workspace, near, enroll, restarted, until, get, run, watch, once, read, call, record, stop }) {
  const { builder, spare } = near.daemons;
  const way = near.ways.builder;

  // One that will be over before long, on the other daemon.
  const { runs } = (await spare.call("runs.list", {})).result;
  const short = await watch("Over soon", runs[0].id, { on: "spare", expiresInMinutes: 1 });
  const deadline = Date.now() + 60_500;

  const other = await run();

  // Between two pages the link becomes another person's, or the thread is closed: no other page is asked for.
  const file = join(workspace, "auth", "remotes", "builder.coordinator.json");
  const said = readFileSync(file, "utf8");
  const more = (seen, body) => {
    if (events(seen) && !seen.params.cursor) body.result.nextCursor = "more";
    return body;
  };
  const paged = await watch("Two pages", other);
  await restarted(() => {
    way.instead = (seen) => {
      if (events(seen)) replaced(file, JSON.stringify({ ...JSON.parse(said), enrolledBy: "robin" }));
    };
    way.change = more;
  });
  await once("another person's between two pages", paged, over);
  read("another person's between two pages");
  way.instead = way.change = undefined;
  replaced(file, said);
  const closed = await watch("Closed", other);
  await restarted(() => {
    way.instead = async (seen) => {
      if (events(seen)) await call("coordinator.threads.close", { threadId: closed });
    };
    way.change = more;
  });
  await until(async () => (await get(closed)).status === "closed");
  await call("coordinator.threads.get", { threadId: closed, limit: 500 });
  way.instead = way.change = undefined;
  read("closed between two pages");

  // Another store answers there, or the same one started again; the link is another person's; what was issued for it
  // is taken back there; it is linked no more.
  const stored = await watch("Another store", other);
  await restarted(async () => {
    way.target = spare.port;
    await way.offline();
    await way.online();
  });
  await once("another store", stored, over);
  read("another store");
  way.target = builder.port;
  await way.offline();
  await way.online();
  await enroll("builder");
  const again = await watch("Started again", other);
  await restarted(async () => {
    await way.offline();
    await builder.stop();
    await builder.start();
    await way.online();
  });
  await once("the builder started again", again, over);
  read("the builder started again");
  const owned = await watch("Another person's", other);
  await enroll("builder", "robin");
  await restarted();
  await once("another person's", owned, over);
  read("another person's");
  await enroll("builder");
  const revoked = await watch("Taken back there", other);
  await restarted(() => {
    const credentials = join(builder.dir, "auth", "credentials.json");
    const stored = JSON.parse(readFileSync(credentials, "utf8"));
    for (const one of stored.credentials)
      if (one.label?.startsWith("orrery-coordinator")) one.revokedAt ??= new Date().toISOString();
    replaced(credentials, JSON.stringify(stored));
  });
  await once("taken back there", revoked, over);
  read("taken back there");
  await enroll("builder", "carol", { rotate: true });
  const unlinked = await watch("Linked no more", other);
  await restarted(async () => {
    link(workspace, ["spare"]);
    await new Promise((next) => setTimeout(next, Math.max(0, deadline - Date.now())));
    near.ways.spare.sent();
  });
  await once("linked no more", unlinked, over);
  read("linked no more");
  // By now the first one is over, which needs no look at the daemon there.
  const journal = join(workspace, ".orrery", "coordinator", `${short}.jsonl`);
  await until(() => readFileSync(journal, "utf8").includes('"watch.ended"'));
  await once("over by itself", short, over);
  record("what the spare was sent", near.ways.spare.sent());
  await stop();
}
