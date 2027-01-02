/**
 * What agents may do, made up at random: the rules of their configuration, the file of standing grants as people,
 * other releases and the daemon itself leave it, what an agent asks and which files it has opened, and a person who
 * answers once, for good, for a time, too late or wrongly while that file changes under the daemon.
 * `PERMISSIONS_SEED=<n>` makes up others, `PERMISSIONS=<n>` more.
 */
import { existsSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { commandLine, rule as anyRule, ruleMatch, toolCall, WORKSPACE } from "../../../vectors/guards/rules.mjs";
import { seeded } from "../random.mjs";
import { at, files, player, prepare as asking, settled } from "./permissions.mjs";

export const about = "rules, standing grants, what agents ask and what people answer, all made up at random";

const [SEED, COUNT] = [Number(process.env.PERMISSIONS_SEED ?? 1), Number(process.env.PERMISSIONS ?? 16)];
const HOUR = 3_600_000;
const [EARLIER, LATER] = ["2020-01-01T00:00:00.000Z", "2099-01-01T00:00:00.000Z"];
const AGENTS = ["unsaid", "a", "b", "c", "d", "e"];
const DECISIONS = ["allow", "deny", "ask"];

/** The numbers of `random` as the makers of rules and calls take them. */
const dice = (random) => ({
  pick: random.pick,
  often: random.chance,
  some: (most, make) => Array.from({ length: random.upTo(most) }, () => make()),
});

/** Their paths are of a workspace that is not this one. */
const here = (value, workspace) =>
  JSON.parse(JSON.stringify(value).replaceAll(WORKSPACE, JSON.stringify(workspace).slice(1, -1)));

const SPOTS = ["notes/plain.md", "notes/named.md", "notes", "notes/new.md", "links/to-notes/plain.md", "links/round"]
  .concat(["links/to-auth/daemon.token", "links/to-nowhere", "auth", ".orrery", ".orrery/work/x.md", "src/a.ts", "."])
  .concat(["orrery.permissions.json", "notes/../orrery.config.yaml", "notes/plain.md/below", "../beside.md"]);

/** What an agent of round `n` does: of few different things several, so that a grant meets what it was given for. */
function acts(random, inside, workspace) {
  const d = dice(random);
  const ask = () => {
    const call = here(toolCall(d), workspace);
    if (call.locations && d.often(0.5))
      Object.assign(call, at(...d.some(2, () => (d.often(0.7) ? inside(d.pick(SPOTS)) : d.pick(SPOTS)))));
    return { ask: call };
  };
  const opened = files(inside).filter(({ call }) => call === undefined);
  const pool = Array.from({ length: 7 }, () => (d.often(0.75) ? ask() : d.pick(opened)));
  return Array.from({ length: 6 + random.upTo(8) }, () => d.pick(pool));
}

/** A rule with words that can be a command. It is no yes, for no rule may give a command that. */
const sound = ({ match, decision }) =>
  match.command === undefined || (WORDS.test(match.command) && decision !== "allow");
const WORDS = /^[a-z][\w -]*(?: \*)?$/;

/** Rules that a configuration takes: with one for commands, no other may allow a command either. */
function configured(random, workspace) {
  const d = dice(random);
  const rules = d.some(6, () => here(anyRule(d), workspace)).filter(sound);
  const strict = rules.some(({ match }) => match.command !== undefined);
  const taken = ({ match, decision }) =>
    !strict || decision !== "allow" || ![undefined, "execute"].includes(match.kind);
  return {
    ...(d.often(0.7) && { default: d.pick(strict ? ["deny", "ask"] : DECISIONS) }),
    ...(d.often(0.9) && { rules: rules.filter(taken) }),
  };
}

/** A rule of the file of standing grants, with what a release or, if it is `careless`, a person wrote beside it. */
function granted(random, workspace, careless) {
  const d = dice(random);
  const match = here(ruleMatch(d), workspace);
  if (careless && d.often(0.1)) return { match, judge: { criterion: "It is harmless." } };
  const rule = {
    match,
    decision: d.pick(careless && d.often(0.1) ? ["always", "", null] : DECISIONS),
    ...(d.often(0.3) && { addedAt: d.pick(careless ? [EARLIER, LATER, "yesterday"] : [EARLIER, LATER]) }),
    ...(d.often(0.2) && { grantedFor: commandLine(d) }),
    ...(d.often(0.2) && {
      expiresAt: d.pick([
        EARLIER,
        LATER,
        LATER,
        ...(careless ? ["2099-01-01", "never", "2099-01-01T00:00:00+02:00"] : []),
      ]),
    }),
    ...(d.often(0.05) && { note: "By hand." }),
  };
  if (!careless && !sound(rule)) delete match.command;
  return rule;
}

/** The version a file needs for what is in it. */
const needed = (rules) =>
  rules.some(({ judge }) => judge) ? 4 : rules.some(({ expiresAt, match }) => expiresAt || match?.command) ? 3 : 1;

function grants(random, workspace) {
  const { chance, pick, upTo } = random;
  const careless = chance(0.25);
  const agents = Object.fromEntries(
    AGENTS.filter(() => chance(0.7)).map((id) => [
      id,
      { rules: Array.from({ length: upTo(4) }, () => granted(random, workspace, careless)) },
    ]),
  );
  const version = needed(Object.values(agents).flatMap(({ rules }) => rules));
  return {
    ...(!(careless && chance(0.2)) && { version: careless && chance(0.3) ? pick([1, 2, 3, 4, 5, "1"]) : version }),
    agents,
  };
}

/** What stands in the file of grants next, from what stands there now. `undefined` leaves it, and `null` removes it. */
function next(random, now, workspace) {
  const { chance, pick, upTo } = random;
  if (chance(0.45)) return undefined;
  if (now === undefined || chance(0.5)) {
    const text = JSON.stringify(grants(random, workspace), undefined, pick([2, 2, undefined, "\t"]));
    return chance(0.12)
      ? pick([text.slice(0, upTo(text.length)), `\ufeff${text}`, `${text}}`, "", "[]", "null"])
      : text;
  }
  if (chance(0.1)) return null;
  // Somebody edits what the daemon wrote.
  let page;
  try {
    page = JSON.parse(now);
  } catch {
    return null;
  }
  for (const agent of Object.values(page?.agents ?? {})) {
    if (!Array.isArray(agent?.rules)) continue;
    if (chance(0.3)) agent.rules.reverse();
    agent.rules = agent.rules.filter(() => chance(0.8));
    for (const one of agent.rules) {
      if (chance(0.2)) one.decision = pick(DECISIONS);
      if (chance(0.15)) one.expiresAt = pick([EARLIER, LATER]);
    }
  }
  page.version = needed(Object.values(page.agents ?? {}).flatMap(({ rules = [] }) => rules));
  return JSON.stringify(page, undefined, 2);
}

export function prepare(workspace, home) {
  const random = seeded(SEED);
  const agents = AGENTS.map((id) => [id, id === "unsaid" ? {} : { permissions: configured(random, workspace) }]);
  asking(
    workspace,
    home,
    (inside) =>
      Object.fromEntries(Array.from({ length: COUNT }, (_, n) => [`made-${n}`, acts(random, inside, workspace)])),
    Object.fromEntries(agents),
  );
}

export async function session({ start: serve, workspace }) {
  const random = seeded(SEED + 0x5eed);
  const { chance, pick, upTo } = random;
  const file = join(workspace, "orrery.permissions.json");
  const text = () => (existsSync(file) ? readFileSync(file, "utf8") : undefined);
  let daemon = await serve();
  let people = player(daemon);

  const change = () => {
    const content = next(random, text(), workspace);
    if (content === undefined) return;
    if (content === null) rmSync(file, { force: true });
    else writeFileSync(file, content);
    daemon.record("the file of grants, by hand", content);
  };

  /** What a person says to a question, most of it sensible. */
  const words = ({ options, standing }) => {
    const { id: optionId } = pick(options.length > 0 ? options : [{ id: "allow" }]);
    if (chance(0.35)) return { optionId };
    const decision = pick(["allow", "deny"]);
    const of = standing?.[chance(0.9) ? decision : "allow"];
    const refs = [of?.ref, ...(of?.broader ?? []).map(({ ref }) => ref)].filter(Boolean);
    const [yes, no] = ["allow", "reject"];
    return {
      optionId: chance(0.8) ? (decision === "allow" ? yes : no) : optionId,
      ...(chance(0.1) && { note: "So it is." }),
      always: {
        decision,
        previewRef: refs.length > 0 && chance(0.95) ? pick(refs) : "stale",
        ...(chance(0.35) && { durationMs: pick([HOUR, HOUR, 24 * HOUR, 0, 1.5, 91 * 24 * HOUR]) }),
      },
    };
  };

  /**
   * The answer counts, but what it gives for good could not be written, so the run is parked. The person mends the file
   * and goes on: the agent asks everything again. The answer to that comes at the end of the run, and stands in a list.
   */
  const mend = async (runId) => {
    const quiet = { quiet: true };
    const soon = () => new Promise((resolve) => setTimeout(resolve, 20));
    const parked = ({ events }) => events.at(-1).type === "run.paused";
    while (!parked(await daemon.must("runs.events", { runId }, quiet))) await soon();
    writeFileSync(file, JSON.stringify({ version: 1, agents: {} }));
    // Whoever drove the run gives it up a moment after that event.
    const resumed = async () => {
      for (;;) {
        const answer = await daemon.call("runs.resume", { runId }, quiet);
        if (answer.error?.code !== "RUN_LEASED") return answer;
        await soon();
      }
    };
    return [resumed()];
  };

  /** One run, each question of which is answered, whatever a wrong answer was told before. */
  const play = async (by, name) => {
    const runId = await people.begin(by, name);
    const going = [];
    const answer = (input, params) =>
      daemon.call("inputs.answer", { requestId: input.id, live: input.live.target, ...params });
    for (const end = Date.now() + 60_000; Date.now() < end; await new Promise((resolve) => setTimeout(resolve, 5))) {
      const { inputs } = await daemon.must("inputs.list", { runId }, { quiet: true });
      const input = inputs.find(({ id }) => !people.seen.has(id));
      if (!input) {
        if (settled(await daemon.must("runs.get", { runId }, { quiet: true }))) break;
        continue;
      }
      people.seen.add(input.id);
      daemon.record("a question", input);
      if (chance(0.08)) change();
      let said = { ok: false };
      for (let tries = 0; tries < 3 && !said.ok && !said.error?.details?.answerRecorded; tries++) {
        const { id: optionId } = input.options[upTo(input.options.length - 1)] ?? { id: "allow" };
        said = await answer(input, tries < 2 ? words(input) : { optionId });
      }
      if (said.error?.details?.answerRecorded) going.push(...(await mend(runId)));
    }
    await people.finish(runId, name);
    for (const resumed of going) daemon.record("the answer to runs.resume", await resumed);
  };

  for (let n = 0; n < COUNT; n++) {
    change();
    if (chance(0.1)) {
      await daemon.stop(pick(["SIGTERM", "SIGKILL"]));
      daemon = await serve();
      people = player(daemon, `after-${n}`);
    }
    await play(pick(AGENTS), `made-${n}`);
    daemon.record("the file of grants", text()?.split("\n"));
    await daemon.call("config.get", { flatSchema: false });
    if (chance(0.3)) {
      const { revision } = (await daemon.must("config.get", { flatSchema: false }, { quiet: true })).permissions;
      await daemon.call("config.set", {
        document: "permissions",
        expectedRevision: chance(0.9) ? revision : "stale",
        text: JSON.stringify(grants(random, workspace), undefined, 2),
        ...(chance(0.3) && { validateOnly: true }),
      });
      daemon.record("the file of grants", text()?.split("\n"));
    }
    if (chance(0.2))
      await daemon.call("permissions.saveJudgedRule", {
        agentId: pick(AGENTS),
        match: here(ruleMatch(dice(random)), workspace),
        criterion: pick(["It is harmless.", " It only reads. ", " "]),
        ...(chance(0.3) && { durationMs: pick([HOUR, 0]) }),
      });
  }
  await daemon.stop();
}
