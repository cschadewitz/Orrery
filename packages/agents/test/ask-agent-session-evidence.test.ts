/**
 * What is known about a question's session (its tools, whose bill) is that session's own, never that of
 * the one started behind it for the next question. The sessions are scripted; `ask-agent.test.ts` runs
 * the real openers.
 */
import { afterEach, expect, it, vi } from "vitest";
import { AgentSpecSchema } from "@orrery/core";
import { openAgentAsker, type AgentAsker, type AskedSession } from "../src/ask-agent/index.js";

const script = vi.hoisted(() => ({
  sessions: [] as { ownTools: "none" | "present"; account: "plan" | "api-key" | "unknown" }[],
  opened: 0,
  asked: [] as number[],
}));
vi.mock("../src/ask-agent/routes.js", () => ({
  openAskSession: async () => {
    const n = script.opened++;
    const { ownTools, account } = script.sessions[n] ?? script.sessions.at(-1)!;
    let hear: (u: unknown) => void = () => {};
    return {
      account,
      prompt: (text: string) => ({ text, options: {} }),
      answered: () => ({}),
      session: {
        ...(ownTools === "none" ? { ownTools } : {}),
        configOptions: [],
        closed: new Promise(() => {}),
        close: async () => {},
        onUpdate: (listener: (u: unknown) => void) => void (hear = listener),
        prompt: async () => {
          script.asked.push(n);
          // Answers only once the next session is up, so what that one reports is already known.
          await vi.waitFor(() => expect(script.opened).toBeGreaterThan(n + 1));
          await new Promise((resolve) => setTimeout(resolve, 20));
          hear({ raw: { sessionUpdate: "agent_message_chunk", content: { type: "text", text: "yes" } } });
          return { stopReason: "end_turn" };
        },
      },
    };
  },
}));

let asker: AgentAsker | undefined;
afterEach(async () => {
  await asker?.close();
  Object.assign(script, { sessions: [], opened: 0, asked: [] });
});
const open = async () =>
  (asker = await openAgentAsker({
    agent: AgentSpecSchema.parse({ id: "a", command: "a" }),
    system: "s",
    schema: {},
  }));
const none = { ownTools: "none", account: "plan" } as const;
const changed = { ownTools: "present", account: "api-key" } as const;

it("does not give an answer the state of the session started behind it", async () => {
  script.sessions = [none, changed];
  const a = await open();
  const seen: AskedSession[] = [];
  expect(await a.ask("?", { beforeSend: (s) => void seen.push(s) })).toMatchObject({ text: "yes", ownTools: "none" });
  expect(seen).toEqual([none]);
  // The asker itself already speaks of the next one.
  expect(a.ownTools).toBe("present");
  expect(a.identity.account).toBe("api-key");

  // Nor the other way round: an earlier session's good state does not cover the next question.
  script.sessions = [none, changed, none];
  const refuse = (s: AskedSession) => {
    seen.push(s);
    if (s.ownTools !== "none" || s.account !== "plan") throw new Error("not this session");
  };
  await expect(a.ask("?", { beforeSend: refuse })).rejects.toMatchObject({ code: "agent-failed" });
  expect(seen[1]).toEqual(changed);
  expect(script.asked).toEqual([0]);
});
