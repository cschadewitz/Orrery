// What the plan steps write for people: schedule.md, and a decision as the decide loop and its template see it. The
// plans are those of core/plan.rec.mjs, with a matrix behind some decisions.
import { compactSchedule, computeSchedule, evaluateDecisionMatrix } from "@orrery/core";
import { decisionView, renderScheduleMarkdown } from "../../../packages/engine/src/plan/executors.ts";
import planning, { records } from "../core/plan.rec.mjs";

const NOW = "2026-01-02T00:00:00.000Z";

export default {
  markdown: {
    run: (snapshot) => {
      const schedule = computeSchedule({ ...snapshot, now: NOW });
      const slugs = new Map(snapshot.items.map((item) => [item.id, item.slug]));
      return {
        text: renderScheduleMarkdown(schedule, snapshot, compactSchedule(schedule, snapshot.items)),
        decisions: snapshot.decisions.map((decision) => decisionView(decision, snapshot.dependencies, slugs)),
      };
    },
    *cases({ random }) {
      const pick = (list) => list[Math.floor(random() * list.length)];
      const maybe = (key, make) => (random() < 0.4 ? { [key]: make() } : {});
      for (const { input } of planning.schedule.cases({ random })) {
        const snapshot = records(input);
        for (const decision of snapshot.decisions) {
          Object.assign(decision, {
            ...maybe("question", () => pick(["Which one?", "Which\n\none?"])),
            ...maybe("context", () => "It has to last."),
            ...maybe("rationale", () => pick(["It is simpler.", ""])),
            ...maybe("dueBy", () => NOW),
          });
          if (random() < 0.6) {
            decision.criteria = [
              { key: "fit", name: "Fit", weight: pick([1, 2.5]), direction: "maximize" },
              { key: "cost", name: "Cost | run", weight: 1, direction: "minimize" },
            ];
            decision.options = ["sqlite", "a|b"].map((key) => ({
              key,
              name: `Use ${key}`,
              ...maybe("description", () => "As it is"),
              scores: { fit: pick([1, 5, 9.5]), cost: pick([2, 8]) },
              pros: [],
              cons: [],
              risks: [],
            }));
            if (random() < 0.8) decision.result = evaluateDecisionMatrix(decision, NOW);
          }
        }
        for (const risk of snapshot.risks)
          Object.assign(
            risk,
            maybe("mitigation", () => pick(["Test it", "a | b"])),
          );
        yield { input: snapshot };
      }
    },
  },
};
