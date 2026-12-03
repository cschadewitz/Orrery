/**
 * The judged read lane on the Codex app-server route (#1186): a plain-language rule may allow one read through
 * ORCA's own read tool (`orca.read_file`, #1173), once, of the file ORCA verified and bound by identity. A hard-linked
 * file, a file swapped after the decision, a link, and any typed restriction are refused or go to the person.
 *
 * Deterministic fakes only: no network, key, model or paid call.
 */
import { link, mkdir, mkdtemp, realpath, rename, rm, symlink, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { AgentSpecSchema, silentLogger, type JudgedDecision, type PermissionPolicy } from "@orca/core";
import {
  answerCodexOrcaTool,
  CODEX_ORCA_NAMESPACE,
  ORCA_READ_REFUSALS,
  type CodexOrcaToolsOptions,
} from "../src/codex-app-server-orca-tools.js";
import { judgedLane } from "../src/judged-lane.js";
import { LocalHost, loadEffectivePermissionPolicy } from "../src/index.js";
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

describe("the judged read lane through ORCA's read tool (#1186)", () => {
  let work: string;
  let file: string;
  let current: PermissionPolicy;
  let decisions: string[];
  let records: unknown[];
  let asked: (JudgedDecision | undefined)[];
  const controller = new AbortController();

  beforeEach(async () => {
    work = await realpath(await mkdtemp(join(tmpdir(), "orca-1186-")));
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
    more: Partial<CodexOrcaToolsOptions> = {},
  ): CodexOrcaToolsOptions => {
    const protectedPaths = { readOnly: [], noAccess: [join(work, ".orca")], agentAreas: [] };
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
  const read = (o: CodexOrcaToolsOptions, path = file) =>
    answerCodexOrcaTool(o, {
      threadId: "thr",
      turnId: "turn-1",
      callId: "call_1",
      namespace: CODEX_ORCA_NAMESPACE,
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
    expect(r).toMatchObject({ success: false, contentItems: [{ text: ORCA_READ_REFUSALS.denied }] });
    expect(asked).toEqual([]);
  });
});
