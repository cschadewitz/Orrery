/**
 * A real `orrery serve` with the `feedback-triggers` flag on offers pause and inspect (#454, #1852):
 * the compiled CLI is the daemon, the enrolled binding is in its own store, and every call goes over
 * the wire. Without the flag none of the methods exist.
 *
 * Needs `pnpm run build` first, as every `startTestDaemon` suite does.
 */
import { join } from "node:path";
import { afterAll, describe, expect, it } from "vitest";
import { FeedbackBindingSchema } from "@orrery/core";
import { CLIENT_PROTOCOL } from "@orrery/protocol";
import { FileFeedbackBindingStore, workspaceIdentity } from "@orrery/store";
import { startTestDaemon, type TestDaemon } from "@orrery/testing/two-daemons";

const METHODS = [
  "triggers.list",
  "triggers.get",
  "triggers.setEnabled",
  "triggers.settleEffect",
  "intake.list",
  "intake.get",
];
const daemons: TestDaemon[] = [];
afterAll(async () => {
  for (const daemon of daemons) await daemon.close();
});

async function start(env: Record<string, string>) {
  const daemon = await startTestDaemon({ name: "feedback", env });
  daemons.push(daemon);
  const hello = await daemon.call("hello", { client: "feedback-serve-454", protocol: CLIENT_PROTOCOL });
  if (!hello.ok) throw new Error(hello.error.message);
  const { methods } = hello.result as { methods: string[] };
  return { daemon, offered: METHODS.filter((method) => methods.includes(method)) };
}

describe("feedback triggers under orrery serve", () => {
  it("offers pause and inspect, and pauses and resumes a binding of its workspace", async () => {
    const { daemon, offered } = await start({ ORRERY_EXPERIMENTAL: "feedback-triggers" });
    expect(offered).toEqual(METHODS);
    const store = FileFeedbackBindingStore.forConfigDir(daemon.dir);
    // Paused, so the poller asks GitHub nothing until the test ends.
    await store.create(
      FeedbackBindingSchema.parse({
        v: 1,
        bindingId: "fb-serve",
        revision: 1,
        provider: "github",
        repositoryId: 4242,
        repositoryName: "acme/widgets",
        workspaceId: await workspaceIdentity(join(daemon.dir, ".orrery")),
        state: "disabled",
        reviewers: [{ id: 7, login: "cal" }],
        tokenAccountId: 8,
        sourceSecret: "gh-read",
        publishSecret: "gh-write",
        workflowId: "address-feedback",
        agentId: "codex",
        verify: [["true"]],
        profileDigest: `sha256:${"d".repeat(64)}`,
        baseline: { maxPrNumber: 0, completedAt: new Date(0).toISOString() },
      }),
    );
    const set = (params: object) => daemon.call("triggers.setEnabled", { bindingId: "fb-serve", ...params });
    expect(await set({ revision: 1, enabled: false, cancel: true })).toMatchObject({
      ok: true,
      result: { state: "disabled", revision: 1, cancelled: [], notCancelled: [] },
    });
    // The running pipeline answers it: there is no such effect, rather than nobody to ask.
    expect(
      await daemon.call("triggers.settleEffect", {
        bindingId: "fb-serve",
        effectId: "push-none",
        reason: "effect-uncertain",
      }),
    ).toMatchObject({ ok: false, error: { code: "REVISION_STALE" } });
    expect(await daemon.call("intake.list", { bindingId: "fb-serve" })).toMatchObject({
      ok: true,
      result: { events: [] },
    });
    expect(await daemon.call("intake.get", { bindingId: "fb-serve", eventId: "iev_none" })).toMatchObject({
      ok: false,
      error: { code: "TRIGGER_NOT_FOUND" },
    });
    expect(await set({ revision: 7, enabled: true })).toMatchObject({ ok: false, error: { code: "REVISION_STALE" } });
    expect(await set({ revision: 1, enabled: true })).toMatchObject({ ok: true, result: { state: "enabled" } });
    expect((await store.get("fb-serve"))?.state).not.toBe("disabled");
  }, 60_000);

  it("offers none of them with the flag off", async () => {
    expect((await start({})).offered).toEqual([]);
  }, 60_000);
});
