/**
 * Writing a connected agent through Config's studio (#1371): it adds exactly one entry, refuses
 * over somebody's unsaved draft, discards its own edit when validation refuses it (so a refused
 * connect leaves nothing), stops for the permission-policy confirmation, and reports the apply's
 * outcome.
 */
import { describe, expect, it } from "vitest";
import type { ConfigApplyResult } from "@orrery/protocol";
import type { EditIntent, FieldError } from "../src/config/structured-form/contracts.js";
import type { EditorSnapshot } from "../src/config/structured-form/editor-session.js";
import {
  addAgentEdits,
  commitAgentEntry,
  stageAgentEntry,
  writeBlocked,
  type StudioPort,
} from "../src/agents/connect-agent-model.js";

const ENTRY = { id: "gemini-2", command: "gemini", args: ["--acp"], env: { GEMINI_CLI_HOME: "/h" } };

function studio(
  options: {
    value?: unknown;
    dirty?: boolean;
    errors?: FieldError[];
    policy?: boolean;
    reason?: string;
    saves?: boolean;
    applies?: ConfigApplyResult["outcome"];
  } = {},
) {
  const log: string[] = [];
  const edits: EditIntent[][] = [];
  let state: EditorSnapshot = { phase: "editing", sequence: 0, edits: [], errors: [], changes: [] };
  let dirty = options.dirty ?? false;
  const port: StudioPort = {
    get dirty() {
      return dirty;
    },
    get retained() {
      return dirty;
    },
    busy: false,
    mode: "form",
    value: options.value ?? { agents: [{ id: "claude", command: "claude-agent-acp" }] },
    get state() {
      return state;
    },
    reason: () => options.reason,
    editAccess: () => ({ allowed: true }),
    edit: (next) => {
      edits.push([...next]);
      dirty = true;
      log.push("edit");
    },
    validate: async () => {
      log.push("validate");
      const errors = options.errors ?? [];
      state = { ...state, phase: errors.length ? "blocked" : "reviewed", errors };
    },
    save: async (confirmed) => {
      log.push(`save:${String(confirmed)}`);
      if (options.policy && !confirmed) return;
      if (options.saves === false) {
        state = { ...state, phase: "blocked", message: "Write refused. Draft retained." };
        return;
      }
      dirty = false;
      state = { ...state, phase: "saved" };
    },
    apply: async () => {
      log.push("apply");
      if (options.applies) state = { ...state, phase: "active", applyOutcome: options.applies };
    },
    policyChange: () => options.policy ?? false,
    discard: () => {
      dirty = false;
      log.push("discard");
    },
    switchMode: () => true,
  };
  return { port, log, edits };
}

describe("connect-an-agent writes", () => {
  it("appends the entry to agents:, or creates the list when there is none", () => {
    expect(addAgentEdits({ agents: [{ id: "a" }, { id: "b" }] }, ENTRY)).toEqual([
      { kind: "insert", path: ["agents"], index: 2, value: ENTRY },
    ]);
    expect(addAgentEdits({ version: 1 }, ENTRY)).toEqual([{ kind: "set", path: ["agents"], value: [ENTRY] }]);
  });

  it("refuses over an unsaved draft in Config, and touches nothing", async () => {
    const s = studio({ dirty: true });
    expect(writeBlocked(s.port)).toMatch(/changes that are not saved/);
    expect(await stageAgentEntry(s.port, ENTRY)).toEqual({
      kind: "refused",
      message: expect.stringMatching(/not saved/),
    });
    expect(s.log).toEqual([]);
  });

  it("refuses with the studio's reason on a read-only connection", async () => {
    const s = studio({ reason: "This daemon does not offer config.set." });
    expect(await stageAgentEntry(s.port, ENTRY)).toEqual({
      kind: "refused",
      message: "This daemon does not offer config.set.",
    });
    expect(s.log).toEqual([]);
  });

  it("adds one entry, validates, saves and applies it", async () => {
    const s = studio({ applies: "restart-required" });
    expect(await stageAgentEntry(s.port, ENTRY)).toEqual({ kind: "ready" });
    expect(s.edits).toEqual([[{ kind: "insert", path: ["agents"], index: 1, value: ENTRY }]]);
    expect(await commitAgentEntry(s.port, false)).toEqual({ kind: "applied", outcome: "restart-required" });
    expect(s.log).toEqual(["edit", "validate", "save:false", "apply"]);
  });

  it("discards its own edit when validation refuses it, and says why", async () => {
    const s = studio({ errors: [{ path: ["agents", 1, "command"], message: "Required" }] });
    const staged = await stageAgentEntry(s.port, ENTRY);
    expect(staged).toEqual({ kind: "refused", message: expect.stringContaining("agents.1.command: Required") });
    expect(staged.kind === "refused" && staged.message).toMatch(/Nothing was written\.$/);
    expect(s.log).toEqual(["edit", "validate", "discard"]);
    expect(s.port.dirty).toBe(false);
  });

  it("stops for the permission-policy confirmation, and saves only with it", async () => {
    const s = studio({ policy: true, applies: "applied" });
    expect(await stageAgentEntry(s.port, ENTRY)).toEqual({ kind: "policy" });
    expect(s.log).toEqual(["edit", "validate"]);
    // Without the confirmation the studio does not save: nothing is applied.
    expect(await commitAgentEntry(s.port, false)).toEqual({
      kind: "refused",
      message: "The save did not finish.",
      draft: true,
    });
    expect(s.log).not.toContain("apply");
    expect(await commitAgentEntry(s.port, true)).toEqual({ kind: "applied", outcome: "applied" });
  });

  it("reports a refused save with the draft Config kept, and a save whose apply did not answer", async () => {
    const refused = studio({ saves: false });
    await stageAgentEntry(refused.port, ENTRY);
    expect(await commitAgentEntry(refused.port, false)).toEqual({
      kind: "refused",
      message: "Write refused. Draft retained.",
      draft: true,
    });
    const unanswered = studio();
    await stageAgentEntry(unanswered.port, ENTRY);
    expect(await commitAgentEntry(unanswered.port, false)).toEqual({
      kind: "saved",
      message: expect.stringMatching(/^Saved, but not applied/),
    });
  });
});
