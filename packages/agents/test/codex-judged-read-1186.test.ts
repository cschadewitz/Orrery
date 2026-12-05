/**
 * The judged read lane on the Codex app-server route (#1186): a plain-language rule may allow one read through
 * Orrery's own read tool (`orrery.read_file`, #1173), once, of the file Orrery verified and bound by identity. A hard-linked
 * file, a file swapped after the decision, a link, and any typed restriction are refused or go to the person.
 *
 * Deterministic fakes only: no network, key, model or paid call.
 */
import { link, mkdir, mkdtemp, realpath, rename, rm, symlink, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { AgentSpecSchema, silentLogger, type JudgedDecision, type PermissionPolicy } from "@orrery/core";
import {
  answerCodexOrreryTool,
  CODEX_ORRERY_NAMESPACE,
  ORRERY_READ_REFUSALS,
  type CodexOrreryToolsOptions,
} from "../src/codex-app-server-orrery-tools.js";
import { OwnedFsNotDispatched, type OwnedFsBinding } from "../src/owned-fs-io.js";
import { judgedLane } from "../src/judged-lane.js";
import { LocalHost, loadEffectivePermissionPolicy } from "../src/index.js";
import type { AgentHost, HostFileSystem } from "../src/host.js";
import type { JudgePermission, PlainRuleJudgeOutcome } from "../src/review-judge/plain-rule.js";

const RULE = { match: { kind: "read", pathPrefix: "docs" }, judge: { criterion: "Reading the docs is fine." } };

async function policyOf(rules: unknown[]): Promise<PermissionPolicy> {
  const agent = AgentSpecSchema.parse({ id: "codex", command: "x", permissions: { default: "ask", rules } });
  return loadEffectivePermissionPolicy(agent, []);
}

function fakeJudge(answer?: Partial<PlainRuleJudgeOutcome>) {
  return vi.fn<JudgePermission>(async (input) => ({
    outcome: "allow",
    verdict: "covered",
    ruleId: input.rules[0]!.ruleId,
    ruleRevision: input.rules[0]!.ruleRevision,
    reasonCode: "matches-criterion",
    verdicts: [],
    judgeConfigRef: "judge-ref",
    ...answer,
  }));
}

describe("the judged read lane through Orrery's read tool (#1186)", () => {
  let work: string;
  let file: string;
  let current: PermissionPolicy;
  let decisions: string[];
  let records: unknown[];
  let asked: (JudgedDecision | undefined)[];
  const controller = new AbortController();

  beforeEach(async () => {
    work = await realpath(await mkdtemp(join(tmpdir(), "orrery-1186-")));
    await mkdir(join(work, "docs"));
    file = join(work, "docs", "a.md");
    await writeFile(file, "# a\n");
    current = await policyOf([RULE]);
    decisions = [];
    records = [];
    asked = [];
  });
  afterEach(() => rm(work, { recursive: true, force: true }));

  const options = (
    judge: JudgePermission | undefined,
    more: Partial<CodexOrreryToolsOptions> = {},
  ): CodexOrreryToolsOptions => {
    const protectedPaths = { readOnly: [], noAccess: [join(work, ".orrery")], agentAreas: [] };
    const scope = { workspaceCwd: work, protectedPaths };
    return {
      sessionId: "sess",
      threadId: () => "thr",
      liveTurn: async (id) =>
        id === "turn-1" ? { id, signal: controller.signal, live: () => true, deliverables: [] } : undefined,
      roots: [work],
      protectedPaths,
      host: new LocalHost({ id: "local", type: "local" }),
      policy: async () => current,
      scope,
      read: {
        recordFsOperation: async (record) => {
          records.push(record);
          return async (outcome) => {
            records.push(outcome);
          };
        },
      },
      askPermission: async (_req, _inv, judged) => (asked.push(judged), "decline"),
      ...(judge
        ? { judgeRead: judgedLane({ judge, reload: async () => current, localHost: true, redact: (t) => t }) }
        : {}),
      onPermission: (info) => decisions.push(info.decision),
      emit: () => undefined,
      logger: silentLogger,
      ...more,
    };
  };
  const read = (o: CodexOrreryToolsOptions, path = file) =>
    answerCodexOrreryTool(o, {
      threadId: "thr",
      turnId: "turn-1",
      callId: "call_1",
      namespace: CODEX_ORRERY_NAMESPACE,
      tool: "read_file",
      arguments: { file_path: path },
    });

  it("allows a read by a matching rule once, showing the judge only the verified workspace-relative path", async () => {
    const judge = fakeJudge();
    const r = await read(options(judge));
    expect(r.success).toBe(true);
    expect(judge.mock.calls[0]![0].action).toMatchObject({
      kind: "read",
      title: "Read docs/a.md",
      locations: ["docs/a.md"],
      targetsVerified: true,
    });
    expect(JSON.stringify(judge.mock.calls[0]![0])).not.toContain(work);
    expect(decisions).toContain("fs:judged");
    expect(records[0]).toMatchObject({ decision: "judged", io: "bound" });
    // Once: the next read is judged again.
    await read(options(judge));
    expect(judge).toHaveBeenCalledTimes(2);
  });

  it("changes nothing without the judge: the person decides", async () => {
    const r = await read(options(undefined));
    expect(r.success).toBe(false);
    expect(asked).toEqual([undefined]);
  });

  it("refuses a hard-linked target without contacting the judge, and asks the person", async () => {
    await link(file, join(work, "docs", "b.md"));
    const judge = fakeJudge();
    const r = await read(options(judge));
    expect(r.success).toBe(false);
    expect(judge).not.toHaveBeenCalled();
    expect(asked).toEqual([expect.objectContaining({ verdict: "outside-envelope" })]);
  });

  it("never judges a read reached through a link", async () => {
    await symlink(file, join(work, "docs", "via.md"));
    const judge = fakeJudge();
    await read(options(judge), join(work, "docs", "via.md"));
    expect(judge).not.toHaveBeenCalled();
    expect(asked).toHaveLength(1);
  });

  it("refuses a file swapped while the judge decided, reading nothing of it", async () => {
    const judge = vi.fn<JudgePermission>(async (input) => {
      const other = join(work, "docs", "other.md");
      await writeFile(other, "swapped\n");
      await rename(other, file);
      return fakeJudge()(input, controller.signal);
    });
    const r = await read(options(judge));
    expect(r.success).toBe(false);
    expect(JSON.stringify(r)).not.toContain("swapped");
  });

  // What a judged allow lets Orrery read (Cal on #1681): an inert fake reader stands in for the host's bound I/O, so this
  // shows the options the read is opened with, not the host's own enforcement (`owned-fs-io.ts` checks the descriptor).
  describe("the opened file's single link, checked on the descriptor before any byte is read", () => {
    /** The local host, its bound reader replaced by one that records its options and may refuse as the descriptor check does. */
    const fakeReader = (refuse: boolean) => {
      const real = new LocalHost({ id: "local", type: "local" });
      const calls: { singleLink?: boolean; maxBytes?: number }[] = [];
      const read = vi.fn(async (binding: OwnedFsBinding, opts?: { singleLink?: boolean; maxBytes?: number }) => {
        calls.push({ ...opts });
        if (refuse && opts?.singleLink === true) throw new OwnedFsNotDispatched("changed");
        return real.fs.bound!.read(binding, opts);
      });
      const host = Object.assign(Object.create(Object.getPrototypeOf(real) as object) as AgentHost, real, {
        fs: Object.assign(Object.create(Object.getPrototypeOf(real.fs) as object) as HostFileSystem, real.fs, {
          bound: { ...real.fs.bound!, read },
        }),
      });
      return { host, calls, read };
    };

    it("asks for the single-link check on a judged read, and returns no content when the opened file fails it", async () => {
      const passing = fakeReader(false);
      const ok = await read({ ...options(fakeJudge()), host: passing.host });
      expect(ok.success).toBe(true);
      expect(passing.calls).toEqual([expect.objectContaining({ singleLink: true })]);
      const refusing = fakeReader(true);
      const r = await read({ ...options(fakeJudge()), host: refusing.host });
      expect(refusing.read).toHaveBeenCalledTimes(1);
      expect(r).toMatchObject({ success: false, contentItems: [{ text: ORRERY_READ_REFUSALS.changed }] });
      expect(JSON.stringify(r)).not.toContain("# a");
      expect(records.at(-1)).toBe("not-dispatched");
    });

    it("leaves a typed or a person's allow as it was: no single-link requirement", async () => {
      const typed = fakeReader(true);
      current = await policyOf([{ match: { kind: "read" }, decision: "allow" }]);
      const t = await read({ ...options(fakeJudge()), host: typed.host });
      expect(t.success).toBe(true);
      expect(typed.calls).toEqual([expect.not.objectContaining({ singleLink: true })]);
      current = await policyOf([RULE]);
      const person = fakeReader(true);
      const p = await read({
        ...options(undefined),
        host: person.host,
        askPermission: async () => "accept",
      });
      expect(p.success).toBe(true);
      expect(person.calls).toEqual([expect.not.objectContaining({ singleLink: true })]);
    });
  });

  it("is closed by a typed ask anywhere in the policy, and a deny written meanwhile refuses without asking", async () => {
    current = await policyOf([RULE, { match: { kind: "read", titlePattern: "a\\.md" }, decision: "ask" }]);
    const judge = fakeJudge();
    await read(options(judge));
    expect(judge).not.toHaveBeenCalled();
    expect(asked).toEqual([expect.objectContaining({ verdict: "hard-boundary" })]);
    current = await policyOf([RULE]);
    asked = [];
    const denying = vi.fn<JudgePermission>(async (input) => {
      current = await policyOf([{ match: { kind: "read" }, decision: "deny" }, RULE]);
      return fakeJudge()(input, controller.signal);
    });
    const r = await read(options(denying));
    expect(r).toMatchObject({ success: false, contentItems: [{ text: ORRERY_READ_REFUSALS.denied }] });
    expect(asked).toEqual([]);
  });
});
