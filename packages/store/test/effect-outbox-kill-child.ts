/**
 * The writer process of effect-outbox-kill.test.ts, started with `<dir> <mode>`: it records a push
 * intent in the outbox under `<dir>` and, for `after-outcome`, its success, then SIGKILLs itself.
 * A SIGKILL runs no catch or finally, so the store holds exactly what a crash there leaves.
 */
import { EffectOutbox, FeedbackEffectRecordSchema, JsonlDurableInbox } from "@orrery/store";

const [dir, mode] = process.argv.slice(2) as [string, "after-intent" | "after-outcome"];
const die = () => (process.platform === "win32" ? process.exit(87) : process.kill(process.pid, "SIGKILL"));

const outbox = new EffectOutbox(new JsonlDurableInbox(dir, FeedbackEffectRecordSchema));
const lane = { workspaceId: "ws", repositoryId: 42, prNumber: 7 };
await outbox.recordIntent("github-42", {
  v: 1,
  effectId: "push-1",
  batchId: `sha256:${"b".repeat(64)}`,
  runId: "run-1",
  lane,
  createdAt: new Date().toISOString(),
  kind: "push",
  ref: "refs/heads/feature",
  expectedHead: "a".repeat(40),
  candidate: "c".repeat(40),
});
if (mode === "after-outcome")
  await outbox.recordOutcome("github-42", {
    v: 1,
    kind: "push",
    effectId: "push-1",
    outcome: "success",
    remoteHead: "c".repeat(40),
    at: new Date().toISOString(),
  });
die();
