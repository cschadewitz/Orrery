/**
 * The peer service process of peers-recovery.test.ts, started with `<dir> <mode>` over the test's
 * store directory. It registers `api` and `web` in one run scope, then stops dead at one boundary:
 * - `after-admit`: a send was admitted durably, and the process dies before it could answer;
 * - `in-lock`: dies inside the journal's lock, under the lease fence, before the event is written;
 * - `after-claim`: a message was claimed (handed to the agent), and the process dies before the
 *   claim was confirmed;
 * - `torn`: dies halfway through writing a line after an admitted send.
 * A SIGKILL runs no catch or finally and releases no lock, so the store holds exactly what a
 * crash there leaves behind.
 */
import { appendFile, readdir } from "node:fs/promises";
import { join } from "node:path";
import { peerRunScopeId, type PeerRegistration } from "@orrery/core";
import { JsonlMailboxJournal } from "@orrery/store";
import { JournalPeerService } from "../src/index.js";

const [dir, mode] = process.argv.slice(2) as [string, string];
const die = () => (process.platform === "win32" ? process.exit(87) : process.kill(process.pid, "SIGKILL"));
const rootRunId = "run_ROOT";
const scope = { kind: "run" as const, scopeId: peerRunScopeId(rootRunId), rootRunId };
let armed = false;
const service = new JournalPeerService({
  journal: new JsonlMailboxJournal(dir),
  guard: () => {
    if (armed) die();
  },
});
const join_ = (name: string) =>
  service.register({
    scope,
    binding: { kind: "step", runId: rootRunId, delegationId: `step_${name}`, nodeId: name },
    groups: ["build-team"],
    label: name,
    ownerPrincipalId: "owner",
    attempt: { stepRunId: `step_${name}` },
    can: ["discover", "send", "receive"],
    deliveryMode: "tools",
    steer: false,
    inboxTurns: 1,
  } satisfies PeerRegistration);
const api = await join_("api");
const web = await join_("web");
const caller = (p: typeof api) => ({
  scopeId: scope.scopeId,
  participantId: p.participantId,
  generation: p.generation,
});
const send = () => service.send(caller(api), { to: [web.participantId], body: "survives", idempotencyKey: "k1" });

if (mode === "in-lock") {
  armed = true;
  await send();
} else {
  await send();
  if (mode === "after-admit") die();
  if (mode === "after-claim") {
    await service.claim(caller(web), { via: "tools" });
    die();
  }
  if (mode === "torn") {
    const peers = join(dir, "peers");
    const [file] = (await readdir(peers)).filter((name) => name.endsWith(".jsonl"));
    await appendFile(join(peers, file!), '{"key":"seq:9","body":{"type":"message.adm');
    die();
  }
}
process.stdout.write("finished");
