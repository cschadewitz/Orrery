/**
 * Agent-designed UI, the data half (#1968, incubating flag `agent-ui`; ADR 0014): what a data
 * source's resolver is given and what it answers.
 *
 * A resolver never reads a store or a read model. The only way it reaches data is `invoke`: a
 * call to a daemon method through the guarded method table, as the caller, on the caller's own
 * invocation. Whatever that call may not see, the resolver never has.
 */
import type { UiGroupsData, UiRecordData, UiRowsData } from "@orrery/protocol";

/**
 * Call a daemon method through the guarded table as the viewer. It throws what a direct call
 * throws: `AUTH_FORBIDDEN` for a permission the caller lacks, the method's own not-found for an
 * object outside the caller's scope.
 */
export type UiDataInvoke = (method: string, params: Record<string, unknown>) => Promise<unknown>;

export interface UiDataEnv {
  readonly invoke: UiDataInvoke;
  /** The daemon's clock: what a relative window (`createdWithin`) is resolved against. */
  readonly now: () => Date;
}

/** A binding's validated query: the source's own strict params, and the row limit it asked for. */
export interface UiDataRequest {
  readonly params: Readonly<Record<string, unknown>>;
  /** Rows to answer, already clamped to the source's bounds. Absent for a source with no rows. */
  readonly limit: number;
}

/** What a resolver answers: the shapes its source declares, and when the daemon read them. */
export interface UiDataAnswer {
  rows?: UiRowsData;
  record?: UiRecordData;
  groups?: UiGroupsData;
  asOf: string;
}

export interface UiDataResolver {
  /**
   * The daemon methods the resolver calls, and no others. The first is the one its catalog entry
   * names (`UI_DATA_SOURCES[id].method`); a test holds every one to a row in `OPERATIONS`.
   */
  readonly methods: readonly [string, ...string[]];
  resolve(request: UiDataRequest, env: UiDataEnv): Promise<UiDataAnswer>;
}
