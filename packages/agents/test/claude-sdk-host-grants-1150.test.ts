/**
 * Sandbox host grants on the Claude Agent SDK route (#1150): the judge, or else a person, may
 * allow a host for the rest of one Claude Code process; every grant is checked against the policy as it is
 * now, and once one no longer holds, Claude Code is stopped and the session goes on in a new one
 * on the same transcript.
 *
 * `claude` is the stand-in (fixtures/claude-sdk-stand-in.mjs): its `hostask` script asks about a
 * host the way Claude Code's sandbox does (straight to `canUseTool`, no hook), and it keeps each
 * session's prompts so a resume continues them. `bwrap` and `socat` are stubs that only satisfy
 * the sandbox's start check; nothing is sandboxed here. The judge is a fake, and so is the person
 * (`answer`, which declines unless a test says otherwise).
 */
import { chmod, mkdir, mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { realpathSync } from "node:fs";
import { tmpdir } from "node:os";
import { delimiter, join } from "node:path";
import { fileURLToPath } from "node:url";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { OrreryError, type PermissionRule, type SessionConfigOption } from "@orrery/core";
import {
  openClaudeSdkSession,
  type AgentSession,
  type LiveControlScope,
  type LiveSessionControl,
  type LiveSessionControls,
  type LiveSessionDiagnostics,
  type ClaudeSdkSessionOptions,
  type FileCheckpoints,
  type FileEditObservation,
} from "../src/index.js";
import {
  CLAUDE_SANDBOX_HOST_ALLOW,
  CLAUDE_SDK_DENIALS,
  type ClaudeSdkPermissionBridgeOptions,
} from "../src/claude-sdk/permission-bridge.js";
import {
  claudeSdkHostGrantsOn,
  claudeSdkRestartState,
  confirmClaudeSdkStopped,
} from "../src/claude-sdk/host-grants.js";
import type { JudgePermission, PlainRuleJudgeOutcome } from "../src/review-judge/plain-rule.js";

const STAND_IN = fileURLToPath(new URL("./fixtures/claude-sdk-stand-in.mjs", import.meta.url));

let dir: string;
let ws: string;
let bin: string;
let claude: string;
let transcripts: string;
let log: string;
let sidecar: string;
const sessions: AgentSession[] = [];
beforeEach(async () => {
  dir = realpathSync(await mkdtemp(join(tmpdir(), "orrery-claude-sdk-hosts-")));
  ws = join(dir, "ws");
  bin = join(dir, "bin");
  transcripts = join(dir, "transcripts");
  log = join(dir, "stand-in.log");
  sidecar = join(dir, "orrery.permissions.json");
  await Promise.all([ws, bin, transcripts].map((d) => mkdir(d, { recursive: true })));
  for (const tool of ["bwrap", "socat"]) {
    await writeFile(join(bin, tool), "#!/bin/sh\nexit 0\n");
    await chmod(join(bin, tool), 0o755);
  }
  claude = join(dir, "claude");
  await writeFile(claude, `#!/bin/sh\ncd "${ws}"\nexec "${process.execPath}" "${STAND_IN}" "$@"\n`);
  await chmod(claude, 0o755);
});
afterEach(async () => {
  await Promise.all(sessions.splice(0).map((s) => s.close().catch(() => undefined)));
  await rm(dir, { recursive: true, force: true });
});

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

const HOST_RULE = {
  match: { kind: "fetch" },
  network: { hosts: ["pkg.example.com"] },
  judge: { criterion: "May fetch packages from the package registry." },
};
const EMPTY = JSON.stringify({ agents: {} });
const sidecarRules = (...r: unknown[]) => JSON.stringify({ agents: { "claude-sdk": { rules: r } } });
/** The agent's configured rules: the session reads them as they are now, so a test edits them in place. */
let configured: PermissionRule[];
/** The person: the option id they pick, given what they were asked. Declines by default. */
type Answer = NonNullable<ClaudeSdkPermissionBridgeOptions["askPermission"]>;
let answer: Answer;
beforeEach(async () => {
  configured = [HOST_RULE as unknown as PermissionRule];
  answer = async () => "reject";
  await writeFile(sidecar, EMPTY);
});

async function open(extra: Partial<ClaudeSdkSessionOptions> = {}, env: Record<string, string> = {}) {
  const asked: { request: Parameters<Answer>[0]; advice: Parameters<Answer>[2] }[] = [];
  const decisions: string[] = [];
  const session = await openClaudeSdkSession({
    agent: {
      id: "claude-sdk",
      cancelGraceMs: 2_000,
      permissions: { default: "ask", rules: configured },
      claudeCode: { settingSources: [], sandbox: "on" },
    },
    hostId: "local",
    cwd: ws,
    preflight: {
      executable: claude,
      env: {
        PATH: `${bin}${delimiter}${process.env.PATH ?? ""}`,
        STAND_IN_TRANSCRIPTS: transcripts,
        STAND_IN_LOG: log,
        ...env,
      },
    },
    startupTimeoutMs: 10_000,
    exitGraceMs: 2_000,
    protectedPaths: { readOnly: [], noAccess: [join(dir, "orrery")] },
    permissionFiles: [sidecar],
    askPermission: async (request, invocation, advice) => {
      asked.push({ request, advice });
      return answer(request, invocation, advice);
    },
    onPermission: (info) => decisions.push(info.decision),
    ...extra,
  });
  sessions.push(session);
  return { session, asked, decisions };
}

/** The last text Claude said in a turn. */
async function say(session: AgentSession, prompt: string): Promise<string> {
  const texts: string[] = [];
  const off = session.onUpdate((e) => {
    if (e.summary.kind === "agent_message_chunk") texts.push(e.summary.text ?? "");
  });
  try {
    await session.prompt(prompt);
  } finally {
    off();
  }
  return texts.at(-1)!;
}
const hostAsk = async (session: AgentSession, host: string) =>
  JSON.parse(await say(session, `hostask ${JSON.stringify({ host })}`)) as {
    behavior: string;
    message?: string;
    updatedPermissions?: unknown;
  };
const history = async (session: AgentSession) => JSON.parse(await say(session, "history")) as string[];
/** The argv of every Claude Code the stand-in saw start. */
const launches = async () =>
  (await readFile(log, "utf8"))
    .split("\n")
    .filter(Boolean)
    .map((l) => JSON.parse(l) as { argv?: string[] })
    .flatMap((l) => (l.argv ? [l.argv] : []));

describe.skipIf(process.platform !== "linux")("judged sandbox host grants on the Claude SDK route (#1150)", () => {
  it("lets the judge allow an unlisted host for the Claude session, and never asks a person", async () => {
    const network = fakeJudge();
    const { session, asked, decisions } = await open({ judgePermission: fakeJudge(), judgeKinds: { network } });
    const answer = await hostAsk(session, "PKG.example.com");
    expect(answer).toMatchObject({ behavior: "allow" });
    // Claude Code keeps the host on its own; Orrery never writes a rule for it.
    expect(answer).not.toHaveProperty("updatedPermissions");
    expect(network).toHaveBeenCalledTimes(1);
    expect(network.mock.calls[0]![0].action).toMatchObject({
      kind: "fetch",
      network: { host: "pkg.example.com" },
    });
    expect(decisions).toEqual(["judged:host-session"]);
    expect(asked).toEqual([]);
    // The grant holds while the policy does: the next prompt runs in the same Claude Code.
    expect(await say(session, "hello")).toBe("you said: hello");
    expect(await launches()).toHaveLength(1);
  });

  it("asks a person about a host no judged rule allows, with the judge's view when it gave one", async () => {
    const network = fakeJudge();
    const judged = await open({ judgePermission: fakeJudge(), judgeKinds: { network } });
    expect(await hostAsk(judged.session, "other.example.com")).toMatchObject({
      behavior: "deny",
      message: CLAUDE_SDK_DENIALS.declined,
    });
    expect(network).not.toHaveBeenCalled();
    expect(judged.asked).toHaveLength(1);
    expect(judged.asked[0]!.advice).toBeUndefined();

    const notCovered = fakeJudge({ outcome: "no-match", verdict: "not-covered", reasonCode: "outside-criterion" });
    const refused = await open({ judgePermission: fakeJudge(), judgeKinds: { network: notCovered } });
    expect(await hostAsk(refused.session, "pkg.example.com")).toMatchObject({ behavior: "deny" });
    expect(notCovered).toHaveBeenCalledTimes(1);
    expect(refused.asked).toHaveLength(1);
    expect(refused.asked[0]!.advice).toMatchObject({ verdict: "not-covered" });
    expect(refused.decisions).toEqual(["judged:advisory", "ask:reject_once"]);

    // No network judge: the person is the only one to ask.
    const none = await open();
    expect(await hostAsk(none.session, "pkg.example.com")).toMatchObject({ behavior: "deny" });
    expect(none.asked).toHaveLength(1);
  });

  it("puts the host to a person on a card that says the yes lasts for the Claude session", async () => {
    answer = async () => "allow-session";
    const { session, asked, decisions } = await open();
    const reply = await hostAsk(session, "Other.example.com");
    expect(reply).toMatchObject({ behavior: "allow" });
    expect(reply).not.toHaveProperty("updatedPermissions");
    const { request } = asked[0]!;
    expect(request.toolCall.title).toBe(
      "Let sandboxed commands reach other.example.com for the rest of this Claude session",
    );
    expect(request.options).toEqual([
      { optionId: "allow-session", name: CLAUDE_SANDBOX_HOST_ALLOW, kind: "allow_once" },
      { optionId: "reject", name: "Reject", kind: "reject_once" },
    ]);
    expect(CLAUDE_SANDBOX_HOST_ALLOW).toBe("Allow for this Claude session");
    expect(decisions).toEqual(["ask:host-session"]);
    // The grant holds while the policy still asks: the next prompt runs in the same Claude Code.
    expect(await say(session, "hello")).toBe("you said: hello");
    expect(await launches()).toHaveLength(1);
  });

  it("restarts Claude Code when a typed deny later names a host a person allowed", async () => {
    answer = async () => "allow-session";
    const { session, asked } = await open();
    const { acpSessionId } = session;
    expect((await hostAsk(session, "other.example.com")).behavior).toBe("allow");
    await writeFile(sidecar, sidecarRules({ match: { kind: "fetch" }, decision: "deny" }));
    expect(await history(session)).toEqual(expect.arrayContaining(["history"]));
    const argv = await launches();
    expect(argv).toHaveLength(2);
    expect(argv[1]).toContain(`--resume=${acpSessionId}`);
    // The new Claude Code holds nothing, and the deny refuses the host before anyone is asked.
    expect(await hostAsk(session, "other.example.com")).toMatchObject({
      behavior: "deny",
      message: CLAUDE_SDK_DENIALS.sandboxNetwork,
    });
    expect(asked).toHaveLength(1);
  });

  it("refuses a host with the person's note, with nobody to ask, or when the policy changed meanwhile", async () => {
    answer = async (_request, invocation) => {
      invocation?.onAnswerNote?.("not that one");
      return "reject";
    };
    const declined = await open();
    expect(await hostAsk(declined.session, "other.example.com")).toMatchObject({
      behavior: "deny",
      message: `${CLAUDE_SDK_DENIALS.declined} Their note: not that one`,
    });

    const nobody = await open({ askPermission: undefined });
    expect(await hostAsk(nobody.session, "other.example.com")).toMatchObject({
      behavior: "deny",
      message: CLAUDE_SDK_DENIALS.sandboxNetwork,
    });
    // With neither a judge nor a person, host asks are not even on.
    expect(nobody.decisions).toEqual(["deny:sandbox-network"]);
    const judgeOnly = await open({
      askPermission: undefined,
      judgePermission: fakeJudge(),
      judgeKinds: { network: fakeJudge({ outcome: "no-match", verdict: "not-covered" }) },
    });
    expect(await hostAsk(judgeOnly.session, "pkg.example.com")).toMatchObject({
      behavior: "deny",
      message: CLAUDE_SDK_DENIALS.sandboxNetwork,
    });
    expect(judgeOnly.decisions).toEqual(["judged:advisory", "ask:no-answerer"]);

    // A deny written while the card was open: the yes no longer holds.
    answer = async () => {
      await writeFile(sidecar, sidecarRules({ match: { kind: "fetch" }, decision: "deny" }));
      return "allow-session";
    };
    const changed = await open();
    expect(await hostAsk(changed.session, "other.example.com")).toMatchObject({
      behavior: "deny",
      message: CLAUDE_SDK_DENIALS.changed,
    });
    expect(changed.decisions).toEqual(["ask:host-session:changed-since"]);
  });

  it("offers no host grant in a session with role subagents, whoever would answer (#1141)", async () => {
    // A grant is the whole Claude Code process's, and a role held to stricter rules would share it.
    answer = async () => "allow-session";
    const network = fakeJudge();
    const reviewer = {
      role: "reviewer",
      agentId: "review-agent",
      permissions: { default: "deny" as const, rules: [] },
      description: "Reviews a change",
      prompt: "You review changes.",
    };
    const roles = await open({ subagents: [reviewer], judgePermission: fakeJudge(), judgeKinds: { network } });
    expect(await hostAsk(roles.session, "pkg.example.com")).toMatchObject({
      behavior: "deny",
      message: CLAUDE_SDK_DENIALS.sandboxNetwork,
    });
    expect(await hostAsk(roles.session, "other.example.com")).toMatchObject({ behavior: "deny" });
    expect(network).not.toHaveBeenCalled();
    expect(roles.asked).toEqual([]);
    expect(roles.decisions).toEqual(["deny:sandbox-network", "deny:sandbox-network"]);

    // The same session without roles: the judge grants the covered host, the person the other.
    const plain = await open({ judgePermission: fakeJudge(), judgeKinds: { network } });
    expect((await hostAsk(plain.session, "pkg.example.com")).behavior).toBe("allow");
    expect((await hostAsk(plain.session, "other.example.com")).behavior).toBe("allow");
    expect(plain.decisions).toEqual(["judged:host-session", "ask:host-session"]);
  });

  it("is on only with the sandbox, a local Claude Code, no role subagents, and a network judge or a person to ask", () => {
    const agent = (sandbox: "on" | "off") => ({ id: "c", claudeCode: { settingSources: [], sandbox } });
    const judge = fakeJudge();
    const on = { agent: agent("on"), judgePermission: judge, judgeKinds: { network: judge } };
    expect(claudeSdkHostGrantsOn(on as never)).toBe(true);
    expect(claudeSdkHostGrantsOn({ ...on, agent: agent("off") } as never)).toBe(false);
    expect(claudeSdkHostGrantsOn({ ...on, judgeKinds: {} } as never)).toBe(false);
    expect(claudeSdkHostGrantsOn({ ...on, judgePermission: undefined } as never)).toBe(false);
    expect(claudeSdkHostGrantsOn({ ...on, remote: {} } as never)).toBe(false);
    const person = { agent: agent("on"), askPermission: async () => undefined };
    expect(claudeSdkHostGrantsOn(person as never)).toBe(true);
    expect(claudeSdkHostGrantsOn({ ...person, agent: agent("off") } as never)).toBe(false);
    expect(claudeSdkHostGrantsOn({ ...person, remote: {} } as never)).toBe(false);
    expect(claudeSdkHostGrantsOn({ ...person, subagents: [{ role: "r" }] } as never)).toBe(false);
    expect(claudeSdkHostGrantsOn({ ...on, subagents: [{ role: "r" }] } as never)).toBe(false);
    expect(claudeSdkHostGrantsOn({ ...on, subagents: [] } as never)).toBe(true);
  });

  for (const [why, change] of [
    ["the rule is taken away", () => void configured.splice(0)],
    [
      "its criterion changes",
      () => void (configured[0] = { ...HOST_RULE, judge: { criterion: "Only the mirror." } } as never),
    ],
    [
      "a typed ask rule now names the host",
      () => writeFile(sidecar, sidecarRules({ match: { kind: "fetch" }, decision: "ask" })),
    ],
    ["the sidecar cannot be read", () => writeFile(sidecar, "{ not json")],
  ] as const) {
    it(`restarts Claude Code on its transcript when ${why}, and the prompt goes to the new one`, async () => {
      const network = fakeJudge();
      const { session, asked } = await open({ judgePermission: fakeJudge(), judgeKinds: { network } });
      const { id, acpSessionId } = session;
      await say(session, "hello before");
      expect((await hostAsk(session, "pkg.example.com")).behavior).toBe("allow");
      await change();

      // The check before this prompt finds the grant gone: the prompt was never sent to the old
      // Claude Code, so the new one, resumed on the transcript, answers it.
      const seen = await history(session);
      expect(seen).toEqual(expect.arrayContaining(["hello before", "history"]));
      expect(session.id).toBe(id);
      expect(session.acpSessionId).toBe(acpSessionId);
      const argv = await launches();
      expect(argv).toHaveLength(2);
      expect(argv[1]).toContain(`--resume=${acpSessionId}`);
      // The new Claude Code holds no grant: its ask is decided afresh, by the policy as it is now.
      if (why === "the rule is taken away" || why === "a typed ask rule now names the host") {
        expect((await hostAsk(session, "pkg.example.com")).behavior).toBe("deny");
        expect(network).toHaveBeenCalledTimes(1);
      }
      if (why === "its criterion changes") {
        expect((await hostAsk(session, "pkg.example.com")).behavior).toBe("allow");
        expect(network).toHaveBeenCalledTimes(2);
      }
      // Only a host the judge no longer allows reaches the person, who declines it here.
      expect(asked).toHaveLength(why === "its criterion changes" || why === "the sidecar cannot be read" ? 0 : 1);
    });
  }

  it("stops a running turn whose grant stops holding, and the session goes on", async () => {
    const { session } = await open({ judgePermission: fakeJudge(), judgeKinds: { network: fakeJudge() } });
    const ids = new Set<string>();
    let granted = false;
    session.onUpdate((e) => {
      ids.add(e.sessionId);
      if (e.summary.kind === "agent_message_chunk" && e.summary.text?.includes('"allow"')) granted = true;
    });
    const turn = session.prompt(`hostask ${JSON.stringify({ host: "pkg.example.com", hold: true })}`);
    // The turn holds the host (a command still using it) when the rule is taken away.
    await vi.waitFor(() => expect(granted).toBe(true), { timeout: 5_000 });
    configured.splice(0);
    const error = (await turn.then(
      () => undefined,
      (e: unknown) => e,
    )) as OrreryError;
    expect(error).toBeInstanceOf(OrreryError);
    expect(error.details).toMatchObject({ hostGrantRevoked: true });
    expect(await say(session, "hello again")).toBe("you said: hello again");
    expect(await launches()).toHaveLength(2);
    // Every update, from either Claude Code, carries the one session id.
    expect([...ids]).toEqual([session.id]);
  }, 20_000);

  it("starts the new Claude Code only after the old one's commands are gone too", async () => {
    // The stand-in starts a long `sleep` in its process group, as a command would. Unlike a
    // normal close (#1951), a revoked grant takes the whole group.
    const { session } = await open(
      { judgePermission: fakeJudge(), judgeKinds: { network: fakeJudge() } },
      { STAND_IN_DESCENDANT: "1" },
    );
    expect((await hostAsk(session, "pkg.example.com")).behavior).toBe("allow");
    configured.splice(0);
    await say(session, "hello");
    const descendants = (await readFile(log, "utf8"))
      .split("\n")
      .filter(Boolean)
      .map((l) => JSON.parse(l) as { descendant?: number })
      .flatMap((l) => (l.descendant ? [l.descendant] : []));
    expect(descendants).toHaveLength(2);
    expect(() => process.kill(descendants[0]!, 0)).toThrow(expect.objectContaining({ code: "ESRCH" }));
  });

  it("puts the session's model and effort back on the restarted Claude Code", async () => {
    const { session } = await open({ judgePermission: fakeJudge(), judgeKinds: { network: fakeJudge() } });
    await session.setConfigOption("model", "sonnet");
    await session.setConfigOption("effort", "high");
    expect((await hostAsk(session, "pkg.example.com")).behavior).toBe("allow");
    configured.splice(0);
    const state = JSON.parse(await say(session, "config")) as { model: string; effort: string };
    expect(await launches()).toHaveLength(2);
    expect(state).toMatchObject({ model: "sonnet", effort: "high" });
    expect(session.configOptions.map((o) => o.currentValue)).toEqual(["sonnet", "high"]);
  });

  it("offers live controls through the restart, and a step's mode outlives it until its put-back (#1144)", async () => {
    const { session } = await open({ judgePermission: fakeJudge(), judgeKinds: { network: fakeJudge() } });
    const live = session.liveControls!;
    expect(live.kinds).toContain("permission-mode");
    const checkpoint = live.checkpoint!();
    await live.apply({ kind: "permission-mode", mode: "plan" });
    expect((await hostAsk(session, "pkg.example.com")).behavior).toBe("allow");
    configured.splice(0);
    // The restarted Claude Code runs in the step's mode, not the default a new one starts in.
    expect((JSON.parse(await say(session, "live")) as { mode: string }).mode).toBe("plan");
    expect(await launches()).toHaveLength(2);
    expect((await live.diagnostics()).permissionMode).toBe("plan");
    const restored = await checkpoint.restore();
    expect(restored.map((r) => r.kind)).toEqual(["permission-mode"]);
    expect((JSON.parse(await say(session, "live")) as { mode: string }).mode).toBe("default");
  });

  it("ends the session when the restarted Claude Code cannot take the model back", async () => {
    // Only a resumed Claude Code refuses model and effort changes.
    await writeFile(
      claude,
      `#!/bin/sh\ncd "${ws}"\ncase "$*" in *--resume*) export STAND_IN_REFUSE_CONFIG=1;; esac\n` +
        `exec "${process.execPath}" "${STAND_IN}" "$@"\n`,
    );
    const { session } = await open({ judgePermission: fakeJudge(), judgeKinds: { network: fakeJudge() } });
    await session.setConfigOption("model", "sonnet");
    expect((await hostAsk(session, "pkg.example.com")).behavior).toBe("allow");
    configured.splice(0);
    await expect(session.prompt("hello")).rejects.toMatchObject({ details: { hostGrantRestart: "failed" } });
    await session.closed;
    await expect(session.prompt("hello")).rejects.toMatchObject({ details: { hostGrantRestart: "failed" } });
  });

  it("ends the session when Claude Code cannot be started again on its transcript", async () => {
    const { session } = await open({ judgePermission: fakeJudge(), judgeKinds: { network: fakeJudge() } });
    expect((await hostAsk(session, "pkg.example.com")).behavior).toBe("allow");
    await rm(join(transcripts, session.acpSessionId));
    configured.splice(0);
    await expect(session.prompt("hello")).rejects.toMatchObject({ details: { hostGrantRestart: "failed" } });
    await session.closed;
  });

  it("closes once, with the Claude Code it is running", async () => {
    const { session } = await open({ judgePermission: fakeJudge(), judgeKinds: { network: fakeJudge() } });
    expect((await hostAsk(session, "pkg.example.com")).behavior).toBe("allow");
    configured.splice(0);
    await say(session, "hello");
    await session.close();
    await session.closed;
    // Both Claude Codes were real processes here: both confirmed gone.
    await session.terminated;
    await expect(session.prompt("hello")).rejects.toThrow(/ended/);
  });
});

/** An inert session: it runs nothing, and says what it was asked. */
function inertSession(over: { options?: SessionConfigOption[]; id?: string } = {}) {
  let end: () => void = () => undefined;
  const closed = new Promise<void>((r) => (end = r));
  // The process's exit, controlled apart from the connection's closure.
  let exit: () => void = () => undefined;
  let exitUnseen: (e: Error) => void = () => undefined;
  const terminated = new Promise<void>((resolve, reject) => ((exit = resolve), (exitUnseen = reject)));
  terminated.catch(() => undefined);
  const options = over.options ?? [];
  const prompt = vi.fn(async () => ({ stopReason: "end_turn" }) as never);
  const close = vi.fn(async () => end());
  const session: AgentSession = {
    id: over.id ?? "sess_inert",
    agentId: "claude-sdk",
    hostId: "local",
    cwd: "/w",
    acpSessionId: "acp-1",
    closed,
    terminated,
    get configOptions() {
      return options;
    },
    prompt,
    onUpdate: () => () => undefined,
    setConfigOption: vi.fn(async () => options),
    cancel: async () => undefined,
    close,
  };
  return { session, end, prompt, close, exit, exitUnseen };
}
/** Whether a promise has settled yet, and how. */
const state = async (p: Promise<unknown>) => {
  let seen = "pending";
  p.then(
    () => (seen = "resolved"),
    () => (seen = "rejected"),
  );
  await new Promise((r) => setTimeout(r, 10));
  return seen;
};
const option = (id: string, currentValue: string) =>
  ({ id, name: id, type: "select", currentValue, options: [] }) as unknown as SessionConfigOption;

describe("the restart after a revoked host grant, with inert sessions (#1150)", () => {
  it("starts no new Claude Code while the old one's stop is not confirmed, and ends the session", async () => {
    const restart = claudeSdkRestartState(false);
    const first = inertSession();
    const reopen = vi.fn(async () => inertSession().session);
    const session = restart.wrap(first.session, reopen);
    restart.hooks.onHostGrantRevoked!(Promise.resolve(false));
    first.end();
    await expect(session.prompt("hello")).rejects.toMatchObject({ details: { hostGrantRestart: "failed" } });
    await expect(session.prompt("again")).rejects.toMatchObject({ details: { hostGrantRestart: "failed" } });
    expect(reopen).not.toHaveBeenCalled();
    await session.closed;
  });

  it("treats a stop that could not be checked as unconfirmed", async () => {
    const restart = claudeSdkRestartState(false);
    const reopen = vi.fn(async () => inertSession().session);
    const session = restart.wrap(inertSession().session, reopen);
    restart.hooks.onHostGrantRevoked!(Promise.reject(new Error("probe failed")));
    await expect(session.prompt("hello")).rejects.toMatchObject({ details: { hostGrantRestart: "failed" } });
    expect(reopen).not.toHaveBeenCalled();
  });

  it("ends the session when the new Claude Code does not offer an option the old one had", async () => {
    const restart = claudeSdkRestartState(false);
    const first = inertSession({ options: [option("model", "sonnet"), option("effort", "high")] });
    const next = inertSession({ options: [option("model", "sonnet")] });
    const session = restart.wrap(first.session, async () => next.session);
    restart.hooks.onHostGrantRevoked!(Promise.resolve(true));
    first.end();
    await expect(session.prompt("hello")).rejects.toMatchObject({ details: { hostGrantRestart: "failed" } });
    expect(next.close).toHaveBeenCalled();
    expect(next.prompt).not.toHaveBeenCalled();
  });

  it("restarts once the stop is confirmed and every option is back", async () => {
    const restart = claudeSdkRestartState(false);
    const first = inertSession({ options: [option("model", "sonnet")] });
    const next = inertSession({ options: [option("model", "sonnet")] });
    const session = restart.wrap(first.session, async () => next.session);
    restart.hooks.onHostGrantRevoked!(Promise.resolve(true));
    first.end();
    await session.prompt("hello");
    expect(next.prompt).toHaveBeenCalledWith("hello", undefined);
    expect(first.prompt).not.toHaveBeenCalled();
    // What the session reports of its history and subagents comes from the Claude Code running now.
    Object.assign(next.session, { forkPoint: "m-2", subagentTasks: [{ taskId: "t1" }] });
    expect(session.forkPoint).toBe("m-2");
    expect(session.subagentTasks).toEqual([{ taskId: "t1" }]);
  });
});

describe("termination is not closure across restarts (#1150)", () => {
  it("never reports the session terminated when a revoked grant's stop is unconfirmed", async () => {
    const restart = claudeSdkRestartState(false);
    const first = inertSession();
    const session = restart.wrap(first.session, async () => inertSession().session);
    restart.hooks.onHostGrantRevoked!(Promise.resolve(false));
    first.end();
    first.exit(); // the process's own exit is seen, but its commands are not confirmed gone
    await expect(session.prompt("hello")).rejects.toMatchObject({ details: { hostGrantRestart: "failed" } });
    await session.closed;
    await expect(session.terminated).rejects.toMatchObject({ details: { hostGrantRestart: "unconfirmed" } });
  });

  it("keeps the same rule for a revoked session closed with no prompt since", async () => {
    for (const confirmed of [false, true]) {
      const restart = claudeSdkRestartState(false);
      const first = inertSession();
      const session = restart.wrap(first.session, async () => inertSession().session);
      restart.hooks.onHostGrantRevoked!(Promise.resolve(confirmed));
      await session.close();
      await session.closed;
      expect(await state(session.terminated!)).toBe(confirmed ? "pending" : "rejected");
      first.exit();
      expect(await state(session.terminated!)).toBe(confirmed ? "resolved" : "rejected");
    }
  });

  it("keeps the slot when a failed replacement's cleanup is not confirmed", async () => {
    const restart = claudeSdkRestartState(false);
    const first = inertSession({ options: [option("model", "sonnet")] });
    const next = inertSession();
    const session = restart.wrap(first.session, async () => next.session);
    restart.hooks.onHostGrantRevoked!(Promise.resolve(true));
    first.end();
    first.exit();
    await expect(session.prompt("hello")).rejects.toMatchObject({ details: { hostGrantRestart: "failed" } });
    await session.closed;
    expect(await state(session.terminated!)).toBe("pending");
    next.exitUnseen(new Error("exit not observed"));
    expect(await state(session.terminated!)).toBe("rejected");
  });

  it("reports terminated only once every Claude Code it started is confirmed gone", async () => {
    const restart = claudeSdkRestartState(false);
    const first = inertSession();
    const next = inertSession();
    const session = restart.wrap(first.session, async () => next.session);
    restart.hooks.onHostGrantRevoked!(Promise.resolve(true));
    first.end();
    await session.prompt("hello");
    await session.close();
    await session.closed;
    expect(await state(session.terminated!)).toBe("pending");
    next.exit();
    expect(await state(session.terminated!)).toBe("pending");
    first.exit();
    expect(await state(session.terminated!)).toBe("resolved");
  });
});

describe("file checkpoints across a restart (#1139, #1150)", () => {
  it("winds back through the Claude Code running now, and edits reach the same listeners", async () => {
    const checkpoints = () => {
      let hear: ((o: FileEditObservation) => Promise<void> | void) | undefined;
      const rewind = vi.fn(async () => ({ rewound: true }) as never);
      const fc: FileCheckpoints = {
        sessionId: "acp-1",
        observe: (l) => ((hear = l), () => (hear = undefined)),
        preview: async () => ({ canRewind: true, files: [] }),
        rewind,
      };
      return { fc, rewind, edit: (o: FileEditObservation) => hear?.(o) };
    };
    const a = checkpoints();
    const b = checkpoints();
    const first = inertSession();
    const next = inertSession();
    const restart = claudeSdkRestartState(false);
    const session = restart.wrap(Object.assign(first.session, { fileCheckpoints: a.fc }), async () =>
      Object.assign(next.session, { fileCheckpoints: b.fc }),
    );
    const heard: unknown[] = [];
    session.fileCheckpoints!.observe((o) => void heard.push(o));
    await a.edit({ path: "a" } as never);
    restart.hooks.onHostGrantRevoked!(Promise.resolve(true));
    first.end();
    await session.fileCheckpoints!.rewind("cp");
    expect(b.rewind).toHaveBeenCalledWith("cp");
    expect(a.rewind).not.toHaveBeenCalled();
    await a.edit({ path: "stale" } as never);
    await b.edit({ path: "b" } as never);
    expect(heard).toEqual([{ path: "a" }, { path: "b" }]);
  });
});

describe("confirming a stopped Claude Code (#1150)", () => {
  const exited = Promise.resolve();
  it("confirms only an observed exit and nothing left of what it started", async () => {
    const kill = vi.fn();
    const probe = vi.fn<() => "alive" | "gone" | "unknown">().mockReturnValueOnce("alive").mockReturnValue("gone");
    expect(await confirmClaudeSdkStopped({ pid: 42, exited, kill, probe, pollMs: 1 })).toBe(true);
    // Something left was killed again before it was found gone.
    expect(kill).toHaveBeenCalledTimes(1);
  });

  it("does not confirm something that stays, one it may not probe, an exit never seen, or no pid", async () => {
    const kill = vi.fn();
    const base = { pid: 42, exited, kill, timeoutMs: 50, pollMs: 1 };
    expect(await confirmClaudeSdkStopped({ ...base, probe: () => "alive" })).toBe(false);
    expect(await confirmClaudeSdkStopped({ ...base, probe: () => "unknown" })).toBe(false);
    const gone = vi.fn<() => "alive" | "gone" | "unknown">(() => "gone");
    expect(await confirmClaudeSdkStopped({ ...base, exited: new Promise(() => undefined), probe: gone })).toBe(false);
    expect(await confirmClaudeSdkStopped({ ...base, exited: Promise.reject(new Error("x")), probe: gone })).toBe(false);
    expect(gone).not.toHaveBeenCalled();
    expect(await confirmClaudeSdkStopped({ ...base, pid: undefined, probe: gone })).toBe(false);
  });
});

/** Inert live controls: a model, a permission mode and servers turned off, and a checkpoint of them. */
function inertLive(over: { refuseMode?: boolean } = {}) {
  const settings = { model: "sonnet", mode: "default", off: new Set<string>() };
  const applied: LiveSessionControl[] = [];
  const controls: LiveSessionControls = {
    kinds: ["model", "permission-mode", "mcp-enabled"],
    diagnostics: vi.fn(async (): Promise<LiveSessionDiagnostics> => ({
      model: settings.model,
      permissionMode: settings.mode,
      permissionModes: ["default", "plan"],
      turnRunning: false,
      models: [],
      commands: [],
      mcpServers: [],
      tasks: [],
      unavailable: [],
    })),
    apply: vi.fn(async (control: LiveSessionControl, scope?: LiveControlScope) => {
      if (scope && !scope.held()) throw new OrreryError("RUN_STATE", "let go");
      applied.push(control);
      if (control.kind === "permission-mode") {
        if (over.refuseMode) throw new OrreryError("AGENT_PROTOCOL", "refused");
        settings.mode = control.mode;
      } else if (control.kind === "mcp-enabled") {
        if (control.enabled) settings.off.delete(control.server);
        else settings.off.add(control.server);
      } else if (control.kind === "model") settings.model = control.model;
      return { record: `${control.kind} applied` };
    }),
    checkpoint: () => {
      const saved = { ...settings, off: new Set(settings.off) };
      return {
        restore: () => {
          const out = settings.mode !== saved.mode ? [{ kind: "permission-mode" as const, record: "mode back" }] : [];
          Object.assign(settings, { ...saved, off: new Set(saved.off) });
          return out;
        },
      };
    },
  };
  return { controls, settings, applied };
}

describe("live controls across a restart, with inert sessions (#1144, #1150)", () => {
  it("are offered by the wrapped session and reach the Claude Code running now", async () => {
    const restart = claudeSdkRestartState(false);
    const firstLive = inertLive();
    const first = inertSession({ options: [option("model", "sonnet")] });
    Object.assign(first.session, { liveControls: firstLive.controls });
    const session = restart.wrap(first.session, async () => inertSession().session);
    expect(session.liveControls?.kinds).toEqual(["model", "permission-mode", "mcp-enabled"]);
    await session.liveControls!.apply({ kind: "permission-mode", mode: "plan" });
    expect(firstLive.settings.mode).toBe("plan");
    // A step that let go starts nothing and changes nothing.
    await expect(
      session.liveControls!.apply({ kind: "permission-mode", mode: "default" }, { held: () => false }),
    ).rejects.toMatchObject({ code: "RUN_STATE" });
    expect(firstLive.settings.mode).toBe("plan");
  });

  it("takes the step's mode and servers to the new Claude Code, reads nothing while it is stopped, and puts them back on it", async () => {
    const restart = claudeSdkRestartState(false);
    const firstLive = inertLive();
    const nextLive = inertLive();
    const first = inertSession({ options: [option("model", "sonnet")] });
    const nextOptions = [option("model", "sonnet")];
    const next = inertSession({ options: nextOptions });
    Object.assign(first.session, { liveControls: firstLive.controls });
    Object.assign(next.session, { liveControls: nextLive.controls });
    (next.session.setConfigOption as ReturnType<typeof vi.fn>).mockImplementation(async (id: string, value: string) => {
      const o = nextOptions.find((x) => x.id === id)!;
      (o as { currentValue: string }).currentValue = value;
      return nextOptions;
    });
    const reopen = vi.fn(async () => next.session);
    const session = restart.wrap(first.session, reopen);
    const live = session.liveControls!;
    const checkpoint = live.checkpoint!();
    await live.apply({ kind: "permission-mode", mode: "plan" });
    await live.apply({ kind: "mcp-enabled", server: "tools", enabled: false });
    restart.hooks.onHostGrantRevoked!(Promise.resolve(true));
    first.end();
    // A read while no Claude Code runs starts none.
    await expect(live.diagnostics()).rejects.toMatchObject({ code: "RUN_STATE" });
    expect(reopen).not.toHaveBeenCalled();
    await session.prompt("hello");
    expect(nextLive.settings).toMatchObject({ mode: "plan", off: new Set(["tools"]) });
    expect((await live.diagnostics()).permissionMode).toBe("plan");
    // The step's put-back, with another Claude Code under it, sets the step's settings on that one.
    (nextOptions[0] as { currentValue: string }).currentValue = "opus";
    const restored = await checkpoint.restore();
    expect(restored.map((r) => r.kind)).toEqual(["model", "permission-mode", "mcp-enabled"]);
    expect(restored[0]!.record).toBe("model put back to sonnet (was opus) as its step ended");
    expect(nextLive.settings).toMatchObject({ mode: "default", off: new Set() });
    expect(nextOptions[0]!.currentValue).toBe("sonnet");
  });

  it("starts no Claude Code to put a step's settings back after a revoked grant; the next one starts with them", async () => {
    const restart = claudeSdkRestartState(false);
    const firstOptions = [option("model", "sonnet")];
    const first = inertSession({ options: firstOptions });
    Object.assign(first.session, { liveControls: inertLive().controls });
    (first.session.setConfigOption as ReturnType<typeof vi.fn>).mockImplementation(
      async (id: string, value: string) => {
        (firstOptions.find((x) => x.id === id) as { currentValue: string }).currentValue = value;
        return firstOptions;
      },
    );
    const nextOptions = [option("model", "opus")];
    const next = inertSession({ options: nextOptions });
    const nextLive = inertLive();
    Object.assign(next.session, { liveControls: nextLive.controls });
    (next.session.setConfigOption as ReturnType<typeof vi.fn>).mockImplementation(async (id: string, value: string) => {
      (nextOptions.find((x) => x.id === id) as { currentValue: string }).currentValue = value;
      return nextOptions;
    });
    const reopen = vi.fn(async () => next.session);
    const session = restart.wrap(first.session, reopen);
    const live = session.liveControls!;
    const checkpoint = live.checkpoint!();
    await session.setConfigOption("model", "opus");
    await live.apply({ kind: "permission-mode", mode: "plan" });
    restart.hooks.onHostGrantRevoked!(Promise.resolve(true));
    first.end();
    // The step lets go with no Claude Code running: its put-back starts none.
    const restored = await checkpoint.restore();
    expect(reopen).not.toHaveBeenCalled();
    expect(restored.map((r) => r.kind)).toEqual(["model", "permission-mode"]);
    expect(restored[0]!.record).toBe(
      "model put back to sonnet (was opus) as its step ended; the next Claude Code starts with it",
    );
    // The next prompt starts one, with the settings the step started with.
    await session.prompt("hello");
    expect(reopen).toHaveBeenCalledTimes(1);
    expect(nextOptions[0]!.currentValue).toBe("sonnet");
    expect(nextLive.applied).toEqual([]);
    expect(nextLive.settings.mode).toBe("default");
  });

  it("keeps a pending put-back when another step holds and lets go without a prompt", async () => {
    const restart = claudeSdkRestartState(false);
    const firstOptions = [option("model", "sonnet"), option("effort", "medium")];
    const first = inertSession({ options: firstOptions });
    Object.assign(first.session, { liveControls: inertLive().controls });
    (first.session.setConfigOption as ReturnType<typeof vi.fn>).mockImplementation(
      async (id: string, value: string) => {
        (firstOptions.find((x) => x.id === id) as { currentValue: string }).currentValue = value;
        return firstOptions;
      },
    );
    const nextOptions = [option("model", "opus"), option("effort", "high")];
    const next = inertSession({ options: nextOptions });
    Object.assign(next.session, { liveControls: inertLive().controls });
    (next.session.setConfigOption as ReturnType<typeof vi.fn>).mockImplementation(async (id: string, value: string) => {
      (nextOptions.find((x) => x.id === id) as { currentValue: string }).currentValue = value;
      return nextOptions;
    });
    const reopen = vi.fn(async () => next.session);
    const session = restart.wrap(first.session, reopen);
    const live = session.liveControls!;
    // Step one changes model and effort, then the grant is revoked and the process stops.
    const one = live.checkpoint!();
    await session.setConfigOption("model", "opus");
    await session.setConfigOption("effort", "high");
    restart.hooks.onHostGrantRevoked!(Promise.resolve(true));
    first.end();
    await one.restore();
    // Step two holds and lets go with no prompt: nothing changed, nothing to put back.
    const two = live.checkpoint!();
    expect(await two.restore()).toEqual([]);
    expect(reopen).not.toHaveBeenCalled();
    // The next prompt still starts with step one's baseline, not the stopped process's settings.
    await session.prompt("hello");
    expect(reopen).toHaveBeenCalledTimes(1);
    expect(nextOptions.map((o) => o.currentValue)).toEqual(["sonnet", "medium"]);
  });

  it("ends the session when the new Claude Code does not take the step's mode back", async () => {
    const restart = claudeSdkRestartState(false);
    const first = inertSession();
    Object.assign(first.session, { liveControls: inertLive().controls });
    const next = inertSession();
    Object.assign(next.session, { liveControls: inertLive({ refuseMode: true }).controls });
    const session = restart.wrap(first.session, async () => next.session);
    await session.liveControls!.apply({ kind: "permission-mode", mode: "plan" });
    restart.hooks.onHostGrantRevoked!(Promise.resolve(true));
    first.end();
    await expect(session.prompt("hello")).rejects.toMatchObject({ details: { hostGrantRestart: "failed" } });
    expect(next.close).toHaveBeenCalled();
    expect(next.prompt).not.toHaveBeenCalled();
  });

  it("uses the same Claude Code's own checkpoint when no restart came between", async () => {
    const restart = claudeSdkRestartState(false);
    const firstLive = inertLive();
    const first = inertSession();
    Object.assign(first.session, { liveControls: firstLive.controls });
    const session = restart.wrap(first.session, async () => inertSession().session);
    const checkpoint = session.liveControls!.checkpoint!();
    await session.liveControls!.apply({ kind: "permission-mode", mode: "plan" });
    expect(await checkpoint.restore()).toEqual([{ kind: "permission-mode", record: "mode back" }]);
    expect(firstLive.settings.mode).toBe("default");
  });
});
