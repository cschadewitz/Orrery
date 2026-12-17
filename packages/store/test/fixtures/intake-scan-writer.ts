/**
 * One intake scan in its own process, for intake-payloads-crash.test.ts: `<storeDir> <stop>`.
 * It journals two reviews (payload, then record, each) and then writes the scan's checkpoint.
 * `<stop>` names the boundary where it SIGKILLs itself: `after-payload` (the first payload is
 * synced, its record is not written), `after-record` (both records, no checkpoint),
 * `after-checkpoint`, or `none`. A SIGKILL runs no catch or finally, so the store holds exactly
 * what a crash there leaves.
 */
import { jsonlIntakeJournal, observeWithPayload, ProtectedIntakePayloadStore } from "../../src/index.js";
import { SCAN, scanCheckpoint, scanObservation } from "./intake-scan.js";

const [dir, stop] = process.argv.slice(2) as [string, string];
// Windows has no signals to send oneself: exit there, which runs no catch or finally either.
const die = () => (process.platform === "win32" ? process.exit(87) : process.kill(process.pid, "SIGKILL"));

const stores = { journal: jsonlIntakeJournal(dir), payloads: new ProtectedIntakePayloadStore(dir) };
for (const [i, review] of SCAN.entries()) {
  if (stop === "after-payload" && i === 0) {
    await stores.payloads.put(review.repositoryId, review.payload);
    die();
  }
  await observeWithPayload(stores, scanObservation(review), review.payload);
}
if (stop === "after-record") die();
const generation = (await stores.journal.checkpoint(SCAN[0].repositoryId))?.generation ?? 0;
await stores.journal.writeCheckpoint(scanCheckpoint(), generation);
if (stop === "after-checkpoint") die();
process.stdout.write("done");
