/**
 * The store directories agents write their deliverables into (`.orrery/work/…`,
 * `.orrery/program/…`). Orrery takes no lock there, so a name ending in `.lock` is the agent's
 * own file (`Cargo.lock`, a work item called `bump-yarn.lock`) and is store data (#2429).
 */
export const STORE_AGENT_AREAS = ["work", "program"] as const;

/** Whether a `/`-separated path relative to the store is in one of {@link STORE_AGENT_AREAS}. */
export const inStoreAgentArea = (relative: string): boolean =>
  STORE_AGENT_AREAS.some((area) => relative.startsWith(`${area}/`));
