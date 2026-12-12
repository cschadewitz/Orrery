/**
 * The publisher process of feedback-git-publisher-kill.test.ts, started with
 * `<storeDir> <scratchRoot> <remoteUrl> <objectsDir> <intentJson> <mode>`. It publishes the push
 * intent through an outbox under `<storeDir>` and SIGKILLs itself just before git pushes
 * (`before-push`) or just after the push returned, before its outcome is recorded (`after-push`).
 */
import { FeedbackEffectRecordSchema, EffectOutbox, JsonlDurableInbox } from "@orrery/store";
import { GitPublisher, spawnGit, type FeedbackPushIntent } from "../src/triggers/publish/git-publisher.js";
import { pushTarget } from "./feedback-git-publisher-fixture.js";

const [storeDir, scratchRoot, remoteUrl, objectsDir, intentJson, mode] = process.argv.slice(2) as [
  string,
  string,
  string,
  string,
  string,
  "before-push" | "after-push",
];
const die = () => (process.platform === "win32" ? process.exit(87) : process.kill(process.pid, "SIGKILL"));

const publisher = new GitPublisher({
  outbox: new EffectOutbox(new JsonlDurableInbox(storeDir, FeedbackEffectRecordSchema)),
  outboxId: "github-42",
  scratchRoot,
  git: async (call) => {
    if (call.args[0] === "push" && mode === "before-push") die();
    const result = await spawnGit(call);
    if (call.args[0] === "push" && mode === "after-push") die();
    return result;
  },
});
await publisher.publish(JSON.parse(intentJson) as FeedbackPushIntent, pushTarget(remoteUrl, objectsDir));
