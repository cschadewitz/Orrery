/**
 * What is kept of two plays that did not agree where others can read it. A play holds what its daemons drew and what its
 * agents said, so there may be credentials anywhere in it, and no pattern finds them all. So nothing is copied from it:
 * a receipt has numbers and the words below, and says "other" for all else. The same number stands for the same text.
 * The plays themselves stay on the machine, with `--dir`.
 */
import { listsIn, logsOf } from "./asides.mjs";
import { masked } from "./transcript.mjs";

const WORDS = new Set(
  `agent.fs.authorized agent.fs.completed agent.permission agent.session.closed agent.session.opened
  agent.turn.completed agent.turn.started agent.update artifact.recorded child.finished child.spawned
  decision.resolved hook.ran human.answered human.requested loop.iteration revision.recorded run.cancelled
  run.completed run.created run.failed run.paused run.resumed run.started step.cancelled step.completed step.failed
  step.inputs step.scheduled step.started step.waiting vars.set

  agent_message_chunk agent_thought_chunk available_commands_update config_option_update plan session_info_update
  tool_call tool_call_update usage_update

  agents.list agents.ping inputs.answer inputs.list runs.admit runs.cancel runs.events runs.get runs.list
  runs.recovery runs.resume

  at body choice ciphertext cost decision error events executionPayloadRef files first id json kind lastSeq lines
  message notes numbered ok outcome payload reason result runId sealed sensitivityRefs seq sessionId status stderr
  stdout stepRunId stopReason text title toolCallId toolKind type update value`.split(/\s+/),
);
const word = (text) => (WORDS.has(text) ? text : "other");
/** A code that a person types is a number too, and has six digits. */
const isShort = (number) => Number.isSafeInteger(number) && number >= 0 && number < 100_000;
const count = (number) => (isShort(number) ? number : "other");

/** Gives the same number for the same text. */
function numbering() {
  const seen = new Map();
  return (text) => {
    if (!seen.has(text)) seen.set(text, seen.size + 1);
    return seen.get(text);
  };
}

/**
 * What a play did: its answers that tell of runs, and the runs' logs. An event is `11 agent.update usage_update, step 2,
 * says 7`: its number, its kind, which step of the play it is of, and which text it has but for what is new on each run.
 */
function outline({ transcript, files, troubles }, says) {
  const steps = numbering();
  const told = (events) =>
    events.map(({ seq, type, payload }) => {
      const kind = payload?.update?.kind;
      const what = kind === undefined ? word(type) : `${word(type)} ${word(kind)}`;
      const step = payload?.stepRunId === undefined ? "" : `, step ${steps(payload.stepRunId)}`;
      return `${seq === undefined ? "-" : count(seq)} ${what}${step}, says ${says(masked(JSON.stringify([type, payload])))}`;
    });
  const answers = transcript.flatMap(({ step, value }, i) => {
    const [lists, lastSeq] = [listsIn([{ value }]).map(told), value?.result?.lastSeq];
    if (lists.length === 0 && lastSeq === undefined) return [];
    const last = lastSeq === undefined ? {} : { lastSeq: count(lastSeq) };
    return [{ step: i + 1, method: word(step.split(" ")[0]), ...last, lists }];
  });
  const runs = logsOf({ files }).map(({ last, events, notes, opened }) => ({
    last: count(last),
    events: told(events),
    notes: told(notes),
    files: told(opened),
  }));
  return { steps: transcript.length, files: files.length, troubles: troubles.length, answers, runs };
}

/** What each file of a play is, by its name: the log of a run, the payload of an event, or another one. */
function filesOf(play) {
  const known = new Map();
  logsOf(play).forEach(({ step, events, notes, opened }, i) => {
    known.set(step, `the log of run ${i + 1}`);
    for (const [what, list] of Object.entries({ event: events, note: notes, file: opened }))
      list.forEach(({ executionPayloadRef }, at) =>
        known.set(executionPayloadRef, `the payload of ${what} ${at + 1} of run ${i + 1}`),
      );
  });
  return play.files.map(({ step }) => {
    const ref = /([^/]+)\.payload\.json$/.exec(step)?.[1];
    return { step, what: known.get(step) ?? known.get(ref) ?? "another file" };
  });
}

/** The way to a value in an answer or a file, by the names that are known and by the places in lists. */
function wayOf(path) {
  const end = / keys$|\.length \(\d{1,5} and \d{1,5}\), from \[\d{1,5}\]$/.exec(path)?.[0] ?? "";
  const names = path.slice(0, path.length - end.length).split(/(?=[.[])/);
  const known = names.map((name) => (/^\[\d{1,5}\]$/.test(name) ? name : name && `.${word(name.slice(1))}`));
  return `${known.join("")}${end}`;
}

/** Two plays, why they were not taken for the same, and where they differ. */
export function receiptOf({ why, left, right, differences }) {
  const says = numbering();
  const named = [...filesOf(left), ...filesOf(right)].sort((a, b) => b.step.length - a.step.length);
  const places = differences.map(({ path, step, left: a, right: b }) => {
    const file = step === undefined ? named.find((one) => path.startsWith(one.step)) : undefined;
    const from = file?.step ?? left.transcript[step - 1]?.step ?? "";
    const at = path.startsWith(from) ? wayOf(path.slice(from.length)) : "other";
    const areNumbers = /\.(seq|lastSeq|first)$/.test(at) && [a, b].every(isShort);
    return {
      in: file?.what ?? (step === undefined ? "other" : `step ${step}`),
      at,
      ...(areNumbers && { numbers: [a, b] }),
    };
  });
  return { why, differences: places, left: outline(left, says), right: outline(right, says) };
}
