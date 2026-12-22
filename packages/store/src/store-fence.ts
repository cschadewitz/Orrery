/**
 * Running a one-time change of a workspace's files with its store closed to everyone else.
 *
 * Looking at the registered writers is not enough: another process could start between the look
 * and the change. So this uses the same terms as a metadata switch (store-writers.ts): under the
 * format lock, it announces itself first and looks second. A writer from this Orrery or an
 * earlier one that has the registry (0.8 on) is then either seen here, or sees the announcement
 * and is refused (`SWITCHING`).
 */
import { join } from "node:path";
import { OrreryError } from "@orrery/core";
import { withFileLock } from "./file-lock.js";
import { STORE_FORMAT_LOCK } from "./store-format-lock.js";
import { activeStoreSwitch, beginStoreSwitch, liveStoreWriters } from "./store-writers.js";

/**
 * Run `change` while no other process has `storeDir` open or can open it. Refused with
 * `STORE_FORMAT` (`reason: "BUSY"`), `change` not run, when one has. The caller has not
 * registered itself yet. `change` waits for the lock, so it looks again at what is left to do.
 */
export async function withStoreFenced<T>(
  storeDir: string,
  appVersion: string,
  change: (stillHeld: () => Promise<void>) => Promise<T>,
): Promise<T> {
  return withFileLock(join(storeDir, STORE_FORMAT_LOCK), async (stillHeld) => {
    const active = activeStoreSwitch(storeDir);
    const busy = (who: string) =>
      new OrreryError(
        "STORE_FORMAT",
        `This workspace's files have to be updated once, but ${who} has its store open (${storeDir}). Stop it and start again. Nothing was changed.`,
        { reason: "BUSY", storeDir },
      );
    if (active) throw busy(`process ${active.pid} on ${active.host}`);
    const announcement = beginStoreSwitch(storeDir, appVersion);
    try {
      const [writer] = liveStoreWriters(storeDir);
      if (writer) throw busy(`${writer.purpose} ${writer.pid} on ${writer.host} (version ${writer.appVersion})`);
      return await change(stillHeld);
    } finally {
      announcement.end();
    }
  });
}
