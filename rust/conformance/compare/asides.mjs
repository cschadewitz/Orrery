/**
 * What an agent says about its session beside its work: its commands, options, title and usage. A real agent says it
 * when it gets to it, in one order or another, and a step hears it only from when it listens. So whether a run's log
 * has such an update, and where, is up to the agent's speed. This tells whether two plays differ in nothing else.
 *
 * Nothing here makes two plays the same: a daemon plays again then, and all is compared. This imports nothing, so that
 * its tests need no build.
 */
const ASIDES = ["available_commands_update", "config_option_update", "session_info_update", "usage_update"];
const kindOf = (event) => (event?.type === "agent.update" ? ASIDES.indexOf(event.payload?.update?.kind) : -1);
const isAside = (event) => kindOf(event) >= 0;

const RUN_LOG = /\bruns\/([^/]+)\.jsonl$/;
/** The runs of a play, by id, each with the asides in its log. */
const heard = ({ files }) =>
  new Map(
    files
      .filter(({ step }) => RUN_LOG.test(step))
      .map(({ step, value }) => [RUN_LOG.exec(step)[1], (value.lines ?? []).filter(isAside)]),
  );

/** `value` with `change` made to each list of events in it that has an aside. */
function inLists(value, change) {
  if (Array.isArray(value)) return value.some(isAside) ? change(value) : value.map((item) => inLists(item, change));
  if (!value || typeof value !== "object") return value;
  return Object.fromEntries(Object.entries(value).map(([name, item]) => [name, inLists(item, change)]));
}

/** Events with the numbers that `before` had, one after the other. */
const numbered = (events, before) => {
  const numbers = before.map(({ seq }) => seq);
  return events.map((event, i) => (event.seq === undefined ? event : { ...event, seq: numbers[i] }));
};

/** A play whose asides come last in each list, by kind and then as they came. */
export function asidesLast({ transcript, files, ...play }) {
  const last = (events) =>
    numbered(
      [
        ...events.filter((event) => !isAside(event)),
        ...ASIDES.flatMap((_, kind) => events.filter((event) => kindOf(event) === kind)),
      ],
      events,
    );
  const change = (steps) => steps.map(({ step, value }) => ({ step, value: inLists(value, last) }));
  return { ...play, transcript: change(transcript), files: change(files) };
}

/** A play without its asides: not in any list, nor counted in the last number of a run, nor in a file of their own. */
export function withoutAsides({ transcript, files, ...play }) {
  const runs = heard({ files });
  const sealed = new Set([...runs.values()].flat().map((event) => event.executionPayloadRef));
  const without = (events) =>
    numbered(
      events.filter((event) => !isAside(event)),
      events,
    );
  const counted = ({ step, value }) => {
    const said = runs.get(/"runId":"([^"]+)"/.exec(step)?.[1])?.length ?? 0;
    const lastSeq = value?.result?.lastSeq;
    return said > 0 && lastSeq !== undefined
      ? { ...value, result: { ...value.result, lastSeq: lastSeq - said } }
      : value;
  };
  return {
    ...play,
    transcript: transcript.map(({ step, value }) => ({ step, value: inLists(counted({ step, value }), without) })),
    files: files
      .filter(({ step }) => !sealed.has(/([^/]+)\.payload\.json$/.exec(step)?.[1]))
      .map(({ step, value }) => ({ step, value: inLists(value, without) })),
  };
}

/** How many asides of each kind each run of a play has. The ids of runs are drawn, and so is their order. */
const counts = (play) =>
  [...heard(play).values()]
    .map((events) => ASIDES.map((_, kind) => events.filter((event) => kindOf(event) === kind).length).join())
    .sort()
    .join("\n");

/**
 * Whether two plays that differ would be the same but for where their asides are or, if one has more of them than the
 * other, but for its asides. An aside that says something else is a difference like any other. `differ` compares two
 * plays in full.
 */
export const onlyAsides = (left, right, differ) =>
  !differ(asidesLast(left), asidesLast(right)) ||
  (counts(left) !== counts(right) && !differ(withoutAsides(left), withoutAsides(right)));
