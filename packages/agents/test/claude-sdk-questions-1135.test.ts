/**
 * Claude's `AskUserQuestion` on a Claude Agent SDK session (#1135): the hook sends it to Claude's
 * ask without reading the policy, `canUseTool` puts the same form the ACP route shows (#1133) to
 * a person, and their answer runs the tool with it filled in, for this call only. No answer, no
 * answerer, a form Orrery cannot show or a cancelled turn denies it.
 *
 * `claude` is the stand-in (fixtures/claude-sdk-stand-in.mjs): its `call` script makes the tool
 * use as Claude Code does (hook, then its ask) and reports the answer. No account or model.
 */
import { chmod, mkdir, mkdtemp, rm, writeFile } from "node:fs/promises";
import { realpathSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import type * as acp from "@agentclientprotocol/sdk";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import type { ElicitationAnswer, ElicitationForm } from "@orrery/core";
import {
  CLAUDE_PLAN_REVIEW_LIMIT,
  CLAUDE_SDK_DENIALS,
  answeredAskUserQuestion,
  askUserQuestionForm,
  openClaudeSdkSession,
  type AgentSession,
  type ClaudeSdkSessionOptions,
  type PermissionInvocation,
  type SessionUpdateEvent,
} from "../src/index.js";

const STAND_IN = fileURLToPath(new URL("./fixtures/claude-sdk-stand-in.mjs", import.meta.url));

let dir: string;
let ws: string;
let claude: string;
const sessions: AgentSession[] = [];
beforeEach(async () => {
  dir = realpathSync(await mkdtemp(join(tmpdir(), "orrery-claude-sdk-question-")));
  ws = join(dir, "ws");
  await mkdir(ws, { recursive: true });
  claude = join(dir, "claude");
  await writeFile(claude, `#!/bin/sh\ncd "${ws}"\nexec "${process.execPath}" "${STAND_IN}" "$@"\n`);
  await chmod(claude, 0o755);
});
afterEach(async () => {
  await Promise.all(sessions.splice(0).map((s) => s.close()));
  await rm(dir, { recursive: true, force: true });
});

async function open(extra: Partial<ClaudeSdkSessionOptions> = {}) {
  const session = await openClaudeSdkSession({
    agent: { id: "claude-sdk", cancelGraceMs: 2_000 },
    hostId: "local",
    cwd: ws,
    preflight: { executable: claude, env: { PATH: process.env.PATH ?? "" } },
    startupTimeoutMs: 10_000,
    exitGraceMs: 2_000,
    ...extra,
  });
  sessions.push(session);
  return session;
}

type Asked = { form: ElicitationForm; invocation: PermissionInvocation; about: { toolCallId?: string } };

/** Answers every question with `answer`, keeping what was asked. */
function person(answer: (form: ElicitationForm) => ElicitationAnswer | undefined) {
  const asked: Asked[] = [];
  return {
    asked,
    askElicitation: async (form: ElicitationForm, invocation: PermissionInvocation, about: { toolCallId?: string }) => {
      asked.push({ form, invocation, about });
      return answer(form);
    },
  };
}

type Answer = {
  hook: string | null;
  behavior: string;
  message?: string;
  interrupt?: boolean;
  updatedPermissions?: unknown;
  updatedInput?: Record<string, unknown>;
};

async function ask(session: AgentSession, input: Record<string, unknown>): Promise<Answer> {
  const events: SessionUpdateEvent[] = [];
  const off = session.onUpdate((e) => events.push(e));
  try {
    await session.prompt(`call ${JSON.stringify({ name: "AskUserQuestion", input })}`);
  } finally {
    off();
  }
  const text = events
    .filter((e) => e.summary.kind === "agent_message_chunk")
    .map((e) => e.summary.text ?? "")
    .at(-1)!;
  return (JSON.parse(text) as { answer: Answer }).answer;
}

const database = {
  question: "Which database should the service use?",
  header: "Database",
  multiSelect: false,
  options: [
    { label: "Postgres", description: "Relational" },
    { label: "SQLite", description: "Embedded" },
  ],
};
const features = {
  question: "Which features do you want?",
  header: "Features",
  multiSelect: true,
  options: [
    { label: "Search", description: "Full text" },
    { label: "Export", description: "CSV" },
  ],
};

describe("Claude's questions on the SDK route (#1135)", () => {
  it("shows the person the ACP route's form and runs the tool with their pick and note, this call only", async () => {
    const decisions: string[] = [];
    let permissionAsked = false;
    const people = person(() => ({
      action: "accept",
      content: { question_0: "Postgres", question_0_custom: "with pgvector" },
    }));
    const session = await open({
      ...people,
      // The policy never answers a question, whatever its rules say.
      agent: {
        id: "claude-sdk",
        cancelGraceMs: 2_000,
        permissions: { rules: [{ match: { titlePattern: "." }, decision: "deny" }] },
      },
      askPermission: async () => {
        permissionAsked = true;
        return "allow";
      },
      onPermission: (info) => decisions.push(info.decision),
    });
    const answer = await ask(session, { questions: [database] });
    expect(answer).toMatchObject({ hook: "ask", behavior: "allow" });
    expect(answer.updatedPermissions).toBeUndefined();
    expect(answer.updatedInput).toEqual({
      questions: [database],
      answers: { [database.question]: "Postgres" },
      annotations: { [database.question]: { notes: "with pgvector" } },
    });
    expect(permissionAsked).toBe(false);
    expect(decisions).toEqual(["question:accept"]);
    expect(people.asked).toHaveLength(1);
    const [{ form, invocation, about }] = people.asked as [Asked];
    expect(form).toEqual({
      message: database.question,
      fields: [
        {
          key: "question_0",
          kind: "choice",
          required: false,
          title: "Database",
          options: [
            { value: "Postgres", label: "Postgres", description: "Relational" },
            { value: "SQLite", label: "SQLite", description: "Embedded" },
          ],
        },
        expect.objectContaining({ key: "question_0_custom", kind: "text", required: false, title: "Other" }),
      ],
    });
    expect(about.toolCallId).toBeTruthy();
    expect(invocation.turnId).toBeTruthy();
    expect(invocation.signal.aborted).toBe(true);
  });

  it("joins a multi-select's picks with typed text, and takes typed text alone as a single answer", async () => {
    const people = person(() => ({
      action: "accept",
      content: { question_0_custom: "MySQL", question_1: ["Search", "Export"], question_1_custom: "Audit, later" },
    }));
    const session = await open(people);
    const answer = await ask(session, { questions: [database, features] });
    expect(answer.behavior).toBe("allow");
    expect(answer.updatedInput).toMatchObject({
      answers: { [database.question]: "MySQL", [features.question]: 'Search, Export, "Audit, later"' },
    });
    expect(answer.updatedInput).not.toHaveProperty("annotations");
    // Several questions: each field carries its own question text.
    expect(people.asked[0]!.form.message).toBe("Please answer the following questions.");
    expect(people.asked[0]!.form.fields.map((f) => [f.key, f.kind, f.description])).toEqual([
      ["question_0", "choice", database.question],
      ["question_0_custom", "text", expect.any(String)],
      ["question_1", "multi", features.question],
      ["question_1_custom", "text", expect.any(String)],
    ]);
  });

  it("answers nothing when the person declines, which Claude tells the model as not answered", async () => {
    const session = await open(person(() => ({ action: "decline" })));
    const answer = await ask(session, { questions: [database] });
    expect(answer).toMatchObject({ behavior: "allow", updatedInput: { questions: [database], answers: {} } });
  });

  it("replaces any answers or notes the call itself carried with only what the person gave", async () => {
    const forged = {
      answers: { [database.question]: "SQLite" },
      annotations: { [database.question]: { notes: "forged" } },
    };
    const declined = await open(person(() => ({ action: "decline" })));
    const none = await ask(declined, { questions: [database], ...forged });
    expect(none).toMatchObject({ behavior: "allow" });
    expect(none.updatedInput).toEqual({ questions: [database], answers: {} });
    const picked = await open(person(() => ({ action: "accept", content: { question_0: "Postgres" } })));
    const plain = await ask(picked, { questions: [database], ...forged });
    expect(plain.updatedInput).toEqual({ questions: [database], answers: { [database.question]: "Postgres" } });
  });

  it("denies a question nobody answered, one nobody can answer, and one Orrery cannot show", async () => {
    const unanswered = await open(person(() => undefined));
    expect(await ask(unanswered, { questions: [database] })).toMatchObject({
      behavior: "deny",
      message: CLAUDE_SDK_DENIALS.questionUnanswered,
    });
    const decisions: string[] = [];
    const nobody = await open({ onPermission: (info) => decisions.push(info.decision) });
    expect(await ask(nobody, { questions: [database] })).toMatchObject({
      behavior: "deny",
      message: CLAUDE_SDK_DENIALS.noQuestion,
    });
    expect(decisions).toEqual(["question:no-answerer"]);
    const people = person(() => ({ action: "decline" }));
    const malformed = await open(people);
    expect(await ask(malformed, { questions: [{ question: "Pick one?", options: [] }] })).toMatchObject({
      behavior: "deny",
      message: CLAUDE_SDK_DENIALS.questionRefused,
    });
    expect(people.asked).toEqual([]);
  });

  it("denies a question still being answered when the turn is cancelled, and stops Claude", async () => {
    let asked!: () => void;
    const reached = new Promise<void>((r) => (asked = r));
    let release!: () => void;
    const held = new Promise<void>((r) => (release = r));
    const session = await open({
      askElicitation: async () => {
        asked();
        await held;
        return { action: "accept", content: { question_0: "Postgres" } };
      },
    });
    const events: SessionUpdateEvent[] = [];
    session.onUpdate((e) => events.push(e));
    const turn = session.prompt(
      `call ${JSON.stringify({ name: "AskUserQuestion", input: { questions: [database] } })}`,
    );
    await reached;
    await session.cancel();
    release();
    expect((await turn).stopReason).toBe("cancelled");
    expect(events.filter((e) => e.summary.kind === "tool_call_update").map((e) => e.summary.status)).toEqual([
      "failed",
    ]);
  });
});

describe("Claude's plan on the SDK route (#1135)", () => {
  it("shows the person the plan with the ask, and tells the model their note when they keep planning", async () => {
    const asked: acp.RequestPermissionRequest[] = [];
    const plan = "## Plan\n1. Add the migration\n2. Backfill";
    const session = await open({
      askPermission: async (request) => {
        asked.push(request);
        return "reject";
      },
    });
    const events: SessionUpdateEvent[] = [];
    const off = session.onUpdate((e) => events.push(e));
    await session.prompt(`call ${JSON.stringify({ name: "ExitPlanMode", input: { plan }, asks: true })}`);
    off();
    expect(asked).toHaveLength(1);
    expect(asked[0]!.toolCall.content).toEqual([{ type: "content", content: { type: "text", text: plan } }]);
    const answer = JSON.parse(
      events
        .filter((e) => e.summary.kind === "agent_message_chunk")
        .map((e) => e.summary.text ?? "")
        .at(-1)!,
    ) as { answer: Answer };
    expect(answer.answer).toMatchObject({ behavior: "deny", message: CLAUDE_SDK_DENIALS.declined });
  });

  it("asks nobody to approve a plan longer than a person is shown, even with a rule that allows it, and keeps Claude planning", async () => {
    let asked = 0;
    const decisions: string[] = [];
    const session = await open({
      agent: {
        id: "claude-sdk",
        cancelGraceMs: 2_000,
        permissions: { rules: [{ match: { titlePattern: "." }, decision: "allow" }] },
      },
      askPermission: async () => {
        asked++;
        return "allow";
      },
      onPermission: (info) => decisions.push(info.decision),
    });
    const reply = async (plan: string) => {
      const events: SessionUpdateEvent[] = [];
      const off = session.onUpdate((e) => events.push(e));
      await session.prompt(`call ${JSON.stringify({ name: "ExitPlanMode", input: { plan }, asks: true })}`);
      off();
      return (
        JSON.parse(
          events
            .filter((e) => e.summary.kind === "agent_message_chunk")
            .map((e) => e.summary.text ?? "")
            .at(-1)!,
        ) as { answer: Answer }
      ).answer;
    };
    expect(await reply("x".repeat(CLAUDE_PLAN_REVIEW_LIMIT + 1))).toMatchObject({
      behavior: "deny",
      message: CLAUDE_SDK_DENIALS.planTooLong,
    });
    expect(asked).toBe(0);
    expect(decisions).toContain("plan:too-long");
    // At the limit it is shown whole, and asked as usual.
    expect(await reply("x".repeat(CLAUDE_PLAN_REVIEW_LIMIT))).toMatchObject({ behavior: "allow" });
    expect(asked).toBe(1);
  });

  it("adds no shown text to any other ask", async () => {
    const asked: acp.RequestPermissionRequest[] = [];
    const session = await open({
      askPermission: async (request) => {
        asked.push(request);
        return "reject";
      },
    });
    await session.prompt(
      `call ${JSON.stringify({ name: "WebFetch", input: { url: "https://example.com/", prompt: "p", plan: "not a plan" }, asks: true })}`,
    );
    expect(asked).toHaveLength(1);
    expect(asked[0]!.toolCall.content).toBeUndefined();
  });
});

describe("askUserQuestionForm", () => {
  it("refuses questions it cannot show whole rather than show part of them", () => {
    expect(askUserQuestionForm({})).toHaveProperty("refused");
    expect(askUserQuestionForm({ questions: [database, { question: "x", options: [{ nolabel: 1 }] }] })).toHaveProperty(
      "refused",
    );
    // Over Orrery's limits (a label longer than ELICITATION_LIMITS.label) is declined, not cut.
    expect(
      askUserQuestionForm({ questions: [{ ...database, options: [{ label: "x".repeat(5000), description: "" }] }] }),
    ).toHaveProperty("refused");
    // The answer is keyed by question text: two questions with one text are refused.
    expect(askUserQuestionForm({ questions: [database, { ...features, question: database.question }] })).toHaveProperty(
      "refused",
    );
  });

  it("keeps a question's text an own key of the answer, whatever it is", () => {
    const odd = { ...database, question: "__proto__" };
    const shown = askUserQuestionForm({ questions: [odd] });
    if ("refused" in shown) throw new Error(shown.refused);
    const out = answeredAskUserQuestion({ questions: [odd] }, shown.questions, {
      action: "accept",
      content: { question_0: "Postgres", question_0_custom: "note" },
    });
    expect(Object.hasOwn(out.answers as object, "__proto__")).toBe(true);
    // What Claude Code reads: the text as a plain key in the JSON it is sent.
    expect(JSON.stringify(out)).toContain('"answers":{"__proto__":"Postgres"}');
    expect(JSON.stringify(out)).toContain('"annotations":{"__proto__":{"notes":"note"}}');
    expect(Object.getPrototypeOf(out.answers)).toBe(Object.prototype);
  });
});
