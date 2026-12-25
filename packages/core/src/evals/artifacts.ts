/** Which artifact a grader's `artifact` names (#2467): one rule for every grader, the judge included. */
import type { Artifact } from "../model/artifact.js";

type Named = Pick<Artifact, "name" | "kind" | "version" | "createdAt">;

/** The newest version of each name, as a run's own expressions see them. */
export function newestEvalArtifacts<T extends Named>(artifacts: readonly T[]): Map<string, T> {
  const newest = new Map<string, T>();
  for (const a of artifacts) {
    const held = newest.get(a.name);
    if (!held || held.version < a.version || (held.version === a.version && held.createdAt < a.createdAt))
      newest.set(a.name, a);
  }
  return newest;
}

/** The artifact called `name`, or when none is, the most recently made one of that kind. */
export function findEvalArtifact<T extends Named>(artifacts: readonly T[], name: string): T | undefined {
  const newest = newestEvalArtifacts(artifacts);
  let found = newest.get(name);
  if (!found)
    for (const a of newest.values()) if (a.kind === name && (!found || found.createdAt < a.createdAt)) found = a;
  return found;
}
