// Planning: whole schedules with their explanations, compact form and diagram, decision matrices, what an artifact's
// front matter says about the plan, and the plan journal in words. A case names only what differs from a plain record.
import {
  compactSchedule,
  computeSchedule,
  evaluateDecisionMatrix,
  explainWorkItem,
  extractPlanSignals,
  extractStructuredData,
  planEventSummary,
  PlanSchema,
  planToMermaid,
  renderDecisionMatrix,
  slugify,
  validateDecisionMatrix,
} from "@orrery/core";

const T = "2026-01-01T00:00:00.000Z";
const NOW = "2026-01-02T00:00:00.000Z";
const stamps = { planId: "plan_1", createdAt: T, updatedAt: T };
const authored = { ...stamps, origin: { kind: "system" } };

const plan = (policy, riskMatrix) =>
  PlanSchema.parse({ id: "plan_1", key: "p", name: "P", createdAt: T, updatedAt: T, policy, riskMatrix });
const item = ([slug, extra]) => ({
  ...stamps,
  id: `wi_${slug}`,
  requestId: "req_1",
  slug,
  title: slug,
  description: "",
  kind: "task",
  acceptanceCriteria: [],
  dependsOn: [],
  priority: "normal",
  produced: {},
  status: "pending",
  ...extra,
});
const dependency = ([from, target, extra], index) => ({
  ...authored,
  id: `dep_${index}`,
  from: `wi_${from}`,
  target,
  type: "blocks",
  requiredBy: "start",
  status: "open",
  ...extra,
});
const risk = ([key, likelihood, impact, extra]) => ({
  ...authored,
  id: `risk_${key}`,
  key,
  title: key,
  description: "",
  category: "technical",
  likelihood,
  impact,
  status: "open",
  triggers: [],
  affects: [],
  mitigatedBy: [],
  ...extra,
});
const decision = ([key, extra]) => ({
  ...authored,
  id: `dec_${key}`,
  key,
  title: `The ${key}`,
  question: "",
  status: "open",
  criteria: [],
  options: [],
  scale: 10,
  consequences: [],
  ...extra,
});

/** A record of `key` now and then. */
const chances = (random) => ({
  pick: (list) => list[Math.floor(random() * list.length)],
  maybe: (key, make, chance = 0.3) => (random() < chance ? { [key]: make() } : {}),
  some: (list, chance = 0.4) => list.filter(() => random() < chance),
});

/** For the recorders of what is built on a schedule: whole records from the parts of a case. */
export const records = ({ own, matrix, items, dependencies, risks, decisions }) => ({
  plan: plan(own, matrix),
  items: items.map(item),
  dependencies: dependencies.map(dependency),
  risks: risks.map(risk),
  decisions: decisions.map(decision),
});

export default {
  schedule: {
    run: (input) => {
      const items = input.items.map(item);
      const dependencies = input.dependencies.map(dependency);
      const decisions = input.decisions.map(decision);
      const schedule = computeSchedule({
        plan: plan(input.own, input.matrix),
        items,
        dependencies,
        risks: input.risks.map(risk),
        decisions,
        now: NOW,
        policy: input.policy,
        running: input.running,
        ...(input.scope ? { inScope: (i) => input.scope.includes(i.slug) } : {}),
      });
      return {
        schedule,
        compact: compactSchedule(schedule, items),
        explained: items.map((i) => explainWorkItem(schedule, items, i.id)),
        mermaid: planToMermaid({ items, dependencies, decisions, title: input.title }),
      };
    },
    *cases({ random }) {
      const { pick, maybe, some } = chances(random);
      const weight = () => pick([0, 0.5, 1, 2.5]);
      const policy = () => ({
        ...maybe("strategy", () => pick(["critical-path", "risk-first", "fifo", "critical-path"]), 0.5),
        ...maybe("weights", () => ({
          ...maybe("criticalPath", weight),
          ...maybe("dependents", weight),
          ...maybe("risk", weight),
          ...maybe("mitigation", weight),
          ...maybe("priority", weight),
          ...maybe("age", weight),
        })),
        ...maybe("concurrency", () => pick([1, 2]), 0.1),
        ...maybe("riskAppetite", () => pick(["low", "medium", "high", "critical"])),
        ...maybe("holdAboveAppetite", () => false, 0.2),
        ...maybe("mitigateFirst", () => false, 0.2),
        ...maybe("orderSoftDependencies", () => false, 0.15),
      });
      for (let n = 0; n < 60; n++) {
        const slugs = ["api", "ui", "docs", "b-2", "B.2", "db", "a", "end"].slice(0, 2 + Math.floor(random() * 7));
        const ids = slugs.map((slug) => `wi_${slug}`);
        const target = () =>
          pick([
            { kind: "work-item", workItemId: pick(ids), ...maybe("stage", () => pick(["spec", "plan"])) },
            { kind: "work-item", workItemId: pick(ids) },
            { kind: "work-item", workItemId: pick([...ids, "wi_gone"]) },
            { kind: "decision", decisionId: pick(["dec_store", "dec_ui", "dec_gone"]) },
            { kind: "external", key: pick(["vendor", "vendor!"]) },
          ]);
        yield {
          input: {
            own: policy(),
            ...maybe("matrix", () => ({ scale: pick([3, 4, 10]) }), 0.2),
            ...maybe("title", () => pick(["", "Plan: one", 'a "b"'])),
            items: slugs.map((slug) => [
              slug,
              {
                ...maybe(
                  "status",
                  () => pick(["ready", "in-progress", "blocked", "done", "failed", "cancelled"]),
                  0.35,
                ),
                ...maybe("estimate", () => pick(["XS", "S", "m", "L", "XL", "3", "0.5", "-1", "big", ""]), 0.6),
                ...maybe("priority", () => pick(["low", "high", "critical"])),
                ...maybe("produced", () => ({ [pick(["spec", "plan"])]: "art_1" })),
                ...maybe("createdAt", () => pick(["2025-12-30T00:00:00.000Z", "2026-01-01T12:00:00Z", "soon"]), 0.4),
              },
            ]),
            dependencies: Array.from({ length: Math.floor(random() * slugs.length * 1.6) }, () => [
              pick(slugs),
              target(),
              {
                ...maybe("type", () => pick(["soft", "informs"])),
                ...maybe("requiredBy", () => pick(["build", "deploy"])),
                ...maybe("status", () => pick(["satisfied", "waived", "failed"]), 0.2),
                ...maybe("resolution", () => "because", 0.2),
              },
            ]),
            risks: some(["leak", "cost", "late"], 0.6).map((key) => [
              key,
              pick([1, 2, 3, 4, 5]),
              pick([1, 2, 3, 4, 5]),
              {
                ...maybe("status", () => pick(["mitigating", "mitigated", "accepted", "realized", "closed"])),
                affects: some(ids),
                mitigatedBy: some(ids, 0.25),
              },
            ]),
            decisions: some(["store", "ui"], 0.8).map((key) => [
              key,
              {
                ...maybe("status", () => pick(["decided", "superseded", "deferred"]), 0.6),
                ...maybe("chosen", () => pick(["sqlite", "a|b", ""]), 0.5),
              },
            ]),
            ...maybe("policy", policy, 0.4),
            ...maybe("running", () => some([...ids, "wi_gone"], 0.3), 0.3),
            ...maybe("scope", () => some(slugs, 0.6), 0.2),
          },
        };
      }
    },
  },
  decision: {
    run: ({ shown, ...matrix }) => {
      const issues = validateDecisionMatrix(matrix);
      if (issues.length) evaluateDecisionMatrix(matrix, T);
      const result = evaluateDecisionMatrix(matrix, T);
      return { result, text: renderDecisionMatrix(shown ?? matrix, result) };
    },
    *cases({ random }) {
      const { pick, maybe, some } = chances(random);
      const matrix = () => {
        const scale = pick([5, 10, 10, 100]);
        const criteria = some(["fit", "cost", "risk", "time"], 0.7).map((key) => ({
          key: random() < 0.04 ? "fit" : key,
          name: `The | ${key}`,
          weight: pick([1, 1, 2, 3, 0.1, 7, 0]),
          direction: pick(["maximize", "minimize"]),
        }));
        const options = some(["a", "b", "c", "d"], 0.8).map((key) => ({
          key,
          name: key === "c" ? "C\nc" : key.toUpperCase(),
          scores: Object.fromEntries(
            criteria
              .filter(() => random() < 0.98)
              .map((c) => [c.key, random() < 0.02 ? scale + 1 : Math.round(random() * scale * 4) / 4]),
          ),
          pros: [],
          cons: [],
          risks: [],
        }));
        return { criteria, options, scale };
      };
      for (let n = 0; n < 120; n++) yield { input: { ...matrix(), ...maybe("shown", matrix, 0.1) } };
    },
  },
  signals: {
    run: ({ kind, data }) => {
      const { risks, decisions, dependencies, issues } = extractPlanSignals({ kind, name: kind, data });
      return { risks, decisions, dependencies, issues };
    },
    *cases({ random }) {
      const { pick, maybe } = chances(random);
      const texts = ["Flaky tests", "", "--", "\u0130stanbul \u00c9t\u00e9", "x".repeat(60), "api", 5, null, true];
      const risk = () =>
        pick([
          () => pick(texts),
          () => ({
            ...maybe("key", () => pick(["pii", "PII", "a-", 5, null]), 0.6),
            ...maybe("title", () => pick(texts), 0.7),
            ...maybe("likelihood", () => pick([1, 5, 0, 1.5, "3"])),
            ...maybe("impact", () => pick([2, 11, null])),
            ...maybe("category", () => pick(["security", "weather"])),
            ...maybe("status", () => pick(["accepted", "gone"])),
            ...maybe("affects", () => pick([["api"], "api", [1]])),
            ...maybe("mitigatedBy", () => pick([["ui"], []])),
            ...maybe("other", () => 1, 0.1),
          }),
          () => ["a", { title: "b" }],
        ])();
      const decided = () =>
        pick([
          () => ({
            ...maybe("key", () => pick(["cache", "Cache", 7]), 0.6),
            ...maybe("title", () => pick(texts), 0.8),
            ...maybe("options", () => pick([[{ key: "redis", name: "Redis" }], [{ key: "redis" }], []]), 0.6),
            ...maybe("criteria", () => pick([[{ key: "fit", name: "Fit" }], [{ key: "fit", weight: -1 }]])),
            ...maybe("chosen", () => pick(["redis", 4])),
            ...maybe("status", () => pick(["decided", "maybe"])),
            ...maybe("scale", () => pick([5, 0])),
          }),
          () => pick(texts),
          () => [1],
        ])();
      const reference = () =>
        pick([
          ...["billing@spec", "soft:a", "decision:", "a b", " informs:external:x#build ", "a@@b", 42, null, [], {}],
          ...[
            { on: "auth", requiredBy: "build" },
            { on: "soft:x", type: "blocks" },
            { on: "a", type: "hard" },
          ],
          ...[{ on: 5 }, { on: "a@spec", stage: "spec", rationale: "r", extra: 1 }, { stage: "x" }],
        ]);
      const list = (make) => () =>
        random() < 0.85 ? Array.from({ length: Math.floor(random() * 4) }, make) : pick([make(), null, "x", { a: 1 }]);
      for (let n = 0; n < 150; n++) {
        const kind = pick(["spec", "spec", "decomposition", "risk-register", "decision-matrix"]);
        const front = {
          ...maybe("risks", list(risk), 0.6),
          ...maybe("decisions", list(decided), 0.4),
          ...maybe("dependencies", list(reference), 0.5),
          ...maybe("discoveredDependencies", list(reference), 0.5),
        };
        const matrix = decided();
        const data =
          kind === "decision-matrix" && typeof matrix === "object" && !Array.isArray(matrix) ? matrix : front;
        yield { input: { kind, data: data ?? {} } };
      }
    },
  },
  // The same from front matter as it is written, with values that JSON has no form for.
  front: {
    run: ({ kind, front }) => {
      const data = extractStructuredData(`---\n${front}\n---\n`);
      const { risks, decisions, dependencies, issues } = extractPlanSignals({ kind, name: kind, data });
      return { risks, decisions, dependencies, issues };
    },
    *cases() {
      const odd = [".nan", ".inf", "-.inf", "!!timestamp 2024-01-01", "!!set {a, b}", "!!omap [a: 1]", "!!binary aGk="];
      for (const value of odd) {
        for (const list of ["risks", "decisions", "dependencies"]) {
          yield { input: { kind: "spec", front: `${list}: [${value}]` } };
          yield { input: { kind: "spec", front: `${list}: ${value}` } };
        }
        yield { input: { kind: "spec", front: `risks: [{title: ${value}, impact: ${value}}]` } };
        yield { input: { kind: "spec", front: `dependencies: ${value}\ndiscoveredDependencies: [a@spec]` } };
        for (const kind of ["risk-register", "decision-matrix", "spec"]) yield { input: { kind, front: value } };
      }
    },
  },
  slug: {
    run: (text) => slugify(text),
    *cases() {
      for (const input of [
        ...[
          "  Where do Sessions live?  ",
          "***",
          "",
          "a",
          "-a-",
          "--a--b--",
          "\u00c9t\u00e9 \u212a \u0130x",
          "\u{1f600}b",
        ],
        ...["a".repeat(47) + " b", "a".repeat(48) + " b", "a ".repeat(40), "\ta\nb"],
      ])
        yield { input };
    },
  },
  journal: {
    run: ({ type, payload }) => planEventSummary({ type, payload }, (id) => `<${id}>`),
    *cases({ random }) {
      const { pick, maybe } = chances(random);
      const text = (value) => () => (random() < 0.85 ? value : pick([null, 5, "", ["a"], { a: 1 }]));
      const fields = {
        workItem: () => pick([{ slug: "api" }, {}, null, "x"]),
        workItemId: text("wi_a"),
        changes: () => pick([{ status: "done", 2: "b", 1: "a" }, null, [], "x"]),
        dependency: () => pick([{ from: "wi_a", target: { kind: "external", key: "x" } }, { from: 1 }, []]),
        dependencyId: text("dep_1"),
        status: text("done"),
        resolution: text("shipped"),
        reason: text("held"),
        risk: () => pick([{ key: "leak" }, {}, 1]),
        riskId: text("risk_1"),
        decision: () => pick([{ key: "store" }, {}]),
        decisionId: text("dec_1"),
        chosen: text("sqlite"),
        decidedBy: text("human"),
        ready: () => pick([["wi_a", "wi_b"], [], ["wi_a", 5], "x"]),
        waiting: () => pick([[1, 2], [], {}]),
        held: () => pick([[{}], null]),
      };
      const TYPES = {
        "work-item.added": ["workItem"],
        "work-item.updated": ["workItemId", "changes"],
        "dependency.added": ["dependency"],
        "dependency.resolved": ["dependencyId", "status", "resolution"],
        "risk.raised": ["risk"],
        "risk.updated": ["riskId", "changes"],
        "decision.opened": ["decision"],
        "decision.resolved": ["decisionId", "chosen", "decidedBy"],
        "schedule.computed": ["ready", "waiting", "held"],
        "dispatch.started": ["workItemId", "status", "reason"],
        "dispatch.finished": ["workItemId", "status", "reason"],
        "dispatch.deferred": ["workItemId", "status", "reason"],
        "plan.created": ["status", "changes"],
      };
      for (const [type, names] of Object.entries(TYPES)) {
        for (const payload of [null, 5, "x", []]) yield { input: { type, payload } };
        for (let n = 0; n < 8; n++) {
          const payload = Object.assign({}, ...names.map((name) => maybe(name, fields[name], 0.8)));
          yield { input: { type, payload } };
        }
      }
    },
  },
};
