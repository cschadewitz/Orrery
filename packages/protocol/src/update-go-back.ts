/**
 * Node-only. Automatic go-back after a failed Windows desktop update (#995), behind the
 * incubating `update-go-back` flag (packages/core/src/features.ts). The design is in
 * docs/UPDATING.md, "Automatic go-back after a failed update".
 *
 * This module holds the parts both halves agree on:
 *
 * - **The flag check**, so the app's main process (which may import only `@orrery/protocol`)
 *   asks the one registry.
 * - **The rollback compatibility contract** this build makes. A go-back reinstalls the previous
 *   version over state this build has opened. This build promises its predecessor can reopen
 *   that state only for the exact {@link RollbackState} values it lists, and only when its
 *   probation start wrote nothing. An empty list means "never go back". The contract is
 *   explicit: an unchanged store epoch on its own establishes nothing (release-compatibility.json
 *   says the same). `release-compatibility.json` carries the same block, and a test holds the
 *   two equal.
 */
import { featureEnabled, type FeatureContext } from "@orrery/core";
import { z } from "zod";

/** The workstream's flag. */
export const UPDATE_GO_BACK_FLAG = "update-go-back";

/** Whether automatic go-back is on in this process. Off unless `ORRERY_INCUBATING` names it. */
export function updateGoBackEnabled(features?: FeatureContext): boolean {
  return featureEnabled(UPDATE_GO_BACK_FLAG, features);
}

/**
 * The formats of the desktop app's own state outside the daemon's store: preferences, the run
 * intents journal and launch history, remote profiles, and the first-run journal. Change it
 * whenever a release writes any of them in a way an older app cannot read back, as
 * `STORE_FORMAT_EPOCH` is changed for the store. A go-back never crosses a change of it.
 */
export const APP_STATE_EPOCH = "app-state-v1";

/** This build's store format: `storeEpoch` in release-compatibility.json (a test holds them equal). */
export const BUILD_STORE_EPOCH = "operator-journals-v4";

/** What a predecessor must match for this build to promise it can reopen the state. */
export const RollbackStateSchema = z.strictObject({
  /** The daemon store's format (`STORE_FORMAT_EPOCH`, `storeEpoch` in release-compatibility.json). */
  storeEpoch: z.string().min(1).max(128),
  /** {@link APP_STATE_EPOCH}. */
  appStateEpoch: z.string().min(1).max(128),
  /**
   * Electron's major version. Chromium keeps its own profile under the app's user data and
   * upgrades its formats when a newer major opens it; an older major is not promised to read
   * them back. So a go-back never crosses an Electron major unless a release lists it.
   */
  electronMajor: z.number().int().positive(),
});
export type RollbackState = z.infer<typeof RollbackStateSchema>;

export const RollbackContractSchema = z.strictObject({
  version: z.literal(1),
  /** Predecessor states this build promises can reopen what it leaves, when it wrote nothing. */
  predecessors: z.array(RollbackStateSchema).max(16),
});
export type RollbackContract = z.infer<typeof RollbackContractSchema>;

/**
 * This build's contract. Promises only its own state: a predecessor with the same store epoch,
 * app-state epoch and Electron major. A release that changes any of them lists nothing older,
 * which is what this does by construction; to promise more, list it here and in
 * release-compatibility.json with the evidence that the older version reads it.
 */
export const ROLLBACK_CONTRACT: RollbackContract = {
  version: 1,
  predecessors: [{ storeEpoch: BUILD_STORE_EPOCH, appStateEpoch: APP_STATE_EPOCH, electronMajor: 45 }],
};

/**
 * The state this running build leaves, as a predecessor records it before an update (#995):
 * `electronVersion` is `process.versions.electron`. Undefined when the version does not parse.
 */
export function ownRollbackState(electronVersion: string | undefined): RollbackState | undefined {
  const major = Number(/^(\d+)\./.exec(electronVersion ?? "")?.[1]);
  const state = { storeEpoch: BUILD_STORE_EPOCH, appStateEpoch: APP_STATE_EPOCH, electronMajor: major };
  return RollbackStateSchema.safeParse(state).success ? state : undefined;
}

/** Whether `contract` promises that `predecessor` can reopen this build's state. Exact match only. */
export function rollbackCompatible(contract: RollbackContract, predecessor: RollbackState): boolean {
  const parsed = RollbackContractSchema.safeParse(contract);
  const state = RollbackStateSchema.safeParse(predecessor);
  if (!parsed.success || !state.success) return false;
  return parsed.data.predecessors.some(
    (entry) =>
      entry.storeEpoch === state.data.storeEpoch &&
      entry.appStateEpoch === state.data.appStateEpoch &&
      entry.electronMajor === state.data.electronMajor,
  );
}
