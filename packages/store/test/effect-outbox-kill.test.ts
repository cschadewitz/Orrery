/**
 * Kill points of the effect outbox (#1852): a writer process SIGKILLed right after an intent was
 * acknowledged, and right after its outcome was. After the restart the store holds exactly what
 * was acknowledged: a pending effect to reconcile (never a settled one, never none), or the
 * settled outcome; and replaying the same writes adds nothing.
 */
import { spawn } from "node:child_process";
import { appendFile, mkdtemp, readFile, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { basename, join } from "node:path";
import { fileURLToPath } from "node:url";
import { afterEach, describe, expect, it } from "vitest";
import { EffectOutbox, FeedbackEffectRecordSchema, JsonlDurableInbox } from "@orrery/store";
import { childBundle } from "@orrery/testing/child-bundle";

const entry = fileURLToPath(new URL("./effect-outbox-kill-child.ts", import.meta.url));

function runChild(dir: string, mode: string): Promise<{ code: number | null; signal: NodeJS.Signals | null }> {
  const bundled = childBundle(basename(entry, ".ts"), { entries: { main: entry } })?.main;
  const args = bundled ? [bundled, dir, mode] : ["--import", "tsx", entry, dir, mode];
  return new Promise((resolve, reject) => {
    const child = spawn(process.execPath, args, { stdio: ["ignore", "ignore", "pipe"] });
    let errors = "";
    child.stderr.on("data", (chunk: Buffer) => (errors += chunk.toString()));
    child.on("error", reject);
    child.on("exit", (code, signal) =>
      errors && code !== 87 && !signal ? reject(new Error(errors)) : resolve({ code, signal }),
    );
  });
}
const killed = (end: { code: number | null; signal: NodeJS.Signals | null }) =>
  end.signal === "SIGKILL" || end.code === 87;

const dirs: string[] = [];
afterEach(async () => {
  for (const d of dirs.splice(0)) await rm(d, { recursive: true, force: true });
});
const open = (dir: string) => new EffectOutbox(new JsonlDurableInbox(dir, FeedbackEffectRecordSchema));

describe("effect outbox kill points", () => {
  it("a writer killed after its intent leaves a pending effect that replays without a second record", async () => {
    const dir = await mkdtemp(join(tmpdir(), "orrery-outbox-kill-"));
    dirs.push(dir);
    expect(killed(await runChild(dir, "after-intent"))).toBe(true);
    const outbox = open(dir);
    const view = await outbox.get("github-42", "push-1");
    expect(view).toMatchObject({ state: "pending", intent: { candidate: "c".repeat(40) } });
    expect(await outbox.list("github-42", { open: true })).toHaveLength(1);
    // The restarted publisher rebuilds the same intent (a new time) and gets the stored one back.
    expect(
      (await outbox.recordIntent("github-42", { ...view!.intent, createdAt: new Date().toISOString() })).fresh,
    ).toBe(false);
    // A torn line from a later crash mid-append is no record; the next write settles it.
    await appendFile(join(dir, "github-42.jsonl"), '{"type":"inbox.item","seq":1');
    expect((await outbox.list("github-42")).map((v) => v.state)).toEqual(["pending"]);
    await outbox.recordOutcome("github-42", {
      v: 1,
      kind: "push",
      effectId: "push-1",
      outcome: "uncertain",
      reason: "effect-uncertain",
      at: new Date().toISOString(),
    });
    expect(await outbox.get("github-42", "push-1")).toMatchObject({ state: "uncertain" });
    expect((await readFile(join(dir, "github-42.jsonl"), "utf8")).trim().split("\n")).toHaveLength(2);
  });

  it("a writer killed after its outcome leaves the effect settled", async () => {
    const dir = await mkdtemp(join(tmpdir(), "orrery-outbox-kill-"));
    dirs.push(dir);
    expect(killed(await runChild(dir, "after-outcome"))).toBe(true);
    const outbox = open(dir);
    expect(await outbox.get("github-42", "push-1")).toMatchObject({
      state: "success",
      outcome: { remoteHead: "c".repeat(40) },
    });
    expect(await outbox.list("github-42", { open: true })).toEqual([]);
  });
});
