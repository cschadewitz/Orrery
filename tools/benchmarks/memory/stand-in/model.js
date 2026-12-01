/**
 * The memory benchmark's stand-in model (#1388): a deterministic answer to every model call, so
 * a benchmark run can be repeated exactly and costs nothing.
 *
 * It models one thing, the thing the benchmark measures: a model does the right thing when what
 * it needs to know is in front of it, and the obvious thing when it is not. Each request in a
 * task carries a `standIn` script with the phrases the right answer depends on (`knows`), the
 * files of the informed solution and the files of the naive one. The stand-in reads everything
 * the agent sent (the prompt, a correction, whatever a memory arm put in context) and writes
 * the informed files only when every phrase is there. So under an arm that carries nothing, a
 * preference stated in request 1 is missing in request 3 and the scripted person has to correct
 * it; under an arm that brings it back, the correction never happens.
 *
 * `slipRate` makes the informed answer fail some of the time, from a generator seeded by the
 * run's seed, the request and the attempt: the same seed slips in the same places, another seed
 * in others. `error` fails the call outright, for testing a run that breaks mid-sequence.
 *
 * It answers in the Anthropic Messages shape (non-streaming) with the two tools of the stand-in
 * agent. Token counts are the character counts divided by four, rounded up, with the run's own
 * directory counted as a fixed name: made up, but the same wherever and whenever the run happens.
 */
export const STAND_IN_MODEL = "orca-memory-bench-stand-in-1";

/** A step's prompt says which step it is in a comment the templates carry. */
const STEP = /<!-- memory-bench step=([a-z-]+) -->/;
/** A deliverable line as ORCA renders it: `- **kind** at `path``. */
const DELIVERABLE = /^- \*\*([A-Za-z0-9_-]+)\*\* at `([^`]+)`/gm;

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

function textOf(content) {
  if (typeof content === "string") return content;
  return (content ?? [])
    .map((block) => {
      if (block.type === "text") return block.text ?? "";
      if (block.type === "tool_result") return typeof block.content === "string" ? block.content : "";
      if (block.type === "tool_use") return JSON.stringify(block.input ?? {});
      return "";
    })
    .join("\n");
}

/**
 * The stand-in backend for the model gateway. `task` is the loaded task, `seed` the run's seed
 * and `root` the run's directory.
 * `handle` gets the gateway's view of one call and returns the HTTP answer with its usage.
 */
export function standInModel({ task, seed, root }) {
  /** How many times each request's work step has been decided, for the slip generator. */
  const attempts = new Map();
  const tokens = (text) => Math.ceil((root ? text.replaceAll(root, "<run>") : text).length / 4);

  return {
    name: "stand-in",
    handle({ requestIndex, path, body }) {
      if (path !== "/v1/messages") return { status: 404, body: { type: "error", error: { message: "not found" } } };
      const messages = Array.isArray(body?.messages) ? body.messages : [];
      const system = typeof body?.system === "string" ? body.system : textOf(body?.system);
      const context = [system, ...messages.filter((m) => m.role === "user").map((m) => textOf(m.content))].join("\n");
      const inputTokens = tokens([system, ...messages.map((m) => textOf(m.content))].join("\n"));
      const script = task.requests[requestIndex]?.standIn ?? {};
      if (script.error)
        return { status: 500, body: { type: "error", error: { type: "api_error", message: String(script.error) } } };

      const answer = (content, stopReason) => {
        const outputTokens = tokens(textOf(content));
        return {
          status: 200,
          model: STAND_IN_MODEL,
          usage: { input: inputTokens, output: outputTokens },
          body: {
            id: `msg_stand_in_${requestIndex}_${messages.length}`,
            type: "message",
            role: "assistant",
            model: STAND_IN_MODEL,
            content,
            stop_reason: stopReason,
            stop_sequence: null,
            usage: { input_tokens: inputTokens, output_tokens: outputTokens },
          },
        };
      };

      const last = messages.at(-1);
      const afterTools = Array.isArray(last?.content) && last.content.some((block) => block.type === "tool_result");
      if (afterTools) return answer([{ type: "text", text: "Done." }], "end_turn");

      const prompt = textOf(messages.find((m) => m.role === "user")?.content);
      const step = STEP.exec(prompt)?.[1] ?? "work";
      const writes = [];
      let said = `Stand-in model: ${step}.`;
      if (step === "work") {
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
        writes.push([file, `---\nstatus: done\n---\n# ${kind}\n\n${said}\n`]);
      if (writes.length === 0) return answer([{ type: "text", text: said }], "end_turn");
      return answer(
        [
          { type: "text", text: said },
          ...writes.map(([file, content], i) => ({
            type: "tool_use",
            id: `toolu_stand_in_${requestIndex}_${messages.length}_${i}`,
            name: "write_file",
            input: { path: file, content },
          })),
        ],
        "tool_use",
      );
    },
  };
}
