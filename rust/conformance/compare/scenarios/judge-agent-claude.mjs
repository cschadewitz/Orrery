/** Rules in plain words, judged by the person's own Claude Code. It has no tools there, so it may allow a read. */
import { agents, prepare as asJudges } from "./judge-agent.mjs";

export const about = "a judge that is Claude Code on the person's plan: what it is told, allows, and must not have";
export const prepare = asJudges;

export async function session(session) {
  const named = (agent, more) => ({ provider: { kind: "claude-agent-sdk", agent, model: "haiku", ...more } });
  const judges = await agents(session, named("claude").provider);
  const { issue, open, status, play, stop, attempt, granted, configure, signIn } = judges;
  configure();
  const who = await issue("who");
  await open();
  await status(who);
  for (const name of ["turns", "turn-stays"]) await play("judged", name, who);
  await play("judged", "kinds", who);
  for (const by of ["shut", "many"]) await play(by, "few", who);
  await stop();
  await attempt("no answer in time", { limits: { timeoutMs: 1_500 } }, who, { play: "turn-silent" });

  for (const more of [{ model: undefined }, { billing: "unverified" }, { model: "default" }])
    await attempt(`said of it: ${JSON.stringify({ model: "-", ...more })}`, named("claude", more), who);
  for (const agent of ["own", "claude-tools"]) await attempt(`by ${agent}`, named(agent), who);
  for (const way of ["missing", "dies", "tools", "plugins", "unsaid"])
    await granted(`granted ${way}`, named(`claude-${way}`));
  await granted("granted silent", { ...named("claude-silent"), limits: { timeoutMs: 1_500 } });
  for (const more of [{ model: "huge" }, { effort: "high" }, { effort: "max" }])
    await granted(`set to ${Object.values(more)}`, named("claude", more));
  await attempt("without the experiment", {}, who, { env: { ORRERY_EXPERIMENTAL: undefined } });
  await granted("by Codex", { provider: { kind: "codex-app-server", agent: "codex", model: "m" } });

  // Whose bill it goes on.
  for (const [how, said] of Object.entries({
    "on a token": { loggedIn: true, authMethod: "oauth_token", apiProvider: "firstParty" },
    "on a key": { loggedIn: true, authMethod: "api_key", apiProvider: "firstParty" },
    "on something new": { loggedIn: true, authMethod: "other", apiProvider: "firstParty" },
    "not at all": { loggedIn: false, authMethod: "none", apiProvider: "firstParty" },
  })) {
    signIn(said);
    await attempt(`signed in ${how}`, {}, who);
  }
}
