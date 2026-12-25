/**
 * Putting chosen tracker items in a plan (#349, incubating flag `planning-trackers`; ADR 0018).
 *
 * - **Only what is asked for.** The caller names the links. Nothing else enters the plan: what a
 *   chosen item waits for stays outside as an external dependency until it is chosen too.
 * - **As it was read.** The plan item gets the text of the last sync, and a later sync does not change
 *   it. Its text can reach an agent, and in a public tracker anyone can edit an issue afterwards.
 * - **Once.** Each item has one Request, whose id is made from the item's key, so choosing it again,
 *   or going on after a crash, finds the work item that is there and only completes it.
 *
 * It starts nothing. The plan's dispatch does.
 */
import {
  featureEnabled,
  keyedId,
  OrreryError,
  parseDependencyRef,
  proposePlanItem,
  RequestSchema,
  TRACKERS_FLAG,
  type FeatureContext,
  type Plan,
  type PlanOrigin,
  type TrackerMapping,
  type WorkItem,
} from "@orrery/core";
import type { Stores } from "@orrery/store";
import type { PlanService } from "./service.js";

export interface TrackerPick {
  mapping: TrackerMapping;
  workItem: WorkItem;
  /** False when it was in the plan already. */
  added: boolean;
  /** What it waits for that is not in this plan: slugs of items not chosen, and work elsewhere. */
  waitsOutside: string[];
}

export interface AddTrackerItemsInput {
  plan: Plan;
  /** Every link of the source, which relations are resolved against. */
  mappings: readonly TrackerMapping[];
  /** The keys of the links to add. */
  picked: Iterable<string>;
  origin: PlanOrigin;
  features?: FeatureContext;
}

/** The Request a tracker item enters a plan under. The same item always has the same one. */
export const trackerRequestId = (key: string): string => keyedId("req", "tracker-item", key);

/**
 * Add the picked items to the plan. Every item is checked before the first is written. Two calls at
 * once must be kept apart by the caller (`FileTrackerSourceStore.exclusively`).
 */
export async function addTrackerItems(
  services: { plan: PlanService; stores: Pick<Stores, "requests" | "workItems"> },
  input: AddTrackerItemsInput,
): Promise<TrackerPick[]> {
  if (!featureEnabled(TRACKERS_FLAG, input.features ?? {}))
    throw new OrreryError("NOT_SUPPORTED", "trackers are off (incubating flag `planning-trackers`)");
  const { stores, plan: service } = services;
  const { plan, origin } = input;
  const byKey = new Map(input.mappings.map((mapping) => [mapping.key, mapping]));
  const bySlug = new Map(input.mappings.map((mapping) => [mapping.slug, mapping]));
  const requests = new Map(input.mappings.map((mapping) => [trackerRequestId(mapping.key), mapping.key]));

  /** The work items made from this source's links, in any plan. */
  const items = new Map<string, WorkItem>();
  for (const item of await stores.workItems.list((w) => requests.has(w.requestId)))
    items.set(requests.get(item.requestId)!, item);
  const inPlan = new Map((await service.snapshot(plan.id)).items.map((item) => [item.slug, item]));

  const picks = [...new Set(input.picked)].map((key) => {
    const mapping = byKey.get(key);
    if (!mapping) throw new OrreryError("PLAN_INVALID", `no tracker item '${key}'`);
    const name = mapping.item.displayId;
    const refuse = (why: string) => new OrreryError("PLAN_INVALID", `${name} was not added: ${why}`);
    const known = items.get(key);
    if (known && known.planId !== plan.id) throw refuse("it is in another plan already");
    if (!known) {
      if (mapping.presence !== "present") throw refuse("the tracker no longer has it here");
      if (mapping.unsettled) throw refuse("its newest state is not known; sync again");
      if (mapping.item.state.status !== "open") throw refuse("it is closed");
      if (inPlan.has(mapping.slug)) throw refuse(`the plan has other work called '${mapping.slug}'`);
    }
    return { mapping, known };
  });

  for (const { mapping, known } of picks) {
    if (known) continue;
    const proposal = proposePlanItem(mapping, byKey);
    const now = service.clock.isoNow();
    const request = RequestSchema.parse({
      id: trackerRequestId(mapping.key),
      title: proposal.title,
      body: proposal.description,
      source: { kind: "issue", url: proposal.source.url, provider: mapping.item.ref.source.provider },
      labels: proposal.labels,
      createdAt: now,
      updatedAt: now,
    });
    await stores.requests.put(request);
    // Everything it waits for is external at first. The plan binds one when an item of that slug is
    // registered, and those that are there already are named by slug.
    const { slug, title, description, kind, priority } = proposal;
    const dependsOn = waitsFor(proposal.dependsOn, plan, bySlug, items);
    const registered = await service.registerWorkItems(
      plan.id,
      { requestId: request.id, items: [{ slug, title, description, kind, priority, dependsOn }] },
      origin,
    );
    items.set(mapping.key, registered.items[0]!);
  }

  // A run that stopped half-way can have left an item without all it waits for.
  const { dependencies } = await service.snapshot(plan.id);
  for (const { mapping, known } of picks) {
    if (!known) continue;
    for (const ref of waitsFor(proposePlanItem(mapping, byKey).dependsOn, plan, bySlug, items)) {
      const { targetKind, key } = parseDependencyRef(ref);
      const target = targetKind === "work-item" ? items.get(bySlug.get(key)!.key)!.id : undefined;
      const there = dependencies.some(
        (d) =>
          d.from === known.id &&
          (target ? d.target.kind === "work-item" && d.target.workItemId === target : isExternal(d.target, key)),
      );
      if (!there) await service.addDependency(plan.id, known.id, ref, origin);
    }
  }

  // Either end of a parent link may have been picked first.
  const picked = new Set(picks.map(({ mapping }) => mapping.key));
  for (const [key, item] of items) {
    const parent = proposePlanItem(byKey.get(key)!, byKey).parent;
    const parentKey = parent && bySlug.get(parent)!.key;
    const parentItem = parentKey && items.get(parentKey);
    if (!parentItem || !(picked.has(key) || picked.has(parentKey))) continue;
    if (item.planId !== plan.id || parentItem.planId !== plan.id || item.parentId) continue;
    items.set(key, await service.updateWorkItem(item.id, { parentId: parentItem.id }, origin));
  }

  const after = await service.snapshot(plan.id);
  return picks.map(({ mapping, known }) => {
    const workItem = items.get(mapping.key)!;
    const waitsOutside = after.dependencies.flatMap((d) =>
      d.from === workItem.id && d.status === "open" && d.target.kind === "external" ? [d.target.key] : [],
    );
    return { mapping, workItem, added: !known, waitsOutside };
  });
}

const isExternal = (target: { kind: string; key?: string }, key: string) =>
  target.kind === "external" && target.key === key;

/**
 * A proposal's dependencies as this plan can hold them: by slug when the item is in this plan, left
 * out when the tracker says it is closed, and external otherwise.
 */
function waitsFor(
  refs: readonly string[],
  plan: Plan,
  bySlug: ReadonlyMap<string, TrackerMapping>,
  items: ReadonlyMap<string, WorkItem>,
): string[] {
  return refs.flatMap((ref) => {
    const target = bySlug.get(ref);
    if (!target) return [ref];
    if (items.get(target.key)?.planId === plan.id) return [ref];
    return target.item.state.status === "closed" ? [] : [`external:${ref}`];
  });
}
