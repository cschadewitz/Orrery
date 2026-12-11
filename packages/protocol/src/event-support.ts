/**
 * Which protocol first carries each event type that was added after 2.0 (#357 review).
 *
 * `runs.events` pages and `event.appended` frames hold `OrreryEvent`s, and a client parses them
 * with the event schema it was built with: a closed union, so a type it has never seen fails
 * the whole page or frame. A client therefore says which protocol it reads events in
 * (`protocol` on `runs.events` and `subscribe`), and a daemon withholds the types that came
 * later. Absent means 2.0, the oldest client of this major. A withheld event keeps its place in
 * the sequence: pages keep their cursors and frames simply skip it, as for artifact events.
 */
import type { ProtocolVersion } from "./version.js";

const BASELINE: ProtocolVersion = { major: 2, minor: 0 };

/** Event types newer than the 2.0 schema, and the version that introduced each. */
export const EVENT_TYPES_SINCE: Readonly<Record<string, ProtocolVersion>> = {
  // An operator's side-effect review of a step attempt (#357).
  "step.effect.reviewed": { major: 2, minor: 5 },
  // Claude's edits in an interrupted step: observed, and restored on request (#1139).
  "agent.file.observed": { major: 2, minor: 63 },
  "step.files.restore.started": { major: 2, minor: 63 },
  "step.files.restored": { major: 2, minor: 63 },
  // A person's live control of a running agent session (#1144, #1181; held Codex branch block).
  "agent.session.controlled": { major: 2, minor: 70 },
  // A mark an agent left on the record (#1401; incubating flag `project-memory`).
  "agent.memory.marked": { major: 2, minor: 16 },
  // Peer messages handed to an agent (#376, #377; incubating flag `peer-collaboration`, the
  // branch's reserved block 2.100-2.105). Ids, counts and mode, never bodies. One type for every
  // mode (`prompt` and `inbox-turn` from workstream B's checkpoint delivery, `steer` from peer
  // steering), so all three are withheld below 2.100; the version is fixed here with the reads.
  "agent.peer.delivered": { major: 2, minor: 100 },
};

/** Whether a client reading events in `reader` (2.0 when absent) can parse an event of `type`. */
export function eventTypeReadable(type: string, reader: ProtocolVersion | undefined = BASELINE): boolean {
  const since = EVENT_TYPES_SINCE[type];
  if (!since) return true;
  return reader.major > since.major || (reader.major === since.major && reader.minor >= since.minor);
}
