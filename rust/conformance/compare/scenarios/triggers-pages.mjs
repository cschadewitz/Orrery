/** Feedback triggers with more records than one answer holds, and with files that cannot be read. */
import { readFileSync, renameSync, rmSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { configure, env as flagged, write } from "./triggers.mjs";

export const about = "pages of enrolled repositories and lanes that end by their size, and stores that are broken";
export const env = flagged;

export function prepare(workspace) {
  configure(workspace);
  write("pages", workspace);
}

export async function session({ start, cli, workspace }) {
  const daemon = await start();
  const { call } = daemon;
  await call("hello", { protocol: { major: 2, minor: 0 }, client: "compare/1.0.0" });
  for (const limit of [undefined, 100, 7])
    for (let cursor, page = 0; page < 9; page++) {
      const { result } = await call("triggers.list", { ...(cursor && { cursor }), ...(limit && { limit }) });
      cursor = result?.nextCursor;
      if (!cursor) break;
    }
  for (const more of [{}, { laneLimit: 200 }, { laneLimit: 3 }, { laneStates: ["held"], laneLimit: 9 }])
    for (let laneCursor, page = 0; page < 9; page++) {
      const params = { bindingId: "fb-many", ...more, ...(laneCursor && { laneCursor }) };
      laneCursor = (await call("triggers.get", params)).result?.trigger.nextLaneCursor;
      if (!laneCursor) break;
    }
  await call("triggers.get", { bindingId: "fb-wide" });
  await call("triggers.get", { bindingId: "fb-page-00" });
  // The command line follows every page itself.
  for (const args of [["--json"], ["fb-many", "--json"], ["fb-many", "fb-wide"]])
    await cli(["triggers", "status", ...args], { ORRERY_DAEMON_URL: daemon.url.origin });

  // Each file as a crash, a disk or an editor may leave it, and as it was again before the next sweep.
  const ask = async () => {
    await call("triggers.list", { cursor: "fb-l", limit: 1 });
    await call("triggers.get", { bindingId: "fb-many", laneCursor: 6 });
    await call("triggers.get", { bindingId: "fb-many", laneStates: ["idle"] });
    await call("runs.list", { limit: 1 });
  };
  const broken = async (name, ways) => {
    const file = join(workspace, name);
    const good = readFileSync(file, "utf8");
    for (const [way, change] of Object.entries(ways)) {
      const text = change(good);
      if (text === good) throw new Error(`${name} is not changed where it ${way}`);
      if (text === undefined) renameSync(file, `${file}.away`);
      else writeFileSync(file, text);
      daemon.record(`${name} ${way}`, null);
      await ask();
      if (text === undefined) rmSync(`${file}.away`);
      writeFileSync(file, good);
    }
  };
  const documents = {
    "is empty": () => "",
    "ends in the middle": (text) => text.slice(0, text.length / 2),
    "is another kind of JSON": () => "7",
    "is a list": () => "[]",
    "is an object": () => "{}",
    "is gone": () => undefined,
  };
  await broken("auth/feedback-bindings.json", {
    ...documents,
    "is of a later version": (text) => text.replace('"version": 1', '"version": 2'),
    "has an unknown field": (text) => text.replace('"version": 1', '"version": 1, "nothing": 1'),
    "has a binding with an unknown field": (text) => text.replace('"v": 1', '"v": 1, "nothing": 1'),
    "has a binding that says no reason": (text) => text.replace('"state": "disabled"', '"state": "suspended"'),
  });
  await broken(".orrery/feedback/lanes.json", {
    ...documents,
    "has a lane in no known state": (text) => text.replace('"held"', '"stuck"'),
    "has a lane that says no reason": (text) => text.replace(/"reason": ?"no-candidate",?/, ""),
  });
  await broken(".orrery/feedback/batches.json", {
    ...documents,
    "has a batch of a later version": (text) => text.replace(/"v": ?1/, '"v":2'),
  });
  await broken(".orrery/feedback/intents.json", documents);
  const line = (text) => text.split("\n")[0];
  await broken(".orrery/effects/github-8100.jsonl", {
    "is empty": () => "",
    "ends in the middle of a line": (text) => text.slice(0, -40),
    "has a line that is not JSON": (text) => `${line(text)}\n{\n${text.slice(line(text).length + 1)}`,
    "has a line twice": (text) => `${line(text)}\n${text}`,
    "has a line of another kind": (text) => text.replace('"inbox.item"', '"inbox.other"'),
    "has an unknown field": (text) => text.replace('"kind":"comment"', '"kind":"comment","nothing":1'),
    "starts later": (text) => text.slice(line(text).length + 1),
    "is gone": () => undefined,
  });
  await broken(".orrery/intake/github-8100.jsonl", {
    "is empty": () => "",
    "ends in the middle of a line": (text) => text.slice(0, -40),
    "has a line that is not JSON": (text) => `${line(text)}\n{\n${text.slice(line(text).length + 1)}`,
    "has a state that is not known": (text) => text.replace('"accepted"', '"waiting"'),
  });
  await daemon.stop();
}
