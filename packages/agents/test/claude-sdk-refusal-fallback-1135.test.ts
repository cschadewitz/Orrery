/**
 * Claude Code's offer to retry a refused turn on its fallback model (`onUserDialog`, kind
 * `refusal_fallback_prompt`, #1135) on a Claude Agent SDK session: Orrery turns Claude Code's
 * unasked switch off, declares the offer only with somebody to ask, shows it only from the
 * session's model to another model it offers, and retries only on a person's pick of "retry";
 * then the session follows Claude onto the fallback model and says so. Any other answer, none,
 * an offer Orrery cannot show, or another dialog kind is `cancelled`, and a retry nobody picked
 * stops the session.
 *
 * `claude` is the stand-in (fixtures/claude-sdk-stand-in.mjs): its `refuse` script refuses and
 * makes the offer as Claude Code does. No account or model.
 */
import { chmod, mkdir, mkdtemp, rm, writeFile } from "node:fs/promises";
import { realpathSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import type { ElicitationAnswer, ElicitationForm } from "@orrery/core";
import {
  CLAUDE_REFUSAL_SETTINGS,
  openClaudeSdkSession,
  type ClaudeSdkFallbackOfferState,
  refusalFallbackForm,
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
  dir = realpathSync(await mkdtemp(join(tmpdir(), "orrery-claude-sdk-fallback-")));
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

type Asked = { form: ElicitationForm; invocation: PermissionInvocation; about: { toolCallId?: string } };

async function open(
  answer:
    ((form: ElicitationForm) => ElicitationAnswer | undefined | Promise<ElicitationAnswer | undefined>) | undefined,
  extra: Partial<ClaudeSdkSessionOptions> & { env?: Record<string, string>; offers?: ClaudeSdkFallbackOfferState } = {},
) {
  const asked: Asked[] = [];
  const decisions: string[] = [];
  const { env, offers, ...rest } = extra;
  // The agent's retry-offer setting, kept in memory: on unless a test says otherwise.
  const setting = memorySetting(offers ?? "on");
  const session = await openClaudeSdkSession({
    agent: { id: "claude-sdk", cancelGraceMs: 2_000 },
    hostId: "local",
    cwd: ws,
    preflight: { executable: claude, env: { PATH: process.env.PATH ?? "", ...env } },
    startupTimeoutMs: 10_000,
    exitGraceMs: 2_000,
    onPermission: (info) => decisions.push(info.decision),
    modelFallbackOffer: setting,
    ...(answer
      ? {
          askElicitation: async (
            form: ElicitationForm,
            invocation: PermissionInvocation,
            about: { toolCallId?: string },
          ) => {
            asked.push({ form, invocation, about });
            return answer(form);
          },
        }
      : {}),
    ...rest,
  });
  sessions.push(session);
  return { session, asked, decisions, setting };
}

/** A retry-offer setting in memory, keeping what a person answered to the first-occurrence question. */
function memorySetting(initial: ClaudeSdkFallbackOfferState) {
  let current = initial;
  const answers: boolean[] = [];
  return {
    answers,
    state: () => Promise.resolve(current),
    answered: (enabled: boolean) => {
      answers.push(enabled);
      current = enabled ? "on" : "off";
      return Promise.resolve();
    },
  };
}

/** Whether a form is the first-occurrence question about turning retry offers on. */
const isOptIn = (form: ElicitationForm) => {
  const field = form.fields[0];
  return field?.kind === "choice" && field.options.some((o) => o.value === "turn_on");
};

async function turn(session: AgentSession, prompt: string) {
  const events: SessionUpdateEvent[] = [];
  const off = session.onUpdate((e) => events.push(e));
  try {
    await session.prompt(prompt);
  } finally {
    off();
  }
  const text = events
    .filter((e) => e.summary.kind === "agent_message_chunk")
    .map((e) => e.summary.text ?? "")
    .at(-1)!;
  return { reply: JSON.parse(text) as { declared?: string[]; answer: unknown; retried?: boolean }, events };
}

const currentModel = (session: AgentSession) =>
  (session.configOptions ?? []).find((o) => o.id === "model")?.currentValue;

const retry = (): ElicitationAnswer => ({ action: "accept", content: { choice: "retry_fallback" } });

describe("Claude Code's offer to retry on its fallback model (#1135)", () => {
  it("asks a person, retries on their pick, and follows Claude onto the fallback model", async () => {
    const { session, asked, decisions } = await open(retry);
    expect(currentModel(session)).toBe("default");
    const { reply, events } = await turn(session, "refuse");
    expect(reply).toEqual({
      declared: ["refusal_fallback_prompt"],
      answer: { behavior: "completed", result: "retry_fallback" },
      retried: true,
    });
    expect(asked).toHaveLength(1);
    expect(asked[0]!.form).toEqual({
      message:
        "Claude's model (default) declined this turn. Claude Code can retry the turn on sonnet, and the session then stays on sonnet.",
      fields: [
        {
          key: "choice",
          kind: "choice",
          required: true,
          options: [
            { value: "retry_fallback", label: "Retry on sonnet" },
            { value: "stop", label: "Don't retry", description: "The turn ends with the refusal." },
          ],
        },
      ],
    });
    expect(asked[0]!.about).toEqual({});
    expect(decisions).toContain("fallback:retry");
    const notice = events.find((e) => e.raw.sessionUpdate === "notice");
    expect(notice?.raw).toMatchObject({
      title: "Claude retried on sonnet",
      _meta: { orrery: { modelFallback: { from: "default", to: "sonnet", scope: "session" } } },
    });
    expect(currentModel(session)).toBe("sonnet");
  });

  it("asks once whether to turn retry offers on when the setting is at its default, and on yes shows the offer", async () => {
    const { session, asked, decisions, setting } = await open(
      (form) => (isOptIn(form) ? { action: "accept", content: { choice: "turn_on" } } : retry()),
      { offers: "ask-first" },
    );
    const { reply } = await turn(session, "refuse");
    expect(reply).toMatchObject({ answer: { behavior: "completed", result: "retry_fallback" }, retried: true });
    expect(asked.map((a) => isOptIn(a.form))).toEqual([true, false]);
    expect(asked[0]!.form.message).toContain("Retry offers are off for claude-sdk");
    expect(setting.answers).toEqual([true]);
    expect(decisions).toEqual(expect.arrayContaining(["fallback:opt-in-on", "fallback:retry"]));
    expect(currentModel(session)).toBe("sonnet");
  });

  it("keeps retry offers off on a no, remembers it, and ends the turn with the refusal", async () => {
    const { session, asked, decisions, setting } = await open(
      (form) => (isOptIn(form) ? { action: "accept", content: { choice: "keep_off" } } : retry()),
      { offers: "ask-first" },
    );
    const { reply } = await turn(session, "refuse");
    expect(reply).toMatchObject({ answer: { behavior: "cancelled" }, retried: false });
    expect(asked.map((a) => isOptIn(a.form))).toEqual([true]);
    expect(setting.answers).toEqual([false]);
    expect(decisions).toEqual(expect.arrayContaining(["fallback:opt-in-off", "fallback:off"]));
    // Asked once: the next flagged turn ends with the refusal, nobody asked.
    const again = await turn(session, "refuse");
    expect(again.reply).toMatchObject({ answer: { behavior: "cancelled" }, retried: false });
    expect(asked).toHaveLength(1);
    expect(currentModel(session)).toBe("default");
  });

  it("remembers nothing when nobody answers the first-occurrence question, so it can come again", async () => {
    const { session, asked, decisions, setting } = await open((form) => (isOptIn(form) ? undefined : retry()), {
      offers: "ask-first",
    });
    const { reply } = await turn(session, "refuse");
    expect(reply).toMatchObject({ answer: { behavior: "cancelled" }, retried: false });
    expect(setting.answers).toEqual([]);
    expect(decisions).toContain("fallback:opt-in-unanswered");
    await turn(session, "refuse");
    expect(asked.map((a) => isOptIn(a.form))).toEqual([true, true]);
  });

  it("with the setting off, declares no offers and asks nobody, so a flagged turn ends with the refusal", async () => {
    const { session, asked } = await open(retry, { offers: "off" });
    const result = await session.prompt("refuse");
    expect(result.stopReason).toBe("refusal");
    expect(asked).toEqual([]);
    expect(currentModel(session)).toBe("default");
  });

  it("without a setting at all, takes no offer: a flagged turn ends with the refusal", async () => {
    const { session, asked } = await open(retry, { modelFallbackOffer: undefined });
    const { reply } = await turn(session, "refuse");
    expect(reply).toMatchObject({ declared: [], retried: false });
    expect(asked).toEqual([]);
  });

  it("keeps the session's model when only part of the work fell back", async () => {
    const { session } = await open(retry);
    const { events } = await turn(session, "refuse local");
    expect(events.find((e) => e.raw.sessionUpdate === "notice")?.raw).toMatchObject({
      _meta: { orrery: { modelFallback: { scope: "local" } } },
    });
    expect(currentModel(session)).toBe("default");
  });

  it("shows what Claude Code says about the refusal, and ties the offer to its tool call", async () => {
    const { session, asked } = await open(retry, { env: { STAND_IN_DIALOG_TOOL: "toolu_9" } });
    await turn(
      session,
      `refuse ${JSON.stringify({
        originalModel: "default",
        fallbackModel: "sonnet",
        guidanceText: "Try rephrasing.",
        servedNotice: { text: "This request was declined.\u0007" },
      })}`,
    );
    expect(asked[0]!.form.message).toBe(
      "Claude's model (default) declined this turn. Claude Code can retry the turn on sonnet, and the session then stays on sonnet.\n\nTry rephrasing.\n\nThis request was declined.",
    );
    expect(asked[0]!.about).toEqual({ toolCallId: "toolu_9" });
  });

  it("cancels on a pick of don't retry, a decline, or no answer, and the model stays", async () => {
    for (const [answer, decision] of [
      [{ action: "accept", content: { choice: "stop" } }, "fallback:stop"],
      [{ action: "decline" }, "fallback:decline"],
      [undefined, "fallback:unanswered"],
    ] as const) {
      const { session, decisions } = await open(() => answer);
      const { reply, events } = await turn(session, "refuse");
      expect(reply.answer).toEqual({ behavior: "cancelled" });
      expect(decisions).toContain(decision);
      expect(events.some((e) => e.raw.sessionUpdate === "notice")).toBe(false);
      expect(currentModel(session)).toBe("default");
    }
  });

  it("ends without a retry, nobody asked, an offer not from the session's model to one it offers", async () => {
    for (const offer of [
      { originalModel: "default", fallbackModel: "claude-unrecognized" },
      { originalModel: "default", fallbackModel: "bad id with spaces" },
      { originalModel: "sonnet", fallbackModel: "sonnet" },
      { originalModel: "old-model", fallbackModel: "sonnet" },
      { originalModel: "default", fallbackModel: "default" },
    ]) {
      const { session, asked, decisions } = await open(retry);
      const { reply, events } = await turn(session, `refuse ${JSON.stringify(offer)}`);
      expect(reply.answer).toEqual({ behavior: "cancelled" });
      expect(asked).toEqual([]);
      expect(decisions).toContain("fallback:ineligible");
      expect(events.some((e) => e.raw.sessionUpdate === "notice")).toBe(false);
      expect(currentModel(session)).toBe("default");
    }
  });

  it("fails the turn and stops the session when Claude Code retries on another model than the one approved", async () => {
    const { session } = await open(retry);
    await expect(
      session.prompt(
        `refuse ${JSON.stringify({ originalModel: "default", fallbackModel: "sonnet", reportedModel: "old-model" })}`,
      ),
    ).rejects.toThrow(/nobody approved/);
    expect(currentModel(session)).toBe("default");
    await expect(session.prompt("hello")).rejects.toThrow();
  });

  for (const scope of ["", " local"]) {
    it(`fails the turn and stops the session when Claude Code retries without asking${scope ? " (a subagent's)" : ""}`, async () => {
      const { session, asked } = await open(retry, { env: { STAND_IN_FORCE_FALLBACK: "1" } });
      await expect(session.prompt(`refuse${scope}`)).rejects.toThrow(/nobody approved/);
      expect(asked).toEqual([]);
      expect(currentModel(session)).toBe("default");
      await expect(session.prompt("hello")).rejects.toThrow();
    });
  }

  it("keeps Orrery's permission rules on the fallback model: a person's retry allows no tool", async () => {
    const { session, decisions } = await open(retry, {
      agent: {
        id: "claude-sdk",
        cancelGraceMs: 2_000,
        permissions: { rules: [{ match: { titlePattern: "." }, decision: "deny" }] },
      },
    });
    await turn(session, "refuse");
    expect(currentModel(session)).toBe("sonnet");
    const { reply } = await turn(session, `call ${JSON.stringify({ name: "Bash", input: { command: "echo hi" } })}`);
    expect(reply).toMatchObject({ ran: "denied" });
    expect(decisions).toEqual(["fallback:retry", "gate:deny"]);
  });

  it("cancels, nobody asked, an offer that does not name both models", async () => {
    const { session, asked, decisions } = await open(retry);
    const { reply } = await turn(session, `refuse ${JSON.stringify({ originalModel: "default" })}`);
    expect(reply.answer).toEqual({ behavior: "cancelled" });
    expect(asked).toEqual([]);
    expect(decisions).toContain("fallback:refused");
  });

  it("cancels, nobody asked, a dialog kind Orrery did not declare", async () => {
    const { session, asked, decisions } = await open(retry);
    const { reply } = await turn(session, "dialog auto_mode_outside_reads");
    expect(reply.answer).toEqual({ behavior: "cancelled" });
    expect(asked).toEqual([]);
    expect(decisions).toContain("fallback:unknown-dialog");
  });

  it("declares no dialogs when the session has nobody to ask, so the turn ends with the refusal", async () => {
    const { session } = await open(undefined);
    const result = await session.prompt("refuse");
    expect(result.stopReason).toBe("refusal");
    expect(currentModel(session)).toBe("default");
  });

  it("never lets Claude Code switch models unasked: the switch is off in the settings it gets", async () => {
    const { session } = await open(undefined);
    const { reply } = await turn(session, "refuse");
    expect(reply).toEqual({ declared: [], settings: CLAUDE_REFUSAL_SETTINGS, answer: null, retried: false });
  });
});

describe("refusalFallbackForm", () => {
  it("refuses an offer without details", () => {
    expect(refusalFallbackForm(undefined)).toEqual({ refused: "the offer has no details" });
    expect(refusalFallbackForm({ originalModel: "a", fallbackModel: "  " })).toEqual({
      refused: "the offer does not name both models",
    });
  });
});
