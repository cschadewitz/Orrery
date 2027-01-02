/**
 * What an agent says about its session beside its work: its commands, options, title and usage. A real agent says it
 * when it gets to it, in one order or another, and a step hears it only from when it listens. So whether a run's log
 * has such an update, and where, is up to the agent's speed. This tells whether two plays differ in nothing else.
 *
 * Nothing here makes two plays the same: a daemon plays again then, and all is compared. What no repeat can settle is
 * told apart from a match (`onlyOpenings`). This imports nothing, so that its tests need no build.
 */
const ASIDES = ["available_commands_update", "config_option_update", "session_info_update", "usage_update"];
const kindOf = (event) => (event?.type === "agent.update" ? ASIDES.indexOf(event.payload?.update?.kind) : -1);
const isAside = (event) => kindOf(event) >= 0;
const isEvent = (item) => typeof item?.type === "string" && item.id !== undefined && item.runId !== undefined;

/** `value` with `change` made to each list of a run's events in it. */
function inLists(value, change) {
  if (Array.isArray(value)) return value.some(isEvent) ? change(value) : value.map((item) => inLists(item, change));
  if (!value || typeof value !== "object") return value;
  return Object.fromEntries(Object.entries(value).map(([name, item]) => [name, inLists(item, change)]));
}

/** The lists of a run's events in `steps`. */
export function listsIn(steps) {
  const lists = [];
  for (const { value } of steps) inLists(value, (list) => (lists.push(list.filter(isEvent)), list));
  return lists;
}

const RUN_LOG = /\bruns\/([^/]+)\.jsonl$/;
/**
 * The logs of a play by run, as the runs began: `events`, `notes` and `opened`, which are kept apart (`withNotesApart` in
 * workspace.mjs), and `last`, the number of the last event.
 */
export const logsOf = ({ files }) =>
  files
    .filter(({ step }) => RUN_LOG.test(step))
    .map(({ step, value }) => {
      const events = (value.lines ?? []).filter(isEvent);
      const { notes = [], files: opened = [] } = value;
      const last = events.length + notes.length + opened.length - 1;
      return { step, id: RUN_LOG.exec(step)[1], events, notes, opened, last };
    })
    .filter(({ events }) => events.length > 0)
    .sort((a, b) => (a.events[0].at < b.events[0].at ? -1 : 1));

/** Whether a list has no numbers, or none that say anything: see `withQuestionsLast` in workspace.mjs. */
const isPlain = (events) => events.every(({ seq }) => seq === undefined) || events.every(({ seq }) => seq === 0);
const inSequence = (events) => events.every(({ seq }, i) => seq === events[0].seq + i);

/** The numbers of the asides of each run, where a list has all its events with their numbers: of those that `isOne` is for. */
function numbersOf(play, isOne) {
  const numbers = new Map();
  for (const events of [...logsOf(play).map((log) => log.events), ...listsIn(play.transcript)])
    if (!isPlain(events) && events[0].seq === 0) {
      const all = events.filter(isOne).map(({ seq }) => seq);
      if (all.length >= (numbers.get(events[0].runId)?.length ?? 0)) numbers.set(events[0].runId, all);
    }
  return numbers;
}

/** An event without its number. */
const unnumbered = ({ seq: _, ...event }) => event;
/** Whether an answer and the log say the same of an event, whatever the order of its fields. */
const isSaid = (event, logged) => {
  const fields = (one) => JSON.stringify(Object.entries(unnumbered(one)).sort(([a], [b]) => (a < b ? -1 : 1)));
  return fields(event) === fields(logged);
};

/**
 * Whether a play agrees with itself about its events: every list has them one after the other, an answer has every aside
 * that the log has between the events it shows, as the log has it, and the payload of each aside is there once.
 */
function isSound(play) {
  const logs = new Map(logsOf(play).map((log) => [log.id, log.events]));
  const answers = listsIn(play.transcript);
  if (![...logs.values(), ...answers].every((events) => isPlain(events) || inSequence(events))) return false;
  const told = answers.every((events) => {
    const log = logs.get(events[0].runId) ?? [];
    const shown = new Map(events.map((event) => [event.id, event]));
    const [from, to] = [log.findIndex(({ id }) => shown.has(id)), log.findLastIndex(({ id }) => shown.has(id))];
    const between = log.slice(Math.max(from, 0), to + 1).filter(isAside);
    return between.every((event) => shown.has(event.id) && isSaid(shown.get(event.id), event));
  });
  const sealed = ({ executionPayloadRef: ref, payload }) => {
    const found = play.files.filter(({ step }) => step.endsWith(`/${ref}.payload.json`));
    return found.length === 1 && JSON.stringify(found[0].value).includes(JSON.stringify(payload));
  };
  return (
    told &&
    [...logs.values()]
      .flat()
      .filter(isAside)
      .every((event) => event.executionPayloadRef === undefined || sealed(event))
  );
}

/** The asides of a play by run, step and kind. The ids of runs and steps are drawn, so each goes by its place. */
function groupsOf(play) {
  const groups = new Map();
  logsOf(play).forEach(({ events }, run) => {
    const steps = [...new Set(events.filter((event) => !isAside(event)).map(({ payload }) => payload?.stepRunId))];
    for (const event of events.filter(isAside)) {
      const group = `${run} ${steps.indexOf(event.payload.stepRunId)} ${kindOf(event)}`;
      groups.set(group, [...(groups.get(group) ?? []), event]);
    }
  });
  return groups;
}

/**
 * The ids of the asides that one play has beyond the other's, `[ofLeft, ofRight]`. Only the one that has more of a kind
 * in a step has any there, and those are the ones that the other did not say. So one that says something else is not
 * among them: it stays, and is a difference.
 */
function beyond(left, right, differ) {
  const only = [new Set(), new Set()];
  const alone = (play, event) => ({ ...play, transcript: [{ step: "an aside", value: unnumbered(event) }], files: [] });
  const alike = (a, b) => !differ(alone(left, a), alone(right, b));
  const [ours, theirs] = [groupsOf(left), groupsOf(right)];
  for (const group of new Set([...ours.keys(), ...theirs.keys()])) {
    const [a, b] = [ours.get(group) ?? [], theirs.get(group) ?? []];
    const leftHasFewer = a.length <= b.length;
    const [few, many] = leftHasFewer ? [a, b] : [b, a];
    let found = 0;
    for (const event of many)
      if (found < few.length && (leftHasFewer ? alike(few[found], event) : alike(event, few[found]))) found++;
      else only[leftHasFewer ? 1 : 0].add(event.id);
  }
  return only;
}

/**
 * A play without the asides in `extra` and their payloads, and with its others last in each list, by kind and then as
 * they came. Every other event keeps its own number less that of the asides before it, so one with a wrong number still
 * has a wrong one. Nothing, if a list or a number does not tell how many there were. An aside that `isOne` is not for
 * stays where it is, as every other event.
 */
function evened(play, extra, isOne = isAside) {
  const [numbers, logs] = [numbersOf(play, isOne), new Map(logsOf(play).map((log) => [log.id, log]))];
  let known = true;
  const less = (number, asides) => number - asides.filter((aside) => aside < number).length;
  const last = (list) => {
    const events = list.filter(isEvent);
    const [{ seq, runId }] = events;
    const asides = isPlain(events)
      ? []
      : seq === 0
        ? events.filter(isOne).map((aside) => aside.seq)
        : numbers.get(runId);
    if (!asides || events.some((event) => !isOne(event) && asides.includes(event.seq))) known = false;
    const rest = list.filter((event) => !isOne(event));
    const kept = list.filter((event) => isOne(event) && !extra.has(event.id));
    return [
      ...rest.map((event) => (event.seq === undefined ? event : { ...event, seq: less(event.seq, asides ?? []) })),
      ...ASIDES.flatMap((_, kind) => kept.filter((event) => kindOf(event) === kind)).map(unnumbered),
    ];
  };
  /** The number of a run's last event, in the answer that tells of the run. */
  const counted = ({ step, value }) => {
    const log = logs.get(/"runId":"([^"]+)"/.exec(step)?.[1]);
    const lastSeq = value?.result?.lastSeq;
    const said = log?.events.filter(isOne).length ?? 0;
    if (said === 0 || lastSeq === undefined) return value;
    const asides = numbers.get(log.id);
    if (!asides && lastSeq !== log.last) known = false;
    const without = asides ? less(lastSeq + 1, asides) - 1 : lastSeq - said;
    return { ...value, result: { ...value.result, lastSeq: without } };
  };
  const sealed = new Set(
    [...logs.values()]
      .flatMap(({ events }) => events.filter(({ id }) => extra.has(id)))
      .map((event) => event.executionPayloadRef),
  );
  const { transcript, files } = play;
  const without = {
    ...play,
    transcript: transcript.map(({ step, value }) => ({ step, value: inLists(counted({ step, value }), last) })),
    files: files
      .filter(({ step }) => !sealed.has(/([^/]+)\.payload\.json$/.exec(step)?.[1]))
      .map(({ step, value }) => ({ step, value: inLists(value, last) })),
  };
  return known ? without : undefined;
}

/**
 * Whether two plays that differ would be the same but for where their asides are and for asides that only one of them
 * has. All else must be the same, and so must be what each aside says that both have. `differ` compares two plays in
 * full.
 */
export function onlyAsides(left, right, differ) {
  if (!isSound(left) || !isSound(right)) return false;
  const [ofLeft, ofRight] = beyond(left, right, differ);
  const [a, b] = [evened(left, ofLeft), evened(right, ofRight)];
  return a !== undefined && b !== undefined && !differ(a, b);
}

/**
 * The lists of commands in a run's events that an agent sent as it opened a session, each with the agent's id. Such a list
 * is of the very session that was opened, new and not loaded, in the step that opened it, and it is the first that was
 * heard of it: it comes right behind the start of the first turn, which comes right behind the opening. `known` are the
 * sessions of the runs before, and gets those of this one.
 */
export function openingsIn(events, known = new Set()) {
  return events.flatMap(({ type, payload }, i) => {
    if (type !== "agent.session.opened") return [];
    const { agentId, sessionId, stepRunId, continuity } = payload;
    const isNew = !known.has(sessionId) && continuity?.mode !== "loaded";
    known.add(sessionId);
    const [turn, first] = [events[i + 1], events[i + 2]];
    const isOfIt = (event) => event?.payload?.sessionId === sessionId && event.payload.stepRunId === stepRunId;
    const isOne = isNew && turn?.type === "agent.turn.started" && isOfIt(turn) && kindOf(first) === 0 && isOfIt(first);
    return isOne ? [{ agentId, event: first }] : [];
  });
}
/** Those of a play that one of `agents` sent, by id. */
export function openingsOf(play, agents) {
  const known = new Set();
  const openings = logsOf(play).flatMap(({ events }) => openingsIn(events, known));
  return new Set(openings.filter(({ agentId }) => agents.includes(agentId)).map(({ event }) => event.id));
}

/** No play on GitHub's machines, of eight sessions each, had more than one. Many more are no matter of chance. */
const MOST = 3;

/**
 * How many lists of commands each of two plays has beyond the other's, `[left, right]`, if that is all that differs, and
 * each came as one of `agents` opened a session. OpenCode sends that list right after its answer to `session/new`, and a
 * step listens from a few milliseconds after that answer, with either daemon. Which of the two is first is decided by
 * neither, and playing again only draws lots again. Without these lists and their payloads all else must be the same:
 * every event at its place with its number, every other aside, and a list that both have.
 *
 * That is no match. Nor does it tell whether a daemon ever hears such a list, so whoever excuses two plays for it has to
 * know that from elsewhere: scenarios/acp-openings.mjs.
 */
export function onlyOpenings(left, right, differ, agents) {
  if (!isSound(left) || !isSound(right)) return undefined;
  const extra = beyond(left, right, differ);
  if (extra[0].size + extra[1].size > MOST) return undefined;
  const plays = [left, right].map((play, i) => {
    const openings = openingsOf(play, agents);
    return [...extra[i]].every((id) => openings.has(id)) && evened(play, extra[i], ({ id }) => extra[i].has(id));
  });
  return plays.every(Boolean) && !differ(...plays) ? extra.map(({ size }) => size) : undefined;
}
