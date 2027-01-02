/**
 * What the memory benchmark's stand-in model decides (#1388, #1390), apart from how the answer is
 * put on the wire. One decision serves every face of the model: the Messages face the stand-in
 * agent and Claude Code talk to (model.js) and the Responses face Codex talks to (responses.js).
 *
 * It models one thing, the thing the benchmark measures: a model does the right thing when what
 * it needs to know is in front of it, and the obvious thing when it is not. Each request in a
 * task carries a `standIn` script with the phrases the right answer depends on (`knows`), the
 * files of the informed solution and the files of the naive one. The model is shown everything
 * the agent sent (the prompt, a correction, whatever a memory put in context) and writes the
 * informed files only when every phrase is there. So where nothing carries, a preference stated
 * in request 1 is missing in request 3 and the scripted person has to correct it; where it is
 * brought back, the correction never happens.
 *
 * `remember` is what a model that is offered a memory of its own would note down in a request:
 * one line of text. Whether anything is done with it is the face's business, because each agent
 * offers its memory in its own way, and an agent that offers none has nowhere to put it.
 *
 * `slipRate` makes the informed answer fail some of the time, from a generator seeded by the
 * run's seed, the request and the attempt: the same seed slips in the same places, another seed
 * in others. `error` fails the call outright, for testing a run that breaks mid-sequence.
 *
 * Token counts are character counts divided by four, rounded up, with the run's own directory
 * counted as a fixed name: made up, but the same wherever and whenever the run happens.
 */
export const STAND_IN_MODEL = "orrery-memory-bench-stand-in-1";

/** A step's prompt says which step it is in a comment the templates carry. */
const STEP = /<!-- memory-bench step=([a-z-]+) -->/;
/** A deliverable line as Orrery renders it: `- **kind** at `path``. */
const DELIVERABLE = /^- \*\*([A-Za-z0-9_-]+)\*\* at `([^`]+)`/gm;
/**
 * Orrery's own consolidation prompt (templates/memory/consolidate.md, #1402), which carries no
 * step comment: the stand-in proposes nothing there, which is the answer the prompt allows
 * when a request teaches nothing new, and never does a request's work in it.
 */
const CONSOLIDATE = /^You keep Orrery's project memory/m;
/** The work and review templates name the repository the step runs in. */
const REPOSITORY = /repository at `([^`]+)`/;

/** mulberry32: small, seedable, and the same on every platform. */
export function prng(seed) {
  let a = seed >>> 0;
  return () => {
    a = (a + 0x6d2b79f5) >>> 0;
    let t = a;
    t = Math.imul(t ^ (t >>> 15), t | 1);
    t ^= t + Math.imul(t ^ (t >>> 7), t | 61);
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
}

/** The script of one run: `task` is the loaded task, `seed` the run's seed, `root` its directory. */
export function scriptOf({ task, seed, root }) {
  /** How many times each request's work step has been decided, for the slip generator. */
  const attempts = new Map();

  return {
    /** The made-up size of `text`, in tokens. */
    tokens: (text) => Math.ceil((root ? text.replaceAll(root, "<run>") : text).length / 4),
    /** The scripted failure of a request's model calls, or `undefined`. */
    errorOf: (requestIndex) => task.requests[requestIndex]?.standIn?.error,
    /** Whether `prompt` is a step of the benchmark's workflows, and not a call an agent makes on the side. */
    isStep: (prompt) => STEP.test(prompt) || CONSOLIDATE.test(prompt),
    /**
     * What the model does with a step. `prompt` is the step's prompt as Orrery wrote it and
     * `context` everything the model was shown. Returns what it says, the files it writes
     * (`[path, content]`, deliverables included), the repository the step runs in, when the
     * prompt names it, and `notes`: what it would keep in a memory of its own after this step,
     * which is every line the task has it remember that is already in front of it, followed by
     * this request's own. Empty when the step is not the work or the request remembers nothing.
     */
    decide({ requestIndex, prompt, context }) {
      // A task without this request has no work for it: the step's deliverables and no more.
      const request = task.requests[requestIndex];
      const script = request?.standIn ?? {};
      const step = CONSOLIDATE.test(prompt) ? "consolidate" : (STEP.exec(prompt)?.[1] ?? "work");
      const writes = [];
      const notes = [];
      let said = `Stand-in model: ${step}.`;
      if (step === "work" && typeof script.remember === "string") {
        const earlier = task.requests
          .map((request) => request.standIn?.remember)
          .filter((line) => typeof line === "string" && line !== script.remember && context.includes(line));
        notes.push(...new Set(earlier), script.remember);
      }
      if (step === "work" && request) {
        const attempt = (attempts.get(requestIndex) ?? 0) + 1;
        attempts.set(requestIndex, attempt);
        const haystack = context.toLowerCase();
        const knows = (script.knows ?? []).every((phrase) => haystack.includes(String(phrase).toLowerCase()));
        const slipped =
          knows &&
          (script.slipRate ?? 0) > 0 &&
          prng(seed * 7919 + requestIndex * 104729 + attempt)() < script.slipRate;
        const solution = knows && !slipped ? script.informed : (script.naive ?? script.informed);
        said = `Stand-in model: work, ${knows && !slipped ? "informed" : "naive"}.`;
        for (const [file, content] of Object.entries(solution?.files ?? {})) writes.push([file, content]);
      }
      for (const [, kind, file] of prompt.matchAll(DELIVERABLE))
        writes.push([
          file,
          step === "consolidate"
            ? `---\ncandidates: []\n---\n# ${kind}\n\n${said}\n`
            : `---\nstatus: done\n---\n# ${kind}\n\n${said}\n`,
        ]);
      return { said, writes, notes, repository: REPOSITORY.exec(prompt)?.[1] };
    },
  };
}
