// Captured from packages/core/test/coordinator-*.test.ts, by rust/tools/capture.mjs.
import {
  applyCoordinatorEvent,
  coordinatorPurgeBlocker,
  purgeCoordinatorEvents,
  purgedCoordinatorThread,
  reduceCoordinatorThread,
} from "../../../packages/core/src/index.js";
import {
  coordinatorDeadlinePassed,
  coordinatorInstant,
  coordinatorMandateCovers,
  coordinatorPendingFires,
  coordinatorWatchWakes,
} from "../../../packages/core/src/model/coordinator.js";
import { kept } from "../../tools/vectors/kept.mjs";

export const capture = {
  "packages/core/src/coordinator/reduce.ts": {
    reduceCoordinatorThread: "reduce",
    applyCoordinatorEvent: "apply",
    purgedCoordinatorThread: "purged",
  },
  "packages/core/src/coordinator/purge.ts": {
    coordinatorPurgeBlocker: "blocker",
    purgeCoordinatorEvents: "purge",
  },
  "packages/core/src/model/coordinator.ts": {
    coordinatorDeadlinePassed: "deadline",
    coordinatorInstant: "instant",
    coordinatorMandateCovers: "covers",
    coordinatorPendingFires: "pending",
    coordinatorWatchWakes: "wakes",
  },
};

const group = (name, run) => ({ run: (args) => run(...args), cases: kept(import.meta.url, name) });

export default {
  reduce: group("reduce", reduceCoordinatorThread),
  apply: group("apply", applyCoordinatorEvent),
  purged: group("purged", purgedCoordinatorThread),
  blocker: group("blocker", coordinatorPurgeBlocker),
  purge: group("purge", purgeCoordinatorEvents),
  deadline: group("deadline", coordinatorDeadlinePassed),
  instant: group("instant", coordinatorInstant),
  covers: group("covers", coordinatorMandateCovers),
  pending: group("pending", coordinatorPendingFires),
  wakes: group("wakes", coordinatorWatchWakes),
};
