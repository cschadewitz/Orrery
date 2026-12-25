/**
 * Two plays of one case differ in what is a matter of speed or of random ids: which of two runs that began
 * together says something first, and which of two work items made in the same millisecond is listed first. This
 * puts such things in one order, by the keys that the items have in both plays. Everything else stays where it is.
 */

/** For `sort`, by what `key` makes of each. */
const by = (key) => (a, b) => (key(a) < key(b) ? -1 : key(a) > key(b) ? 1 : 0);

/** The branch of each child run and the short name of each work item, by their ids. */
function branchesIn(value, found = new Map()) {
  if (typeof value !== "object" || value === null) return found;
  if (typeof value.childRunId === "string" && typeof value.branch === "string")
    found.set(value.childRunId, value.branch);
  if (/^wi_/.test(value.id) && typeof value.slug === "string") found.set(value.id, value.slug);
  for (const item of Object.values(value)) branchesIn(item, found);
  return found;
}

/** Runs named one after another in a text, such as those that a step waits for, by their branches. */
const listed = (text, branches) =>
  text.replace(/run_\w[\w-]*(?:, ?run_\w[\w-]*)+/g, (list) => {
    const runs = list.split(/, ?/);
    const sorted = runs.every((run) => branches.has(run)) ? runs.sort(by((run) => branches.get(run))) : runs;
    return sorted.join(list.includes(", ") ? ", " : ",");
  });

/**
 * What a daemon logged, run by run: how the runs' lines mix is a matter of speed. Children come by their branches,
 * and the hooks' review, which goes on beside the start, by itself.
 */
function byRun(lines, branches) {
  const field = (text, name) => new RegExp(`"${name}":"([^"]+)"`).exec(text)?.[1];
  const runs = new Map();
  for (const line of lines) {
    // A line with fields is an object by now.
    const text = typeof line === "string" ? line : JSON.stringify(line);
    const child = field(text, "branch") && field(text, "child");
    const review = / hook \S+ is not trusted /.test(text) ? "review" : "";
    const run = child ?? field(text, "runId") ?? review;
    runs.set(run, [...(runs.get(run) ?? []), steady(line, branches)]);
  }
  return [...runs].sort(by(([run]) => branches.get(run) ?? "")).map(([, own]) => own);
}

/** A run's log, with the notes of each child that ran beside another one apart, and without their places in it. */
function byBranch(log) {
  const open = new Set();
  let together = false;
  for (const { type, payload } of log) {
    if (type === "child.spawned") open.add(payload.childRunId);
    if (type === "child.finished") open.delete(payload.childRunId);
    together ||= open.size > 1;
  }
  if (!together) return log;
  const own = new Map(log.map(({ payload }) => [payload?.childRunId, payload?.branch]).filter(([, branch]) => branch));
  const branches = {};
  const rest = [];
  for (const { seq, ...note } of log) {
    const branch = own.get(note.payload?.childRunId);
    if (branch === undefined) rest.push({ seq, ...note });
    else (branches[branch] ??= []).push(note);
  }
  return { rest, branches: Object.entries(branches).sort(by(([branch]) => branch)) };
}

/** Everything that an answer or a document says, with its lists of events, of children and of work items in order. */
function steady(value, branches) {
  if (typeof value === "string") {
    // A preview may be cut in the middle of an id, which names nothing then.
    const text = value.replace(/ \(run run_\w{0,25}$/, " (run …").replace(/\bpid \d+/, "pid <pid>");
    return listed(text, branches);
  }
  if (typeof value !== "object" || value === null) return value;
  if (!Array.isArray(value))
    return Object.fromEntries(Object.entries(value).map(([key, item]) => [key, steady(item, branches)]));
  if (value.length > 1 && value.every((item) => branches.has(item)))
    return value.toSorted(by((run) => branches.get(run)));
  const items = value.map((item) => steady(item, branches));
  for (const key of ["branch", "slug"])
    if (items.every((item) => typeof item?.[key] === "string")) return items.sort(by((item) => item[key]));
  return items.some((item) => item?.type === "child.spawned") ? byBranch(items.filter(Boolean)) : items;
}

/** The lines of a log about items side by side: what the agents were asked, what they wrote, what became of the items. */
function byItem({ lines, ...value }, branches) {
  const itemOf = (line) => {
    const text = JSON.stringify(line);
    const [run] = /"workItemId":"\w+/.exec(text) ?? /\brun_\w[\w-]*/.exec(text) ?? [];
    return branches.get(run?.replace('"workItemId":"', ""));
  };
  // Their places in the log go with the order.
  const items = lines
    .filter(itemOf)
    .sort(by(itemOf))
    .map((line) => ({ ...line, seq: undefined }));
  return { ...value, lines: lines.map((line) => steady(itemOf(line) ? items.shift() : line, branches)) };
}

/** Git's index has the times of the files, and its logs have seconds. Neither says what a run did. */
const gitLog = ({ lines, ...value }) => ({
  ...value,
  lines: lines.map((line) => line.replace(/> \d+ /, "> <seconds> ")),
});

/** The steps and the files of a play as another play of the same case may be compared with it. */
export function inOrder(transcript, files) {
  const branches = branchesIn([transcript, files]);
  return {
    transcript: transcript.map(({ step, value }) =>
      step.startsWith("stopped by ")
        ? { step, value: { ...value, stderr: byRun(value.stderr, branches) } }
        : { step, value: steady(value, branches) },
    ),
    files: files
      // Whether the sweep over the retry keys had begun when the daemon ended is a matter of speed too.
      .filter(({ step }) => !/\/admission-retries\/cursor\.json$|\/\.git\/(.+\/)?index$/.test(step))
      .map(({ step, value }) => {
        const name = step.replace(/(\.store-writers\/)\d+\./, "$1<pid>.");
        if (/\/\.git\/(.+\/)?logs\/.*[^/]$/.test(step)) return { step: name, value: gitLog(value) };
        if (/[ /](artifacts\/index|agent\/[\w-]+|plans\/\w+)\.jsonl$/.test(step))
          return { step: name, value: byItem(value, branches) };
        return { step: name, value: steady(value, branches) };
      }),
  };
}
