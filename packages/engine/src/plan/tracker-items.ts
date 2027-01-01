/**
 * Putting chosen tracker items in a plan (#349, incubating flag `planning-trackers`; ADR 0018).
 *
 * - **Only what is asked for.** The caller names the links. Nothing else enters the plan: what a
 *   chosen item waits for stays outside as an external dependency until it is chosen too.
 * - **As it was read.** The plan item gets the text of the last sync, and a later sync does not change
 *   it. Its text can reach an agent, and in a public tracker anyone can edit an issue afterwards.
 * - **Once.** An item's Request and work item have ids made from the item's key, so choosing it again
 *   finds the work item that is there.
 * - **Never without its blockers.** What an item waits for, as it was last read, is stored before the
 *   work item is (`PlanService.addWorkItem`). A pick that stops before that has added nothing. After
 *   that the item is complete, and no later sync changes what it waits for or which children it has.
 * - **Only the item itself ends a wait for it.** What is not in the plan is named by the tracker's own
 *   identity (`trackerExternalKey`), never by a slug that other work could have.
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
  trackerExternalKey,
  TRACKERS_FLAG,
  WorkItemSchema,
  type DependencyTarget,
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

/** The Request and the work item of a tracker item. The same item always has the same ones. */
const trackerRequestId = (key: string): string => keyedId("req", "tracker-item", key);
const trackerWorkItemId = (key: string): string => keyedId("wi", "tracker-item", key);

/**
 * Add the picked items to the plan. Every item is checked before the first is written. Two calls at
 * once must be kept apart by the caller (`FileTrackerSourceStore.exclusively`).
 *
 * A slug the plan uses for other work is refused, but only as far as this process can see: a plan has
 * no lock across processes, so a daemon that registers the same slug at the same moment is not.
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
  const keys = new Map(input.mappings.map((mapping) => [trackerWorkItemId(mapping.key), mapping.key]));

  /** The work items made from this source's links, in any plan. */
  const items = new Map<string, WorkItem>();
  for (const item of await stores.workItems.list((w) => keys.has(w.id))) items.set(keys.get(item.id)!, item);
  const here = (key: string | undefined) => {
    const item = key === undefined ? undefined : items.get(key);
    return item?.planId === plan.id ? item : undefined;
  };
  const inPlan = new Set((await service.snapshot(plan.id)).items.map((item) => item.slug));

  const picks = [...new Set(input.picked)].map((key) => {
    const mapping = byKey.get(key);
    if (!mapping) throw new OrreryError("PLAN_INVALID", `no tracker item '${key}'`);
    const refuse = (why: string) => new OrreryError("PLAN_INVALID", `${mapping.item.displayId} was not added: ${why}`);
    const known = items.get(key);
    if (known && known.planId !== plan.id) throw refuse("it is in another plan already");
    if (!known) {
      if (mapping.presence !== "present") throw refuse("the tracker no longer has it here");
      if (mapping.unsettled) throw refuse("its newest state is not known; sync again");
      if (mapping.item.state.status !== "open") throw refuse("it is closed");
      if (inPlan.has(mapping.slug)) throw refuse(`the plan has other work called '${mapping.slug}'`);
    }
    return { mapping, added: !known };
  });

  const parentOf = (key: string) => {
    const { parent } = proposePlanItem(byKey.get(key)!, byKey);
    return parent === undefined ? undefined : bySlug.get(parent)!.key;
  };
  /** How many items are above this one. */
  const depth = (key: string) => {
    const above = new Set([key]);
    for (let next = parentOf(key); next !== undefined && !above.has(next); next = parentOf(next)) above.add(next);
    return above.size;
  };

  // Children first: a parent without any in the plan would be work of its own.
  for (const { mapping, added } of [...picks].sort((a, b) => depth(b.mapping.key) - depth(a.mapping.key))) {
    if (added) await add(mapping);
    await finish(mapping);
  }

  const after = await service.snapshot(plan.id);
  return picks.map(({ mapping, added }) => {
    const workItem = after.items.find((item) => item.id === trackerWorkItemId(mapping.key))!;
    const waitsOutside = after.dependencies.flatMap((d) =>
      d.from === workItem.id && d.status === "open" && d.target.kind === "external"
        ? [d.target.description ?? d.target.key]
        : [],
    );
    return { mapping, workItem, added, waitsOutside };
  });

  /** Write the item. Before this nothing in any plan refers to it, and after it the item is complete. */
  async function add(mapping: TrackerMapping): Promise<void> {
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

    const waitsFor = proposal.dependsOn.flatMap((ref): { ref: string; target: DependencyTarget }[] => {
      const target = bySlug.get(ref);
      if (!target) return [{ ref, target: { kind: "external", key: parseDependencyRef(ref).key } }];
      const item = here(target.key);
      if (item) return [{ ref, target: { kind: "work-item", workItemId: item.id } }];
      if (target.item.state.status !== "open") return [];
      // External until exactly that item is picked, which binds it. Its slug is only shown.
      const key = externalKeyOf(target);
      return [{ ref: `external:${key}`, target: { kind: "external", key, description: ref } }];
    });
    const parent = here(parentOf(mapping.key));
    const { slug, title, description, kind, priority } = proposal;
    const item = WorkItemSchema.parse({
      id: trackerWorkItemId(mapping.key),
      requestId: request.id,
      slug,
      title,
      description,
      kind,
      priority,
      dependsOn: waitsFor.map(({ ref }) => ref),
      ...(parent ? { parentId: parent.id } : {}),
      createdAt: now,
      updatedAt: now,
    });
    const targets = waitsFor.map(({ target }) => target);
    // The children that are here cannot name it as their parent before it exists. One wait for each
    // holds it until `finish` has linked that child, and says which they are, whatever is synced since.
    for (const [key, child] of items)
      if (child.planId === plan.id && !child.parentId && parentOf(key) === mapping.key)
        targets.push({ kind: "external", key: `${holdsOf(mapping)}${child.id}`, description: `linking ${child.slug}` });
    items.set(mapping.key, await service.addWorkItem(plan.id, item, targets, origin));
  }

  /** What refers to the item. Each step can be repeated, so picking again completes a pick that stopped. */
  async function finish(mapping: TrackerMapping): Promise<void> {
    const item = items.get(mapping.key)!;
    await service.linkRequest(plan.id, item.requestId, origin);
    for (const { id, from, status, target } of (await service.snapshot(plan.id)).dependencies) {
      if (from !== item.id || status !== "open" || target.kind !== "external") continue;
      if (!target.key.startsWith(holdsOf(mapping))) continue;
      const child = await stores.workItems.get(target.key.slice(holdsOf(mapping).length));
      if (child && !child.parentId) await service.updateWorkItem(child.id, { parentId: item.id }, origin);
      await service.resolveDependency(id, "satisfied", "it is linked", origin);
    }
    await service.bindWaitingFor(plan.id, item, origin, [externalKeyOf(mapping)]);
  }
}

const externalKeyOf = ({ item }: TrackerMapping) => trackerExternalKey({ kind: "item", ref: item.ref });
/** What the keys of its holds begin with. The id of a child's work item follows. */
const holdsOf = (mapping: TrackerMapping) => `${externalKeyOf(mapping)}/sub-issue/`;
