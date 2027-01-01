/**
 * What another daemon issues for a coordinator's link: what its command line is asked for, what is done about one
 * that answers as another release might, and when a credential that is kept is replaced.
 */
import { existsSync, readFileSync, rmSync } from "node:fs";
import { join } from "node:path";
import { everyFeature } from "../features.mjs";
import { replaced } from "../workspace.mjs";
import { linked, prepare } from "./wire-coordinator-linked.mjs";
import { enrollAt, kept } from "./wire-remotes.mjs";

export const about = "a credential for the coordinator's link: asked for, refused and revoked, renewed";
export const env = everyFeature;
export { prepare };

export const session = (context) => linked(context, issuing, ["builder"]);

/** What is still to be revoked there. The host's key, which is a new one each time, is only looked at. */
export function pendingOf(file) {
  const pending = `${file}.pending-revoke`;
  if (!existsSync(pending)) return null;
  const { entries, ...rest } = JSON.parse(readFileSync(pending, "utf8"));
  return {
    ...rest,
    entries: entries.map(({ keys, ...entry }) => ({ ...entry, keyed: keys.includes("ssh-ed25519 ") })),
  };
}

const inDays = (days) => new Date(Date.now() + days * 24 * 60 * 60_000).toISOString();

async function issuing({ start, workspace, near, daemon, people, as, audit }) {
  const { record } = daemon;
  const { hostKeys } = near;
  const way = near.ways.builder;
  const file = join(workspace, "auth", "remotes", "builder.coordinator.json");
  const enroll = (more = {}) =>
    enrollAt(daemon, { id: "builder", purpose: "coordinator", hostKeys, ...more }, people.carol.token);
  const left = (step) => record(`to be taken back: ${step}`, pendingOf(file));

  // What the command line there is asked for, and what is done about one that answers as another release might.
  const asked = join(near.at, "asked");
  const issuedThere = join(near.daemons.builder.dir, "auth", "credentials.json");
  const speaks = (change = ":") => near.speaks(`printf '%s\\n' "$*" >> '${asked}'\n${change}\n${near.cli}`);
  const each = (cases) => `if [ "$2" = issue ]; then for one; do shift; ${cases}; set -- "$@" "$one"; done; fi`;
  const OPERATOR = "case $one in coordinator) one=operator;; esac";
  const more = (...permissions) =>
    `${each(OPERATOR)}\n[ "$2" = issue ] && set -- "$@" ${permissions.map((one) => `--permission ${one}`).join(" ")}`;
  const without = (option) =>
    each(`case $drop in yes) drop=; continue;; esac; case $one in ${option}) drop=yes; continue;; esac`);
  let seen = 0;
  for (const [step, change] of [
    ["all that an operator may", `${each(OPERATOR)}\n${without("--permission")}`],
    ["runs.start as well", more("runs.start")],
    ["runs.control as well", more("runs.control")],
    ["inputs.answer as well", more("inputs.answer")],
    ["all three as well", more("runs.start", "runs.control", "inputs.answer")],
    ["config.read as well", more("config.read")],
    ["one that does not end", without("--expires-at")],
    [
      "one with another label",
      each("case $drop in yes) one=other;; esac; case $one in --label) drop=yes;; *) drop=;; esac"),
    ],
    ["none: it has no such preset", 'export ORRERY_EXPERIMENTAL= ORRERY_INCUBATING=\nset -- "$@"'],
    ["only what was asked for, of a wider preset", each(OPERATOR)],
  ]) {
    if (step.startsWith("none"))
      near.speaks(`printf '%s\\n' "$*" >> '${asked}'\n${near.cli.replace(/ORRERY_\w+='[^']*'/g, "")}`);
    else speaks(change);
    record(`the builder issues ${step}`, null);
    await enroll();
    const issued = near.issued("builder");
    record("what it issued", issued.slice(seen));
    seen = issued.length;
    // An id is a new one each time, and there is nothing by which to know it in a command.
    const { credentials } = JSON.parse(readFileSync(issuedThere, "utf8"));
    const commands = readFileSync(asked, "utf8").replaceAll(credentials.at(-1).id, "THE LAST ONE");
    record("what it was asked", commands.trim().split("\n"));
    rmSync(asked);
    left(step);
    way.sent();
  }
  near.speaks();
  await audit("issued by another release");

  // It is kept until it is about to end, and not when it says nothing of an end, or may do more than it should.
  const edit = (change) => {
    const own = JSON.parse(readFileSync(file, "utf8"));
    change(own);
    replaced(file, JSON.stringify(own, null, 2));
  };
  await enroll();
  edit((one) => (one.expiresAt = inDays(3)));
  await enroll();
  edit((one) => delete one.expiresAt);
  await enroll();
  const stored = JSON.parse(readFileSync(issuedThere, "utf8"));
  const live = stored.credentials.findLast((one) => !one.revokedAt && one.label?.startsWith("orrery-coordinator"));
  live.permissions.push("runs.start", "inputs.answer");
  replaced(issuedThere, JSON.stringify(stored));
  await enroll();
  edit((one) => delete one.enrolledBy);
  await enroll();
  const { binding } = (await as("carol", "remotes.binding", { id: "builder" })).result;
  await enroll({ rotate: true, expect: binding });
  await enroll({ rotate: true, expect: binding });
  record("what the builder issued", near.issued("builder").slice(seen));
  record("what is kept", kept(workspace));
  await audit("issued again");
  await daemon.stop();

  // A link is somebody's. Where nobody has to say who they are it is the local owner's, whom carol's is not kept for.
  way.sent();
  const open = await start({ args: ["--unauthenticated-loopback"] });
  for (const purpose of ["coordinator", "dashboard"])
    await open.call("remotes.enroll", { id: "builder", purpose, hostKeys, rotate: true }, { as: null });
  record("what the builder was sent", way.sent());
  record("whose the link is", JSON.parse(readFileSync(file, "utf8")).enrolledBy);
  await open.stop();
}
