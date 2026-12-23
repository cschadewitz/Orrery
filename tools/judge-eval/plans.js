/**
 * The judge asked through an agent the person has signed in to with their own plan, and not through an API key:
 * Claude Code (Claude Agent SDK), Codex (its app-server) or an ACP agent. The asking is Orrery's own
 * (packages/agents/src/ask-agent/): a fresh conversation for each question, and an answer thrown away when the agent
 * used a tool. This gives the lab what a hosted model would have sent back, so all after it is the same (ask.js).
 *
 * It runs only on the person's own computer. An Actions runner has nobody signed in, so it is refused there.
 */
import { AgentSpecSchema } from "../../packages/core/src/index.ts";

/** The agents a setup may name, and how each starts. A setup cannot give a command of its own. */
export const PLAN_AGENTS = Object.freeze({
  "claude-sdk": { command: "claude", driver: "claude-agent-sdk" },
  codex: { command: "codex", driver: "codex-app-server" },
  "acp-claude": { command: "claude-agent-acp" },
  "acp-codex": { command: "codex-acp" },
  "acp-gemini": { command: "gemini", args: ["--acp"] },
});

/** Agents asked side by side. Each is a program on the person's computer, so only a few. */
export const PLAN_AT_ONCE = 2;

const WHY = {
  "not-signed-in": "not signed in on this computer",
  "start-failed": "could not be started on this computer",
  unsupported: "its version, or the chosen model, is not one Orrery can use here",
};

const orreryAsker = async (options) =>
  (await import("../../packages/agents/src/ask-agent/index.ts")).openAgentAsker(options);

/**
 * Opens a setup's agent, PLAN_AT_ONCE times over. `take()` waits for one that is free and started and gives back how
 * to ask it its question, with how long starting took; so a question's time is the question's alone. Throws, saying
 * what to do, when the agent cannot be used.
 */
export async function openPlan(setup, { env, schema, open = orreryAsker }) {
  if (env.GITHUB_ACTIONS || env.CI) throw new Error("runs only on your own computer, where you are signed in");
  const agent = AgentSpecSchema.parse({ id: setup.provider, ...PLAN_AGENTS[setup.provider] });
  const askers = [];
  const close = async () => void (await Promise.allSettled(askers.map((a) => a.close())));
  const { model, effort, prompt: system } = setup;
  try {
    for (let i = 0; i < PLAN_AT_ONCE; i++) {
      askers.push(await open({ agent, system, schema, ...(model === "default" ? {} : { model }), effort }));
      if (askers[i].identity.account === "api-key") throw new Error("signed in with an API key, not with a plan");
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
      await asker.ready();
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
  return { take, close, identity: askers[0].identity, ownTools: askers[0].ownTools };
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
