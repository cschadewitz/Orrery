/**
 * Which members of a remote pool take no new steps for one run (#1237).
 *
 * A member is draining for a run when the pool's entry lists it under `draining` in the run's
 * own configuration generation or in the current one. A member the run's generation still has
 * but the current configuration no longer lists in that pool (taken out of it, or the pool
 * removed) has left the pool: it counts as draining too, so a run bound to an older generation
 * never sends new work to a host the operator already removed. Steps bound to that member by
 * a receipt are never asked (see the orchestrator), so they still finish there.
 */
type Pools = readonly { id: string; remotes: readonly string[]; draining?: readonly string[] | undefined }[];

export function poolDrainingMembers(id: string, own: Pools | undefined, current: Pools | undefined): string[] {
  const sources = [own, current].filter((pools): pools is Pools => pools !== undefined);
  const draining = new Set(sources.flatMap((pools) => pools.find((p) => p.id === id)?.draining ?? []));
  if (own !== undefined && current !== undefined && own !== current) {
    const now = current.find((p) => p.id === id)?.remotes ?? [];
    for (const member of own.find((p) => p.id === id)?.remotes ?? []) if (!now.includes(member)) draining.add(member);
  }
  return [...draining];
}
