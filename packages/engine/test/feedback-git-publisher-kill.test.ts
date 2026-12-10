/**
 * Kill points of the feedback git publisher (#1852): a publisher process SIGKILLed just before
 * git pushes and just after the push returned, before the outcome was recorded. After restart a
 * reconcile settles the effect by reading the remote: pushed once in both cases, never twice.
 */
import { spawn } from "node:child_process";
import { mkdtemp, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, describe, expect, it } from "vitest";
import { EffectOutbox, FeedbackEffectRecordSchema, JsonlDurableInbox } from "@orrery/store";
import { GitPublisher } from "../src/triggers/publish/git-publisher.js";
import { childCommand } from "./child-command.js";
import { publishFixture, spyGit } from "./feedback-git-publisher-fixture.js";

const childEntry = new URL("./feedback-git-publisher-child.ts", import.meta.url);
const cleanup: (() => Promise<unknown>)[] = [];
afterEach(async () => {
  for (const done of cleanup.splice(0).reverse()) await done();
});

function publisherProcess(args: string[]) {
  return new Promise<{ code: number | null; signal: NodeJS.Signals | null }>((resolve, reject) => {
    const child = spawn(process.execPath, childCommand(childEntry, args), { stdio: ["ignore", "ignore", "pipe"] });
    let errors = "";
    child.stderr.on("data", (chunk: Buffer) => (errors += chunk.toString()));
    child.on("error", reject);
    child.on("exit", (code, signal) =>
      code !== null && code !== 87 ? reject(new Error(errors || `exit ${code}`)) : resolve({ code, signal }),
    );
  });
}

describe("feedback git publisher kill points", () => {
  for (const mode of ["before-push", "after-push"] as const)
    it(`settles once after a crash ${mode.replace("-", " the ")}`, async () => {
      const f = await publishFixture();
      cleanup.push(() => f.remote.close());
      const dir = await mkdtemp(join(tmpdir(), "orrery-publisher-kill-"));
      cleanup.push(() => rm(dir, { recursive: true, force: true }));
      const storeDir = join(dir, "effects");
      const scratchRoot = join(dir, "scratch");
      const end = await publisherProcess([
        storeDir,
        scratchRoot,
        f.remote.url,
        f.objectsDir,
        JSON.stringify(f.intent),
        mode,
      ]);
      expect(end.signal === "SIGKILL" || end.code === 87).toBe(true);
      expect(await f.remote.head("feature")).toBe(mode === "after-push" ? f.candidate : f.head);

      const outbox = new EffectOutbox(new JsonlDurableInbox(storeDir, FeedbackEffectRecordSchema));
      expect(await outbox.get("github-42", "push-1")).toMatchObject({ state: "pending" });
      const spy = spyGit();
      const restarted = new GitPublisher({ outbox, outboxId: "github-42", scratchRoot, git: spy.git });
      // The restarted daemon asks to publish the same intent again: it reconciles first.
      expect(await restarted.publish(f.intent, { remoteUrl: f.remote.url, objectsDir: f.objectsDir })).toMatchObject({
        state: "success",
        outcome: { remoteHead: f.candidate },
      });
      expect(spy.count("push")).toBe(mode === "after-push" ? 0 : 1);
      expect(await f.remote.head("feature")).toBe(f.candidate);
    });
});
