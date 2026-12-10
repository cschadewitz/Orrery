/**
 * The operator page collections over the workspace's agents and plans (#1882, protocol 2.84):
 * `agents`, `plans`, `planItems` and `schedule`, the reads a coordinator needs beside the run
 * collections. Each is a bounded projection of a read the daemon already answers (`agents.list`,
 * `plans.list`, `items.list`, `schedule.get`, `schedule.explain`), never the whole view: no
 * agent command or error text, no plan description, no rationale or prose beyond a title.
 *
 * Paging, cursors and authority stay in `OperatorReadModel`. A collection captures its rows when
 * it opens, and its revision changes whenever what a cursor's offset counts could change, so a
 * cursor never skips or repeats a row.
 */
import { createHmac } from "node:crypto";
import type { PlanService } from "@orrery/engine";
import type { OperatorRow } from "@orrery/protocol";
import type { AgentModel } from "./agent-model.js";
import type { PlanModel } from "./plan-model.js";
import { holds, planAllowed, plansRestricted, type Principal } from "./auth/principal.js";
import { planNotFound } from "./auth/errors.js";
import type { OperatorReadOptions, OperatorSnapshot } from "./operator-read-model.js";

const MAX_WORK_ITEM_IDS = 100;
const MAX_REASONS = 64;
const MAX_REASON_CHARS = 2000;

const digest = (value: unknown) =>
  createHmac("sha256", "operator-workspace-revision").update(JSON.stringify(value)).digest("hex");

/** A snapshot over rows read once; the revision is `revisionOf` the rows, read again to compare. */
async function captured(
  read: () => Promise<OperatorRow[]>,
  revisionOf: (rows: OperatorRow[]) => unknown = (rows) => rows,
): Promise<OperatorSnapshot> {
  const rows = await read();
  return {
    revision: digest(revisionOf(rows)),
    currentRevision: async () => digest(revisionOf(await read())),
    rows: (async function* () {
      yield* rows;
    })(),
  };
}

/** At most `MAX_WORK_ITEM_IDS` ids, and says when there were more. */
function workItems(ids: readonly string[]): Pick<OperatorRow, "workItemIds" | "omitted"> {
  if (!ids.length) return {};
  return {
    workItemIds: ids.slice(0, MAX_WORK_ITEM_IDS),
    ...(ids.length > MAX_WORK_ITEM_IDS ? { omitted: ["more-work-items"] } : {}),
  };
}

function reasons(lines: readonly string[]): Pick<OperatorRow, "reasons"> {
  if (!lines.length) return {};
  return { reasons: lines.slice(0, MAX_REASONS).map((line) => line.slice(0, MAX_REASON_CHARS)) };
}

/**
 * `agents`: each configured agent with its health and open sessions, then one `session-slots`
 * row for the daemon: sessions in use, the cap when one is set, and steps queued for a slot.
 * Health and use move all the time, so the revision covers which agents there are and in what
 * order, which is what a cursor counts; the counts are as of the page.
 */
export function operatorAgentCollections(agents: Pick<AgentModel, "agentsList">): OperatorReadOptions["collections"] {
  return {
    agents: () =>
      captured(
        async () => {
          const list = await agents.agentsList({ pools: false });
          const slots = list.sessionSlots;
          const rows: OperatorRow[] = list.agents.map((agent) => {
            const limit = slots?.limits.agents[agent.id];
            return {
              id: agent.id,
              kind: "agent",
              agentId: agent.id,
              hostId: agent.hostId,
              status: agent.state,
              ...(agent.name ? { text: agent.name } : {}),
              ...(agent.lastSeenAt ? { at: agent.lastSeenAt } : {}),
              ...(agent.lastError ? { errorCode: agent.lastError.code } : {}),
              ...(agent.defaultModel ? { modelId: agent.defaultModel } : {}),
              ...(slots
                ? { counts: { sessions: slots.inUse.agents[agent.id] ?? 0, ...(limit ? { maxSessions: limit } : {}) } }
                : {}),
              omitted: ["command", "error-message"],
            };
          });
          if (slots)
            rows.push({
              id: "session-slots",
              kind: "session-slots",
              counts: {
                sessions: slots.inUse.total,
                queued: slots.queued,
                ...(slots.limits.maxAgentSessions ? { maxSessions: slots.limits.maxAgentSessions } : {}),
              },
            });
          return rows;
        },
        (rows) => rows.map((row) => row.id),
      ),
  };
}

export interface OperatorPlanSource {
  plans: Pick<
    PlanModel,
    "plansList" | "itemsList" | "dependenciesList" | "decisionsList" | "risksList" | "scheduleGet"
  > & {
    scheduleExplain: PlanModel["scheduleExplain"];
    readonly service: Pick<PlanService, "requireItem" | "requirePlan">;
  };
  allowsRun(principal: Principal, runId: string): Promise<boolean>;
}

/**
 * `plans`, `planItems` and `schedule`. They need `plan.read`: over every plan for an unrestricted
 * scope, or, for a scope that names its plans (#366), over those plans only. The plan methods'
 * boundary applies before anything is read: `plans` lists only plans in scope, and a plan out of
 * scope is the same not-found a plan that does not exist gets, by id or by key. A run id still
 * travels only to a caller that may read that run.
 */
export function operatorPlanCollections(source: OperatorPlanSource): OperatorReadOptions["collections"] {
  const { plans } = source;
  const runVisible = (principal: Principal) => async (runId: string) =>
    holds(principal, "runs.read") && (await source.allowsRun(principal, runId));
  /** The plan's id if the principal may see it; otherwise the not-found a missing plan gets. */
  const visiblePlan = async (principal: Principal, idOrKey: string): Promise<string> => {
    const plan = await plans.service.requirePlan(idOrKey);
    if (plansRestricted(principal.scope) && !planAllowed(principal.scope, plan)) throw planNotFound(idOrKey);
    return plan.id;
  };
  return {
    plans: (params, principal) =>
      captured(async () => {
        const { plans: all } = await plans.plansList();
        return all
          .filter((plan) => planAllowed(principal.scope, { id: plan.id, key: plan.key }))
          .filter((plan) => !params.planId || plan.id === params.planId || plan.key === params.planId)
          .map((plan): OperatorRow => ({
            id: plan.id,
            kind: "plan",
            planId: plan.id,
            slug: plan.key,
            text: plan.title,
            status: plan.status,
            counts: plan.counts,
            at: plan.updatedAt,
            omitted: ["description", "policy"],
          }));
      }),
    planItems: (params, principal) =>
      captured(async () => {
        const planId = await visiblePlan(principal, params.planId!);
        const visible = runVisible(principal);
        const upstream = new Map<string, string[]>();
        for (const dependency of (await plans.dependenciesList({ planId })).dependencies)
          if (dependency.target.kind === "work-item")
            upstream.set(dependency.from, [...(upstream.get(dependency.from) ?? []), dependency.target.workItemId]);
        const rows: OperatorRow[] = [];
        for (let offset = 0; ;) {
          const page = await plans.itemsList({ planId, limit: 500, offset });
          for (const item of page.items)
            rows.push({
              id: item.id,
              kind: "plan-item",
              planId,
              workItemId: item.id,
              slug: item.slug,
              text: item.title,
              status: item.status,
              classification: item.classification,
              requestId: item.requestId,
              riskLevel: item.risk.level,
              ...(item.runId && (await visible(item.runId)) ? { runId: item.runId } : {}),
              ...workItems(upstream.get(item.id) ?? []),
              at: item.updatedAt,
            });
          offset += page.items.length;
          if (!page.items.length || offset >= page.total) break;
        }
        for (const decision of (await plans.decisionsList({ planId, status: ["open"] })).decisions)
          rows.push({
            id: decision.id,
            kind: "plan-decision",
            planId,
            slug: decision.key,
            text: decision.title,
            status: decision.status,
            ...workItems(decision.blocks.map((item) => item.id)),
            at: decision.updatedAt,
          });
        for (const risk of (await plans.risksList({ planId })).risks)
          if (risk.open)
            rows.push({
              id: risk.id,
              kind: "plan-risk",
              planId,
              slug: risk.key,
              text: risk.title,
              status: risk.status,
              riskLevel: risk.level,
              ...workItems(risk.affects.map((item) => item.id)),
              at: risk.updatedAt,
            });
        return rows;
      }),
    schedule: (params, principal) =>
      captured(async () => {
        const { schedule } = await plans.scheduleGet({ planId: await visiblePlan(principal, params.planId!) });
        const entry = (e: { workItemId: string; slug: string }, classification: string): OperatorRow => ({
          id: e.workItemId,
          kind: "scheduled-item",
          planId: schedule.planId,
          workItemId: e.workItemId,
          slug: e.slug,
          classification,
        });
        const entries: OperatorRow[] = [
          ...schedule.ready.map((e) => ({ ...entry(e, "ready"), ...reasons(e.reasons) })),
          ...schedule.waiting.map((e) => ({ ...entry(e, "waiting"), ...reasons(e.on) })),
          ...schedule.held.map((e) => ({ ...entry(e, "held"), riskLevel: e.level, ...reasons([e.reason]) })),
          ...schedule.unschedulable.map((e) => ({ ...entry(e, "unschedulable"), ...reasons([e.reason]) })),
        ];
        if (!params.itemId) return entries;
        // One item, with the scheduler's whole account of it, wherever it sits.
        const item = await plans.service.requireItem(schedule.planId, params.itemId);
        const { lines } = await plans.scheduleExplain(
          { planId: schedule.planId, workItemId: item.id },
          runVisible(principal),
        );
        const listed = entries.find((e) => e.workItemId === item.id);
        const settled = (["running", "done", "failed"] as const).find((c) => schedule[c].includes(item.slug));
        return [
          {
            ...entry({ workItemId: item.id, slug: item.slug }, listed?.classification ?? settled ?? "unknown"),
            ...(listed?.riskLevel ? { riskLevel: listed.riskLevel } : {}),
            ...reasons(lines),
          },
        ];
      }),
  };
}
