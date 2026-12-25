/**
 * Plans made up at random: breakdowns with every kind of dependency, risk and decision, registered over each
 * other, dispatched, and changed by hand in any order. `PLANS_SEED=<n>` makes up others, `PLANS=<n>` more.
 */
import { readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";

export const about = "breakdowns, schedules, dispatches and changes by hand, all made up at random";

const [SEED, COUNT] = [Number(process.env.PLANS_SEED ?? 1), Number(process.env.PLANS ?? 8)];

/** The same numbers for both daemons (mulberry32). */
export function seeded(seed) {
  let state = seed >>> 0;
  const random = () => {
    state = (state + 0x6d2b79f5) >>> 0;
    let t = Math.imul(state ^ (state >>> 15), state | 1);
    t ^= t + Math.imul(t ^ (t >>> 7), t | 61);
    return ((t ^ (t >>> 14)) >>> 0) / 2 ** 32;
  };
  const chance = (part) => random() < part;
  const upTo = (max) => Math.floor(random() * (max + 1));
  const pick = (list) => list[Math.floor(random() * list.length)];
  return {
    chance,
    upTo,
    pick,
    some: (list, part) => list.filter(() => chance(part)),
    maybe: (part, fields) => (chance(part) ? fields() : {}),
  };
}

const SLUGS = ["api", "ui", "docs", "db", "auth", "z-last", "a1", "tests"];
const RISKS = ["leak", "delay", "cost", "outage"];
const DECISIONS = ["store", "protocol", "color"];
const LEVELS = ["critical", "high", "normal", "low"];
const RISK_STATUSES = ["open", "mitigating", "mitigated", "accepted", "realized", "closed"];
const ITEM_STATUSES = ["pending", "ready", "in-progress", "blocked", "done", "failed", "cancelled"];
/** Workflows of an item: one that ends well, one that leaves a `sketch`, one that fails. */
const PIECES = ["piece", "piece-sketch", "piece-fails"];

function breakdown({ chance, upTo, pick, some, maybe }, cyclic) {
  const slugs = some(SLUGS, 0.55);
  if (slugs.length === 0) slugs.push(pick(SLUGS));
  const [risks, decisions] = [some(RISKS, 0.5), some(DECISIONS, 0.5)];
  let ahead = cyclic ? 3 : 0;
  const reference = (from) => {
    const others = SLUGS.slice(0, SLUGS.indexOf(from));
    if (ahead > 0 && others.length < SLUGS.length - 1)
      others.push(...SLUGS.slice(SLUGS.indexOf(from) + 1, 2 * ahead--));
    const known = chance(0.95) ? others.filter((slug) => slugs.includes(slug)) : others;
    const key = pick([
      ...known,
      ...known.map((slug) => `${slug}@${pick(["sketch", "sketch", "design"])}`),
      ...decisions.map((name) => `decision:${name}`),
      ...(chance(0.15) ? ["external:legal", "decision:new-one", "nobody"] : []),
    ]);
    if (!key) return [];
    const type = pick(["", "", "", "soft:", "informs:"]);
    const on = `${key.startsWith("external") ? "" : type}${key}${chance(0.15) ? "#build" : ""}`;
    return [chance(0.7) ? on : { on, ...maybe(0.5, () => ({ rationale: "Because." })) }];
  };
  return {
    ...maybe(0.5, () => ({ rationale: "One thing at a time." })),
    items: slugs.map((slug) => ({
      slug,
      title: `The ${slug}${chance(0.2) ? " 🙂 | part" : ""}`,
      ...maybe(0.5, () => ({ description: "What it is.\nTwo lines." })),
      ...maybe(0.4, () => ({ kind: pick(["epic", "feature", "task", "spike"]) })),
      ...maybe(0.5, () => ({ priority: pick(LEVELS) })),
      ...maybe(0.5, () => ({ estimate: pick(["1d", "2h", "3", "S", "XL", "two weeks", "0.5d", ""]) })),
      ...maybe(0.5, () => ({ workflow: pick(PIECES) })),
      ...maybe(0.15, () => ({ parent: pick(slugs) })),
      ...maybe(0.3, () => ({ acceptanceCriteria: ["It works."] })),
      ...maybe(0.4, () => ({ risks: some(chance(0.9) ? risks : RISKS, 0.6) })),
      dependsOn: Array.from({ length: upTo(3) }, () => reference(slug)).flat(),
    })),
    risks: risks.map((key) => ({
      key,
      title: `Risk of ${key}`,
      ...maybe(0.8, () => ({ likelihood: 1 + upTo(4), impact: 1 + upTo(4) })),
      ...maybe(0.3, () => ({ category: pick(["technical", "security", "other"]) })),
      ...maybe(0.3, () => ({ status: pick(RISK_STATUSES) })),
      ...maybe(0.3, () => ({ mitigation: "Take care.", owner: "someone" })),
      affects: some(slugs, 0.3),
      mitigatedBy: some(slugs, 0.2),
    })),
    decisions: decisions.map((key) => {
      const criteria = some(["price", "speed", "ease"], 0.7);
      return {
        key,
        title: `Which ${key}`,
        ...maybe(0.6, () => ({ question: `Which ${key} do we take?` })),
        criteria: criteria.map((name) => ({
          key: name,
          name,
          ...maybe(0.6, () => ({ weight: pick([1, 2, 0.5, 3]) })),
          ...maybe(0.3, () => ({ direction: "minimize" })),
        })),
        options: some(["one", "two", "three"], 0.8).map((name) => ({
          key: name,
          name: `Option ${name}`,
          scores: Object.fromEntries(some(criteria, 0.98).map((criterion) => [criterion, upTo(10)])),
          ...maybe(0.2, () => ({ risks: some(risks, 0.5) })),
        })),
        ...maybe(0.2, () => ({ chosen: pick(["one", "two", "four"]) })),
        blocks: some(slugs, 0.3),
      };
    }),
  };
}

const START = { type: "start" };
const line = (id, nodes, end = { type: "end", outcome: "success" }) => {
  const ids = ["start", ...Object.keys(nodes), "end"];
  return {
    id,
    name: id,
    version: "1",
    start: "start",
    nodes: { start: START, ...nodes, end },
    edges: ids.slice(1).map((to, i) => ({ from: ids[i], to })),
  };
};
const written = (kind, path) => ({
  type: "agent",
  agent: { role: "builder" },
  prompt: `Write ${kind}.`,
  produces: [{ kind, name: kind, path }],
});

/** What each round makes up: a breakdown, the plan it goes into, and what is done to it. */
const random = seeded(SEED);
const PLANS = Math.ceil(COUNT / 2);
const ROUNDS = Array.from({ length: COUNT }, (_, round) => {
  // Where a cycle begins depends on the ids of its items, so a schedule with one is not kept in a run or a file.
  const cyclic = round % PLANS === 0;
  return {
    id: `round-${round}`,
    plan: `made-up-${round % PLANS}`,
    cyclic,
    breakdown: breakdown(random, cyclic),
    dispatch: !cyclic && random.chance(0.7),
    changes: 6 + random.upTo(6),
  };
});
/** How long an item has waited counts for nothing: it is never the same twice. */
const POLICY = {
  strategy: random.pick(["critical-path", "risk-first", "most-dependents", "fifo"]),
  weights: { age: 0, ...random.maybe(0.5, () => ({ risk: random.upTo(4), dependents: random.upTo(4) })) },
  ...random.maybe(0.5, () => ({ riskAppetite: random.pick(["low", "medium", "high", "critical"]) })),
  ...random.maybe(0.3, () => ({ holdAboveAppetite: random.chance(0.5), mitigateFirst: random.chance(0.5) })),
};

export function prepare(workspace) {
  const workflows = [
    line("piece", { note: { type: "set", vars: { done: "=run.id" } } }),
    line("piece-sketch", { write: written("sketch", "made-up/{{ run.id }}/sketch.md") }),
    line("piece-fails", {}, { type: "end", outcome: "failure", message: "It did not work." }),
    ...ROUNDS.map(({ id, plan, cyclic, dispatch }) =>
      line(id, {
        write: written(`breakdown-${id}`, `made-up/{{ run.id }}/breakdown.md`),
        register: { type: "custom:plan-register", artifact: `breakdown-${id}`, plan },
        ...(!cyclic && {
          schedule: { type: "custom:plan-schedule", artifactPath: "made-up/{{ run.id }}/schedule.md" },
        }),
        ...(dispatch && {
          dispatch: {
            type: "custom:plan-dispatch",
            concurrency: 1,
            scope: "request",
            onWaiting: "defer",
            workflow: "piece",
          },
        }),
      }),
    ),
  ];
  const files = workflows.map((definition) => {
    const file = join(workspace, `made-up-${definition.id}.yaml`);
    writeFileSync(file, JSON.stringify(definition, undefined, 2));
    return `  - ${file}\n`;
  });
  const change = (file, edit) => writeFileSync(file, edit(readFileSync(file, "utf8")));
  change(join(workspace, "orrery.config.yaml"), (text) =>
    text
      .replace(/^workflows:\n/m, `workflows:\n${files.join("")}`)
      .replace(/^ {2}policy: \{\}$/m, `  policy: ${JSON.stringify(POLICY)}`),
  );
  const kinds = [
    ["sketch", [{ body: "The sketch." }]],
    ...ROUNDS.map(({ id, breakdown }) => [`breakdown-${id}`, [{ data: breakdown, body: "Made up." }]]),
  ];
  change(join(workspace, "demo-playbook.yaml"), (text) =>
    text.replace(
      /^kinds:\n/m,
      `kinds:\n${kinds.map(([kind, made]) => `  ${kind}: ${JSON.stringify(made)}\n`).join("")}`,
    ),
  );
}

/** What a reader would call an entry: ids made in one millisecond have either order. */
const nameOf = ({ slug, key, fromSlug, target, type }) =>
  slug ?? key ?? [fromSlug, type, target.stage, target.slug ?? target.key ?? target.decisionId].join(" ");
const byName = (entries) => entries.toSorted((a, b) => (nameOf(a) < nameOf(b) ? -1 : nameOf(a) > nameOf(b) ? 1 : 0));
/** A cycle from the first of its items by name. */
const turned = (cycle) => {
  const from = cycle.indexOf(cycle.toSorted()[0]);
  return [...cycle.slice(from), ...cycle.slice(0, from)];
};
/** Those that are ready come in the order of their scores, the others in that of their ids. */
const rankOf = ({ classification, priority }) => (classification === "ready" ? priority.score : classification);
/** An answer with its items by name, and beside them the order of what they are ranked by. */
function steady(value) {
  if (typeof value === "string")
    return value.replace(/(?<=dependency cycle: )\S+(?: -> \S+)+/, (cycle) => {
      const around = turned(cycle.split(" -> ").slice(1));
      return [...around, around[0]].join(" -> ");
    });
  if (Array.isArray(value)) {
    const entries = value.map(steady);
    if (!entries.some((entry) => entry?.slug)) return entries;
    return {
      byName: byName(entries),
      ranks: entries.map(rankOf),
    };
  }
  if (typeof value !== "object" || value === null) return value;
  return Object.fromEntries(
    Object.entries(value).map(([key, below]) => [key, key === "cycles" ? below.map(turned) : steady(below)]),
  );
}
const settled = ({ run }) => ["succeeded", "failed", "cancelled"].includes(run.status);

export async function run(daemon) {
  const { call, must, until } = daemon;
  await call("hello", { protocol: { major: 2, minor: 0 }, client: "compare/1.0.0" });
  const { chance, upTo, pick, some, maybe } = seeded(SEED + 1_000_000);
  const told = async (method, params) => {
    const { asOf: _, ...answer } = await must(method, params, { quiet: true });
    daemon.record(`${method} ${JSON.stringify(params)}, steady`, steady(answer));
  };
  const listed = async (list, params) => {
    const { [list]: entries } = await must(`${list}.list`, params, { quiet: true });
    return byName(entries);
  };

  for (const round of ROUNDS) {
    const { runId } = await must("requests.submit", {
      title: `Request ${round.id}`,
      body: "Made up.",
      workflowId: round.id,
    });
    await until("runs.get", { runId }, settled);
    await call("runs.events", { runId });
    const plan = (await must("plans.list", {}, { quiet: true })).plans.find(({ key }) => key === round.plan);
    if (!plan) continue; // Refused, and the run's events say why.
    const planId = plan.id;

    const show = async () => {
      await call("plan.get", { planId });
      await told("schedule.get", { planId });
      for (const list of ["items", "dependencies", "risks", "decisions"])
        daemon.record(`${round.id}: ${list} by name`, steady(await listed(list, { planId })));
      for (const { slug } of await listed("items", { planId }))
        await told("schedule.explain", { planId, workItemId: slug });
    };
    const changes = {
      async decide() {
        const decision = pick(await listed("decisions", { planId }));
        if (!decision) return;
        const option = pick([...decision.options.map(({ key }) => key), "none"]);
        const key = pick([decision.key, decision.id]);
        await call("decisions.decide", { planId, key, option, ...maybe(0.4, () => ({ rationale: "I say so." })) });
      },
      async reopen() {
        const decision = pick(await listed("decisions", { planId }));
        if (decision) await call("decisions.reopen", { planId, key: decision.key });
      },
      async waive() {
        const dependency = pick(await listed("dependencies", { planId }));
        if (!dependency) return;
        const rationale = maybe(0.5, () => ({ rationale: "Not needed." }));
        await call("dependencies.waive", { planId, dependencyId: dependency.id, ...rationale });
      },
      async risk() {
        const risk = pick(await listed("risks", { planId }));
        if (risk) await call("risks.update", { planId, key: risk.key, status: pick(RISK_STATUSES) });
      },
      async filter() {
        const status = maybe(0.5, () => ({ status: some(ITEM_STATUSES, 0.4) }));
        const text = maybe(0.4, () => ({ text: pick(["THE", "part", "a", "🙂", "none"]) }));
        await told("items.list", { planId, ...status, ...text });
      },
      async journal() {
        const from = maybe(0.7, () => ({ [pick(["after", "before"])]: upTo(30) }));
        const types = maybe(0.3, () => ({ types: ["risk.updated", "decision.resolved", "dependency.resolved"] }));
        await call("journal.list", { planId, ...from, ...types, limit: 1 + upTo(20) });
      },
    };
    await show();
    for (let change = 0; change < round.changes; change++) await changes[pick(Object.keys(changes))]();
    await show();
    if (chance(0.5)) await call("claims.list", {});
  }
}
