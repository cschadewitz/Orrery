/** Pictures and recordings that agents return (#2536): what the log says of each, and who may read its bytes. */
import { rmSync, writeFileSync } from "node:fs";
import { createHash } from "node:crypto";
import { join } from "node:path";
import { asking, line, prepareAgents, step } from "../acp-agents.mjs";

export const about = "pictures and audio of agents: types, names, limits, protected values, and who may read them";
export const env = { ORRERY_INCUBATING: "remote-files" };

const MIB = 1024 * 1024;
const WORD = "prötected-hunter2";
const sha256 = (bytes) => createHash("sha256").update(bytes).digest("hex");

/** Its agent paints the prompt, and in that is a value nobody else should see. */
const SECRETIVE = {
  id: "acp-secretive",
  name: "Mind the word",
  version: "1",
  inputSchema: { fields: { word: { type: "string", sensitive: true } } },
  ...line({ works: step("returns-media", { prompt: "{{ vars.word }}" }) }),
};

export const prepare = (workspace) => prepareAgents(workspace, ["returns-media"], [SECRETIVE]);

export async function session({ workspace, start, cli }) {
  const token = JSON.parse(
    await cli(["auth", "issue", "alice", "--preset", "client", "--runs-scope", "owned", "--json"]),
  );

  const plainly = await start({ env: { ORRERY_INCUBATING: "" } });
  const without = asking(() => plainly);
  await without.story(await without.begin("returns-media"));
  await plainly.stop();

  const daemon = await start();
  const { begin, story } = asking(() => daemon);
  const runId = await begin("returns-media", { again: true });
  await story(runId);
  const params = { workflowId: "acp-secretive", idempotencyKey: "secretive", vars: { word: WORD } };
  const secretive = (await daemon.must("runs.admit", params)).runId;
  await story(secretive);

  /** An answer with the hash of a piece in place of the piece. */
  const plain = (answer) => {
    const { data, ...rest } = answer.result ?? {};
    if (data === undefined) return answer;
    const bytes = Buffer.from(data, "base64");
    return { ...answer, result: { ...rest, length: bytes.length, isBase64: bytes.toString("base64") === data } };
  };
  const ask = async (name, method, asked, as) => {
    const answer = await daemon.call(method, asked, { quiet: true, as });
    daemon.record(`${name}: ${method}`, plain(answer));
    return answer.result;
  };
  const mediaOf = async (id) => {
    const found = [];
    for (let after; ;) {
      const { events, nextCursor, hasMore } = await daemon.must("runs.events", { runId: id, ...(after && { after }) });
      for (const { payload } of events) found.push(...(payload?.update?.media ?? []));
      if (!hasMore) return found;
      after = nextCursor;
    }
  };
  const media = await mediaOf(runId);
  daemon.record("how many there are", media.length);
  for (const [index, item] of media.entries()) {
    const ref = { kind: "media", runId, mediaId: item.id };
    const file = (await ask(`number ${index}`, "files.stat", { ref }))?.file;
    if (!file) continue;
    const pieces = [];
    for (let offset = 0; offset < file.size; offset += MIB) {
      const read = { ref: file.ref, contentHash: file.contentHash, offset, length: MIB };
      pieces.push(Buffer.from((await ask(`number ${index} from ${offset}`, "files.read", read)).data, "base64"));
    }
    daemon.record(`number ${index}, the whole`, sha256(Buffer.concat(pieces)) === item.contentHash);
  }

  const [first, second] = media;
  const refTo = (item, of = runId) => ({ kind: "media", runId: of, mediaId: item.id });
  for (const [name, ref] of [
    ["another run's", refTo(first, secretive)],
    ["no run's", refTo(first, "run_nobody")],
    ["an id that is none", { kind: "media", runId, mediaId: "med_00000000000000000000000000" }],
    ["an id in small letters", { kind: "media", runId, mediaId: `med_${"a".repeat(26)}` }],
    ["a pattern", { kind: "media", runId, mediaId: "%" }],
    ["an empty id", { kind: "media", runId, mediaId: "" }],
    ["no id", { kind: "media", runId }],
    ["a word too many", { ...refTo(first), path: "/etc/passwd" }],
  ])
    await ask(name, "files.stat", { ref });
  for (const [who, as] of [
    ["alice", token.token],
    ["nobody", "orca1.none"],
  ]) {
    await ask(`${who} asks`, "files.stat", { ref: refTo(first) }, as);
    const read = { ref: refTo(first), contentHash: first.contentHash, offset: 0, length: 8 };
    await ask(`${who} asks`, "files.read", read, as);
  }

  const kept = ({ contentHash }) => join(workspace, ".orrery/media", contentHash);
  rmSync(kept(first));
  writeFileSync(kept(second), "something else");
  for (const [name, item] of [
    ["lost", first],
    ["damaged", second],
  ]) {
    await ask(name, "files.stat", { ref: refTo(item) });
    await ask(name, "files.read", { ref: refTo(item), contentHash: item.contentHash, offset: 0, length: 8 });
  }
  await daemon.stop();
}
