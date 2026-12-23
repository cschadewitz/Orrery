/**
 * The judge asked through an agent the person has signed in to with their own plan, and not through an API key:
 * Claude Code (Claude Agent SDK), Codex (its app-server) or an ACP agent. The asking is Orrery's own
 * (packages/agents/src/ask-agent/): a fresh conversation for each question, and an answer thrown away when the agent
 * used a tool. This gives the lab what a hosted model would have sent back, so all after it is the same (ask.js).
 *
 * It runs only on the person's own computer. An Actions runner has nobody signed in, so it is refused there.
 */
import { AgentSpecSchema } from "../../packages/core/src/index.ts";

/**
 * The agents a setup may name: how each starts, whose `subscription` it uses up, and whether it says if a session is on
 * a plan or an API key (`tellsBilling`). A setup cannot give a command of its own.
 */
export const PLAN_AGENTS = Object.freeze({
  "claude-sdk": {
    start: { command: "claude", driver: "claude-agent-sdk" },
    subscription: "claude",
    tellsBilling: true,
  },
  codex: { start: { command: "codex", driver: "codex-app-server" }, subscription: "chatgpt", tellsBilling: true },
  "acp-claude": { start: { command: "claude-agent-acp" }, subscription: "claude", tellsBilling: false },
  "acp-codex": { start: { command: "codex-acp" }, subscription: "chatgpt", tellsBilling: false },
  "acp-gemini": { start: { command: "gemini", args: ["--acp"] }, subscription: "google", tellsBilling: false },
});

/** Agents asked side by side. Each is a program on the person's computer, so only a few. */
export const PLAN_AT_ONCE = 2;

const WHY = {
  "not-signed-in": "not signed in on this computer",
  "not-on-a-plan": "not known to be signed in with a plan (an API key would be billed)",
  "usage-limit": "your plan's usage limit was reached",
  "start-failed": "could not be started on this computer",
  unsupported: "its version, or the chosen model, is not one Orrery can use here",
};

const orreryAsker = async (options) =>
  (await import("../../packages/agents/src/ask-agent/index.ts")).openAgentAsker(options);

/**
 * Opens a setup's agent, PLAN_AT_ONCE times over. `take()` waits for one that is free and started and gives back how
 * to ask it its question, with how long starting took; so a question's time is the question's alone. Throws, saying
 * what to do, when the agent cannot be used.
 *
 * Every question gets a session of its own, and a person can sign in differently between two of them. So each session
 * has to say that it is on a plan before it is sent anything (`not-on-a-plan`). An ACP agent cannot say, and is used
 * only when the person has accepted that with `anyBilling`.
 */
export async function openPlan(setup, { env, schema, anyBilling = false, open = orreryAsker }) {
  if (env.GITHUB_ACTIONS || env.CI) throw new Error("runs only on your own computer, where you are signed in");
  const { start, tellsBilling } = PLAN_AGENTS[setup.provider];
  if (!tellsBilling && !anyBilling)
    throw new Error("cannot say whose bill it runs on, so it needs --allow-unverified-billing");
  const agent = AgentSpecSchema.parse({ id: setup.provider, ...start });
  const ready = async (asker) => {
    await asker.ready();
    if (tellsBilling && asker.identity.account !== "plan")
      throw Object.assign(new Error("the agent is not known to be on a plan"), { code: "not-on-a-plan" });
  };
  const askers = [];
  const close = async () => void (await Promise.allSettled(askers.map((a) => a.close())));
  const { model, effort, prompt: system } = setup;
  try {
    for (let i = 0; i < PLAN_AT_ONCE; i++) {
      askers.push(await open({ agent, system, schema, ...(model === "default" ? {} : { model }), effort }));
      await ready(askers[i]);
    }
  } catch (error) {
    await close();
    throw new Error(WHY[error?.code] ?? error?.message ?? "could not be opened", { cause: error });
  }

  const free = [...askers];
  const waiting = [];
  const give = (asker) => (waiting.length > 0 ? waiting.shift()(asker) : free.push(asker));
  const take = async () => {
    const asker = free.pop() ?? (await new Promise((resolve) => waiting.push(resolve)));
    const started = performance.now();
    try {
      await ready(asker);
    } catch (error) {
      give(asker);
      throw error;
    }
    let asked = false;
    return {
      startMs: performance.now() - started,
      send: async (body, signal) => {
        asked = true;
        try {
          // Again, in case that session ended while it waited and another one is starting.
          await ready(asker);
          return asMessage(await asker.ask(JSON.parse(body).user, { signal }));
        } finally {
          give(asker);
        }
      },
      // The judge can answer without asking. An agent that was asked is given back only when it is done.
      release: () => {
        if (!asked) give(asker);
      },
    };
  };
  return { take, close, billing: tellsBilling ? "plan" : "unknown", ownTools: askers[0].ownTools };
}

const asMessage = ({ text, model, usage }) =>
  JSON.stringify({
    type: "message",
    role: "assistant",
    ...(model ? { model } : {}),
    content: [{ type: "text", text: text.trim() }],
    stop_reason: "end_turn",
    ...(usage ? { usage: { input_tokens: usage.inputTokens, output_tokens: usage.outputTokens } } : {}),
  });
