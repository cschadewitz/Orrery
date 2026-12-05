/**
 * The judge's read lane on the Claude Agent SDK route (#1148): with Orrery's own read tool (#1142), a
 * plain-language rule may allow one read, once, of the very file Orrery bound and then reads, as #701 does
 * for an ACP agent's `fs/read_text_file`. An MCP client stands in for Claude, the permission bridge is
 * the session's, and a fake judge stands in for #701's.
 */
import { link, mkdir, mkdtemp, realpath, rename, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, describe, expect, it, vi } from "vitest";
import type * as acp from "@agentclientprotocol/sdk";
import { Client } from "@modelcontextprotocol/sdk/client/index.js";
import { InMemoryTransport } from "@modelcontextprotocol/sdk/inMemory.js";
import { silentLogger, type JudgedDecision } from "@orrery/core";
import {
  LocalHost,
  claudeSdkOrreryServer,
  claudeSdkPermissionBridge,
  type PermissionRuleRecord,
} from "../src/index.js";
import type { JudgePermission, PlainRuleJudgeOutcome } from "../src/review-judge/plain-rule.js";

const dirs: string[] = [];
let client: Client | undefined;
afterEach(async () => {
  await client?.close().catch(() => undefined);
  client = undefined;
  for (const dir of dirs.splice(0)) await rm(dir, { recursive: true, force: true });
});
async function temp(prefix: string): Promise<string> {
  const dir = await realpath(await mkdtemp(join(tmpdir(), prefix)));
  dirs.push(dir);
  return dir;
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

const READ_RULE = { match: { kind: "read", scope: "workspace" }, judge: { criterion: "Reading the docs." } } as const;
const DUMMY_SECRET = "dummy-s3cret-1148";

async function readThroughOrrery(opts: {
  judge?: JudgePermission;
  file?: string;
  answer?: string;
  /** While the judge decides, put a different file (a new identity) at `docs/a.md`. */
  swapWhileJudging?: boolean;
  /** After the decision, before the I/O (while it is recorded). */
  beforeIo?: (dir: string, sidecar: string) => Promise<void>;
  remote?: boolean;
}) {
  const dir = await temp("orrery-sdk-judged-read-");
  await mkdir(join(dir, "docs"));
  await writeFile(join(dir, "docs", "a.md"), "hello\n");
  await writeFile(join(dir, "docs", `${DUMMY_SECRET}.md`), "hello\n");
  const sidecar = join(await temp("orrery-sdk-judged-read-config-"), "permissions.json");
  const decisions: string[] = [];
  const rules: (PermissionRuleRecord | undefined)[] = [];
  const asked: { request: acp.RequestPermissionRequest; judged?: JudgedDecision }[] = [];
  const judge = opts.judge;
  const turnAbort = new AbortController();
  const liveTurn = () => ({ id: "turn-1", signal: turnAbort.signal });
  const bridge = claudeSdkPermissionBridge({
    agent: { id: "reader", permissions: { default: "ask", rules: [READ_RULE] } },
    sessionId: "sess_x",
    cwd: dir,
    protectedPaths: { readOnly: [], noAccess: [] },
    permissionFiles: [sidecar],
    liveTurn,
    parentOf: () => undefined,
    ...(judge
      ? {
          judgePermission: opts.swapWhileJudging
            ? async (input, signal) => {
                const answer = await judge(input, signal);
                await writeFile(join(dir, "docs", "other.md"), "swapped\n");
                await rename(join(dir, "docs", "other.md"), join(dir, "docs", "a.md"));
                return answer;
              }
            : judge,
        }
      : {}),
    redact: (text) => text.replaceAll(DUMMY_SECRET, "[redacted]"),
    ...(opts.remote ? { remoteWorkspace: true } : {}),
    onPermission: (info) => {
      decisions.push(info.decision);
      rules.push(info.rule);
    },
    askPermission: async (request, _invocation, judged) => {
      asked.push({ request, ...(judged ? { judged } : {}) });
      return opts.answer;
    },
    logger: silentLogger,
  });
  const server = claudeSdkOrreryServer({
    read: {
      roots: [dir],
      protectedPaths: { readOnly: [], noAccess: [] },
      host: new LocalHost({ id: "local", type: "local" }),
      admitted: Promise.resolve(true),
      liveTurn,
      authorize: bridge.authorizeRead,
      currentPolicy: bridge.currentPolicy,
      recordFsOperation: async () => {
        await opts.beforeIo?.(dir, sidecar);
        return async () => undefined;
      },
      logger: silentLogger,
    },
  });
  const [clientSide, serverSide] = InMemoryTransport.createLinkedPair();
  await server.instance.connect(serverSide);
  client = new Client({ name: "claude-stand-in", version: "0" });
  await client.connect(clientSide);
  const r = (await client.callTool({
    name: "read_file",
    arguments: { file_path: join(dir, opts.file ?? "docs/a.md") },
  })) as { content: { text: string }[]; isError?: boolean };
  return { text: r.content[0]!.text, isError: r.isError === true, decisions, rules, asked, dir };
}

describe("the judge's read lane through Orrery's read tool (#1148)", () => {
  it("allows Orrery's own read of a verified file once, with nobody asked", async () => {
    const judge = fakeJudge();
    const out = await readThroughOrrery({ judge });
    expect(out.asked).toHaveLength(0);
    expect(out).toMatchObject({ text: "     1\thello", isError: false });
    expect(out.decisions).toEqual(["fs:judged"]);
    expect(out.rules[0]).toMatchObject({ basis: "judged", judge: { verdict: "covered", ruleId: "config:0" } });
    expect(judge.mock.calls[0]![0].action).toMatchObject({
      kind: "read",
      title: "Read docs/a.md",
      locations: ["docs/a.md"],
      targetsVerified: true,
    });
  });

  it("asks the person, with the judge's reason, when the judge does not allow it", async () => {
    const judge = fakeJudge({ outcome: "no-match", verdict: "not-covered", reasonCode: "outside-criterion" });
    const out = await readThroughOrrery({ judge, answer: "reject" });
    expect(out.asked).toHaveLength(1);
    expect(out.asked[0]!.judged).toMatchObject({ verdict: "not-covered", reasonCode: "outside-criterion" });
    expect(out.isError).toBe(true);
  });

  it("reads only the very file the judge was shown: one replaced while it decided goes to the person", async () => {
    const judge = fakeJudge();
    const out = await readThroughOrrery({ judge, answer: "reject", swapWhileJudging: true });
    expect(judge).toHaveBeenCalledTimes(1);
    expect(out.asked).toHaveLength(1);
    expect(out.asked[0]!.judged).toMatchObject({ verdict: "changed-since" });
    expect(out.isError).toBe(true);
    expect(out.text).not.toContain("swapped");
  });

  it("does not read a judged file that stopped being eligible after the decision, before the I/O", async () => {
    const outside = await temp("orrery-sdk-judged-read-outside-");
    const linked = await readThroughOrrery({
      judge: fakeJudge(),
      beforeIo: (dir) => link(join(dir, "docs", "a.md"), join(outside, "a.md")),
    });
    expect(linked.decisions[0]).toBe("fs:judged");
    expect(linked.isError).toBe(true);
    expect(linked.text).not.toContain("hello");
    const moved = await readThroughOrrery({
      judge: fakeJudge(),
      beforeIo: async (dir) => {
        await rename(join(dir, "docs", "a.md"), join(dir, "docs", "moved.md"));
        await writeFile(join(dir, "docs", "a.md"), "other\n");
      },
    });
    expect(moved.isError).toBe(true);
    expect(moved.text).not.toContain("other");
  });

  it("does not read a judged file once a typed restriction that covers it appears before the I/O", async () => {
    const out = await readThroughOrrery({
      judge: fakeJudge(),
      beforeIo: (_dir, sidecar) =>
        writeFile(
          sidecar,
          JSON.stringify({ version: 1, agents: { reader: { rules: [{ match: { kind: "read" }, decision: "ask" }] } } }),
        ),
    });
    expect(out.decisions[0]).toBe("fs:judged");
    expect(out.isError).toBe(true);
    expect(out.text).not.toContain("hello");
    const control = await readThroughOrrery({ judge: fakeJudge(), beforeIo: async () => undefined });
    expect(control).toMatchObject({ text: "     1\thello", isError: false });
  });

  it("asks the person, without contacting the judge, when the description would carry a session secret", async () => {
    const judge = fakeJudge();
    const out = await readThroughOrrery({ judge, file: `docs/${DUMMY_SECRET}.md`, answer: "reject" });
    expect(judge).not.toHaveBeenCalled();
    expect(out.asked).toHaveLength(1);
    expect(out.asked[0]!.judged).toMatchObject({ verdict: "outside-envelope" });
  });

  it("judges nothing for Claude on another machine, or without a judge", async () => {
    const judge = fakeJudge();
    const remote = await readThroughOrrery({ judge, answer: "allow", remote: true });
    expect(judge).not.toHaveBeenCalled();
    expect(remote.asked).toHaveLength(1);
    const none = await readThroughOrrery({ answer: "allow" });
    expect(none.asked).toHaveLength(1);
    expect(none).toMatchObject({ text: "     1\thello", isError: false });
  });
});
