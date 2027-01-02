/** The log lines that a daemon writes beside its other work, and their order. Apart, so that its test needs nothing built. */

/**
 * What a daemon finds out beside its other work: where such a line falls among the others, and whether the
 * process was still there to look at, is a matter of speed. So is when an agent that was told to end has not yet,
 * and how far the first of the consolidations made up for at a start is, once all of them were counted.
 */
export const PROCESS_GONE = /the Claude Code this session runs is not one Orrery verified/;
const BESIDE = new RegExp(
  `${PROCESS_GONE.source}|hook \\S+ is not trusted |WARN {2}lifecycle observer failed|claude did not exit|` +
    "WARN {2}memory consolidation deferred requests to a later start",
);

/** That a judge's session is ready is such a line too: it begins while the run goes on. A step's names its run. */
const JUDGE_READY = /Claude Code session ready (?!.*"runId")/;
/** So is what is said of the work that ended runs left on a remote: it is looked for every five seconds (#2606). */
const CLEAN_UP = /work left on a remote by ended runs/;
/**
 * And what the dispatcher of hooks could not do: it looks up an event's run by itself, while that run goes on. How many
 * there are, and of which kind, is still compared.
 */
const DISPATCH = /WARN {2}hook dispatch problem/;
export const isBeside = (line) => [BESIDE, JUDGE_READY, CLEAN_UP, DISPATCH].some((kind) => kind.test(line));

/**
 * Lines beside the rest, by what they say. Of two that say the same, one may name its run and the other have none: which of them
 * came first is a matter of speed too, so they go by the names of their fields, and by the code of what went wrong.
 * All of both is still compared.
 */
export const besideInOrder = (lines) => {
  const said = (line) => (line.line ?? line).replace(/^\S+ /, "");
  const names = (line) =>
    Object.keys(line.fields ?? {})
      .sort()
      .join();
  const code = (line) => String(line.fields?.code ?? "");
  return lines.sort(
    (a, b) => said(a).localeCompare(said(b)) || names(a).localeCompare(names(b)) || code(a).localeCompare(code(b)),
  );
};
