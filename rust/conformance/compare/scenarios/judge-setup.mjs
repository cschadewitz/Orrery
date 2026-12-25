/** The setup of a judge of rules in plain words: step by step, wrong in every part, and taken away again. */
import { createHash } from "node:crypto";
import { copyFileSync, readFileSync, renameSync, unlinkSync, writeFileSync } from "node:fs";
import { needsPosix } from "../systems.mjs";
import { bench, prepare as judged } from "./judge.mjs";

export const about = "setting up a judge: no budget, no key, no grant, a certificate nobody trusts, another provider";
export const prepare = judged;

export async function session(session) {
  needsPosix("a judge's budget cannot be kept on Windows yet");
  const { cli, record } = session;
  const self = await bench(session, { alone: true });
  const { judge, settings, budget, anchor, configure, issue, open, status, play, stop } = self;
  /** Start with this said of the judge, look at the setup, let something be judged, and stop. */
  const attempt = async (step, said, who, { env, name = "few" } = {}) => {
    record("an attempt", step);
    configure(said);
    await open(env);
    await status(who);
    await play("judged", name, who);
    await stop();
  };
  const steps = async (...steps) => {
    for (const step of steps) await cli(["judge", "budget", step]);
  };
  try {
    // As the guide has it. Until every step is done, nothing is sent.
    await attempt("no judge", { plainRules: null });
    configure();
    const disclose = ["edits", "commands"];
    const early = await issue("early", { disclose });
    await steps("status", "reset", "status");
    await attempt("on the first day", {}, early);
    self.earlier(1);
    await steps("status", "init");
    await attempt("all of it", {}, early);
    record("how many calls were counted", JSON.parse(readFileSync(budget, "utf8")).counts);

    const off = { enabled: false };
    await attempt("switched off", { plainRules: off }, early);
    await attempt("never switched on", { plainRules: { enabled: undefined } }, early);
    await attempt("nothing beside reading", { plainRules: { experimental: undefined } }, early);
    await attempt("no judge named", { plainRules: { judge: undefined } }, early);
    for (const [step, more] of Object.entries({
      "an unknown field": { note: "x" },
      "an unknown provider": { provider: { kind: "other" } },
      "a provider with too many tokens": { provider: { kind: "anthropic", maxTokens: 1_000_000 } },
      "no destination": { destination: undefined },
      "plain http": { destination: settings.destination.replace("https:", "http:") },
      "a query": { destination: `${settings.destination}?a=1` },
      "a destination in another form": { destination: settings.destination.replace("https:", "HTTPS:") },
      "no time": { limits: { timeoutMs: 0 } },
      "a key that is not there": { credential: "none" },
      "a key for another place": { secret: { destination: "https://api.anthropic.com/v1/messages" } },
      "a key for no place": { secret: { destination: undefined } },
      "a key in a file": {
        secret: { provider: "file", name: undefined, destination: undefined, path: "/etc/hostname" },
      },
      // Granted before, and not for this.
      "another model": { provider: { kind: "anthropic", model: "claude-other" } },
      "another address": { destination: judge.at("/v2/messages") },
      "more time": { limits: { timeoutMs: 4_000 } },
    }))
      await attempt(step, more, early, { name: "one" });

    for (const [step, env] of Object.entries({
      "no key": { ORRERY_JUDGE_KEY: undefined },
      "an empty key": { ORRERY_JUDGE_KEY: "" },
      "a key that breaks a header": { ORRERY_JUDGE_KEY: "a\r\nb: c" },
      "a certificate that nobody trusts": { NODE_EXTRA_CA_CERTS: undefined },
    }))
      await attempt(step, {}, early, { env, name: "one" });

    // The other kind of provider, and rules for the name of its server.
    const chat = { destination: judge.at("/v1/chat/completions"), provider: { kind: "openai-compatible", model: "m" } };
    configure(chat);
    const other = await issue("other", { disclose });
    await attempt("another provider", chat, other, { name: "chat" });
    const named = { destination: judge.at("/v1/messages").replace("127.0.0.1", "localhost") };
    configure(named);
    await attempt("a name that is not in the certificate", named, await issue("named", { disclose }), { name: "one" });

    // A budget that is used up, put back and lost.
    const { counts } = JSON.parse(readFileSync(budget, "utf8"));
    const spender = JSON.stringify([settings.destination, settings.credential]);
    const used = counts[`sha256:${createHash("sha256").update(spender).digest("hex")}`];
    const one = { limits: { ...settings.limits, maxCallsPerDay: used + 1 } };
    await attempt("one call left", one, early);
    const kept = `${budget}.kept`;
    copyFileSync(budget, kept);
    await attempt("more calls a day", {}, early, { name: "one" });
    renameSync(kept, budget);
    await steps("status");
    await attempt("a budget from a copy", {}, early, { name: "one" });
    await steps("init", "reset", "status");
    self.earlier(-1);
    await steps("status");
    await attempt("a budget of tomorrow", {}, early, { name: "one" });
    self.earlier(1);
    unlinkSync(anchor());
    await steps("status");
    await attempt("no anchor", {}, early, { name: "one" });
    writeFileSync(budget, "{}");
    await steps("status");
    await attempt("no budget to be read", {}, early, { name: "one" });
  } finally {
    judge.close();
  }
}
