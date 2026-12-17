/**
 * #2251: the notes a `permission.request` hook puts on an ask, as the engine's `HookToolGate`
 * emits them, read back through the protocol's own `HookAskNotesSchema`, which the app parses
 * as one group. A note the run's redaction lengthened past the bound, and one of wide characters,
 * must both still parse, so neither hides the others.
 */
import { mkdir, mkdtemp, realpath, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { hookProcessSlots, type HookCommandResult } from "@orrery/agents";
import { hookCommandVariables, HookDefinitionSchema, hookRef, type DeclaredHook } from "@orrery/core";
import { HookToolGate } from "@orrery/engine";
import { HookAskNotesSchema } from "@orrery/protocol";

const RUN = "run_01";
let base: string;

beforeEach(async () => {
  vi.stubEnv("ORRERY_EXPERIMENTAL", "hooks");
  base = await realpath(await mkdtemp(join(tmpdir(), "orrery-ask-notes-")));
  await mkdir(join(base, "config", "hooks"), { recursive: true });
  await mkdir(join(base, "workspace"), { recursive: true });
  await writeFile(join(base, "config", "hooks", "gate.sh"), "#!/bin/sh\ncat > /dev/null\n");
  await writeFile(join(base, "pinned"), "#!/bin/sh\ncat > /dev/null\n");
});
afterEach(async () => {
  vi.unstubAllEnvs();
  await rm(base, { recursive: true, force: true });
});

function hook(id: string): DeclaredHook {
  const origin = { scope: "daemon" } as const;
  const definition = HookDefinitionSchema.parse({
    id,
    event: "permission.request",
    command: { program: "${ORRERY_HOOKS_DIR}/gate.sh" },
  });
  return { origin, sourceId: "daemon", ref: hookRef(origin, id), definition };
}

const NOTES: Record<string, string> = {
  plain: "Prod access needs a ticket",
  // 491 UTF-16 units as written; the redaction below makes each "#" ten units long.
  lengthened: `${"#".repeat(10)} ${"\u{1F600}".repeat(240)}`,
  wide: "\u{1F600}".repeat(250),
};

it("emits notes the protocol schema accepts, every one of them (#2251)", async () => {
  const sha = `sha256:${"0".repeat(64)}`;
  const gate = new HookToolGate({
    hooks: Object.keys(NOTES).map(hook),
    variables: hookCommandVariables(join(base, "config"), "posix"),
    context: () => ({
      run: { id: RUN, rootRunId: RUN, workflowId: "ai-sdlc", workflowVersion: "3" },
      step: { id: "step_01", nodeId: "build", nodeType: "agent", attempt: 1, agentId: "claude", hostId: "local" },
      secrets: {
        redactSecrets: <T>(value: T): T =>
          (typeof value === "string" ? value.replaceAll("#", "[REDACTED]") : value) as T,
      },
    }),
    trust: {
      check: async (h: DeclaredHook) => ({
        trusted: true,
        ref: h.ref,
        trustHash: sha,
        program: join(base, "pinned"),
        programDigest: sha,
      }),
    },
    writableRoots: async () => [{ source: "workspace.root", path: join(base, "workspace") }],
    daemon: { instanceId: "inst_1", workspaceId: "ws_1", orreryVersion: "0.10.0", protocol: "2.163" },
    workspaceRoot: join(base, "workspace"),
    slots: hookProcessSlots(4),
    runner: async (request): Promise<HookCommandResult> => ({
      outcome: "ok",
      decision: "continue",
      note: NOTES[request.hookId] ?? "",
      exitCode: 0,
      signal: null,
      completion: "verified",
      stderr: "",
      scratchRemoved: true,
      durationMs: 1,
    }),
    ran: async () => {},
  });
  const asked = {
    toolCallId: "tc_1",
    tool: "Bash",
    kind: "execute",
    title: "psql prod",
    paths: [],
    basis: "default",
    decision: "allow",
    options: [{ id: "allow", label: "Allow once" }],
  } as const;
  expect(await gate.permissionRequest(asked, new AbortController().signal)).toEqual({ decision: "continue" });
  const notes = gate.askNote("tc_1")?.notes;
  expect(notes?.map((entry) => entry.hookId)).toEqual(["plain", "lengthened", "wide"]);
  const parsed = HookAskNotesSchema.safeParse({ notes });
  expect(parsed.success).toBe(true);
  expect(parsed.data?.notes.map((entry) => entry.note.length)).toEqual([26, 499, 500]);
});
