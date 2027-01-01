/**
 * An ACP agent whose work is graded, and which grades: `node evals-agent.mjs <name>`.
 *
 * As a worker it does what the prompt's `play <word>` says, says what that cost, and signs the file it was asked for
 * with its name. As a judge it finds `judged <word>` in what it is shown and gives that answer. It writes down how
 * often it was asked, and with which model, in `asked.jsonl` of the directory in `EVALS_AGENT_DIR`.
 */
import { appendFileSync, mkdirSync, readdirSync, writeFileSync } from "node:fs";
import { basename, dirname, isAbsolute, join } from "node:path";
import { createInterface } from "node:readline";
import { letGo } from "./asking.mjs";

const name = process.argv[2];
const dir = process.env.EVALS_AGENT_DIR;
const send = (message) => void process.stdout.write(`${JSON.stringify({ jsonrpc: "2.0", ...message })}\n`);
const sessionId = "s1";
const update = (sessionUpdate, more) =>
  send({ method: "session/update", params: { sessionId, update: { sessionUpdate, ...more } } });
const say = (text) => update("agent_message_chunk", { content: { type: "text", text } });
const costs = (amount, currency = "USD") =>
  update("usage_update", { used: 100, size: 1_000, cost: { amount, currency } });

const note = (data, body) => `---\n${JSON.stringify(data)}\n---\n${body}\n`;
/** What a worker does, by the word after `play`. `write` writes the file that the prompt asks for. */
const WORK = {
  good: (write) => (costs(0.25), write(note({ score: 0.9, lines: 12 }, `good work by ${name}, judged pass`))),
  poor: (write) => (costs(0.125), write(note({ score: 0.2, lines: 3 }, `poor work by ${name}, judged fail`))),
  // The run fails: it made nothing.
  nothing: () => costs(0.5),
  // It says nothing of what it cost.
  quiet: (write) => write(note({ score: "high" }, `quiet work by ${name}, judged unsure`)),
  other: (write) => (costs(3, "EUR"), write(`No data at all, by ${name}, judged malformed`)),
  // The first agent does it worse than the others.
  varies: (write) => WORK[name === "first" ? "poor" : "good"](write),
  // What there is in the checkout, and one file more, which nobody else should find there.
  looks: (write) => {
    const files = readdirSync(cwd).filter((file) => !file.startsWith("."));
    writeFileSync(join(cwd, `${name}.txt`), "Left here.\n");
    write(note({ score: files.length }, `good look by ${name} at ${files.sort().join(" and ")}, judged pass`));
  },
  // What a judge is to answer is in the prompt.
  says: (write, prompt) => (costs(0.25), write(note({ score: 1 }, /judged \w+/.exec(prompt)[0]))),
  // What the case gave it, as the prompt has it.
  reads: (write, prompt) =>
    write(note({ score: 1 }, `good reading by ${name}: ${/<<.*>>/s.exec(prompt)?.[0]}, judged pass`)),
  // Until the scenario lets it go.
  waits: async (write) => {
    await letGo(join(dir, "waits"));
    costs(0.25);
    write(note({ score: 0.5 }, `late work by ${name}, judged pass`));
  },
};

const answer = (more) => JSON.stringify({ reason: "It says so.", ...more });
/** What a judge answers, by the word after `judged`. One gives back another end of its turn than `end_turn`. */
const JUDGED = {
  pass: () => say(answer({ verdict: "pass", score: 0.75 })),
  fail: () => say(answer({ verdict: "fail", score: null })),
  unsure: () => say(answer({ verdict: "unsure", score: 0.5 })),
  fenced: () => say(`\`\`\`json\n${answer({ verdict: "pass", score: null })}\n\`\`\`\n`),
  score: () => say(answer({ score: 0.6 })),
  malformed: () => say("It is fine, I think."),
  lines: () => say(answer({ reason: `First\n  second\t${"and so on ".repeat(60)}`, verdict: "fail", score: 0 })),
  tool: () => (
    update("tool_call", { toolCallId: "t1", title: "ls", kind: "execute", status: "in_progress" }),
    say(answer({ verdict: "pass", score: 1 }))
  ),
  refuses: () => "refusal",
  dies: () => process.exit(3),
};

let model = "strict-1";
const configOptions = () => [
  {
    ...{ id: "model", name: "Model", category: "model", type: "select", currentValue: model },
    options: ["strict-1", "mild-1"].map((value) => ({ value, name: value })),
  },
];
let cwd;
let cancelled = () => {};
async function prompted(id, prompt) {
  const isJudge = prompt.includes("You grade the result of one run");
  const word = (isJudge ? /judged (\w+)/ : /play (\w+)/).exec(prompt)?.[1];
  appendFileSync(
    join(dir, "asked.jsonl"),
    `${JSON.stringify({ name, model, as: isJudge ? "judge" : "worker", word })}\n`,
  );
  const stopped = new Promise((resolve) => (cancelled = () => resolve("cancelled")));
  const write = (text) => {
    const file = prompt.split(/[\s`]/).find((one) => isAbsolute(one) && /^(note|review)\.md$/.test(basename(one)));
    mkdirSync(dirname(file), { recursive: true });
    writeFileSync(file, text);
  };
  if (isJudge) costs(0.0625);
  const done = Promise.resolve((isJudge ? JUDGED : WORK)[word]?.(write, prompt)).then((stop) => stop ?? "end_turn");
  send({ id, result: { stopReason: await Promise.race([done, stopped]) } });
}

createInterface({ input: process.stdin }).on("line", (line) => {
  const { id, method, params } = JSON.parse(line);
  switch (method) {
    case "initialize":
      return send({
        id,
        result: { protocolVersion: 1, agentCapabilities: {}, agentInfo: { name: "evals-agent", version: "1.0.0" } },
      });
    case "session/new":
      cwd = params.cwd;
      return send({ id, result: { sessionId, configOptions: configOptions() } });
    case "session/set_config_option":
      model = params.value;
      return send({ id, result: { configOptions: configOptions() } });
    case "session/prompt":
      return void prompted(id, params.prompt.map(({ text }) => text ?? "").join("\n"));
    case "session/cancel":
      return cancelled();
    default:
      if (id !== undefined) send({ id, error: { code: -32601, message: "no such method" } });
  }
});
