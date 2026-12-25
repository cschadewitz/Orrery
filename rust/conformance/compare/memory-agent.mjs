/**
 * An agent over ACP that learns: asked to consolidate a request, it proposes what the seed in its environment makes
 * up from the record it is shown. In any other turn it asks for two permissions, or fails if it is told to. What it was
 * asked is written to the file `TOLD`, one line for each turn, which also numbers its turns.
 */
import { appendFileSync, existsSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { createInterface } from "node:readline";
import { seeded } from "./random.mjs";

const KINDS = ["preference", "convention", "lesson", "person", "rationale", "context"];
const CANDIDATES = /\.orrery\/program\/memory\/[^\s`"')]+\/candidates\.md/;

/** The words of the record's items, and the notes beside it, as the prompt shows them. */
function read(prompt) {
  const [, record = "", notes = ""] =
    /## The request's record\n\n([^]*?)\n\n## Notes Orrery already keeps here\n\n([^]*?)\n\nReconcile/.exec(prompt) ??
    [];
  const items = record
    .split(/\n\n(?=### )/)
    .map((block) => /^### (\S+) · (\S+) · .*\n(?:\(.*\)\n)?([^]*)$/.exec(block))
    .filter(Boolean)
    .map(([, event, kind, text]) => ({ event, kind, text }));
  const kept = [...notes.matchAll(/^- (\S+) \[(\w+)[^\]]*\] (.*)$/gm)].map(([, entry, kind, text]) => ({
    entry,
    kind,
    text,
  }));
  return { items, kept };
}

/** Ways to write a text that is still the same to memory. */
const SAME = [
  (words) => words,
  (words) => words.toUpperCase(),
  (words) => words.toLowerCase(),
  (words) => words.replaceAll(" ", "  "),
  (words) => words.replaceAll(" ", "\n"),
  (words) => words.replace(" ", "\u00a0"),
  (words) => `\ufeff${words}\u2003`,
  (words) => words.replace(/\.?$/, "."),
  (words) => words.replace(/\.$/, ""),
];
/** And ways to write another that looks like it. */
const OTHER = [
  (words) => words.replace(" ", "\u0085"),
  (words) => words.replace(" ", ""),
  (words) => words.replace(/\.?$/, "…"),
  (words) => words.replace(/\.?$/, ".."),
  (words) => words.normalize("NFD"),
  (words) => `"${words}"`,
  (words) => `${words}, except on Windows`,
];
export const reworded = (text, { chance, pick }) => pick(chance(0.8) ? SAME : OTHER)(text);
const bare = (text) => text.replace(/\s+/g, " ").trim().replace(/\.$/, "").toLowerCase();

function candidates(prompt, dice) {
  const { chance, maybe, pick, upTo } = dice;
  const { items, kept } = read(prompt);
  const quote = (text) => {
    const words = [...text];
    const from = upTo(Math.max(0, words.length - 1));
    const part = words.slice(from, from + 1 + upTo(80)).join("");
    return chance(0.9) ? part : reworded(part, dice);
  };
  const cite = () => {
    const { event, kind, text } = pick(items);
    return {
      event: chance(0.97) ? event : "evt_none",
      kind: chance(0.95) ? kind : "human.answered",
      ...(text && chance(0.5) && { quote: chance(0.3) ? text.slice(0, 500) : quote(text).slice(0, 500) }),
    };
  };
  const spoken = items.filter(({ kind, text }) => text && /^(request|human\.answered)$/.test(kind));
  const twice = spoken.filter(({ text }) => spoken.filter((other) => bare(other.text) === bare(text)).length > 1);
  /** What its person said more than once, as they said it: all that `memory.admission: auto` lets in by itself. */
  const repeated = () => {
    const { text } = pick(twice);
    const citations = spoken.filter((other) => bare(other.text) === bare(text));
    return {
      action: "add",
      kind: pick(KINDS),
      text,
      citations: citations.map(({ event, kind }) => ({ event, kind })),
    };
  };
  const make = () => {
    if (twice.length > 0 && chance(0.3)) return repeated();
    const about = spoken.length > 0 && chance(0.8) ? pick(spoken) : pick([...items, ...kept]);
    const same = spoken.filter(({ text }) => bare(text) === bare(about.text));
    const citations = chance(0.8)
      ? (same.length > 0 ? same : [pick(items)]).map(({ event, kind }) => ({ event, kind }))
      : Array.from({ length: chance(0.03) ? 0 : 1 + upTo(2) }, cite);
    const entry = kept.length > 0 && chance(0.9) ? pick(kept).entry : "mem_none";
    const action = kept.length > 0 && chance(0.5) ? pick(["update", "supersede", "confirm", "confirm"]) : "add";
    if (action === "confirm") return { action, entry, citations };
    return {
      action,
      ...(action !== "add" && { entry }),
      kind: pick(KINDS),
      text: reworded(about.text || "Nothing was said.", dice).slice(0, 1_000),
      ...maybe(0.3, () => ({ why: pick(["It was said.", "Seen twice:\n- once\n- again"]) })),
      ...maybe(0.3, () => ({ topic: pick(["style", "package-manager", "a"]) })),
      citations,
    };
  };
  const made = Array.from({ length: chance(0.03) ? 21 : upTo(5) }, make);
  // Notes of one moment are listed by their ids, which are chance: one is proposed, and the others cite nothing there is.
  const proposed = pick(made.filter(({ action }) => action !== "confirm"));
  for (const one of made)
    if (one.action !== "confirm" && one !== proposed) one.citations = [{ event: "evt_none", kind: "request" }];
  if (chance(0.03)) made.push({ action: "add", text: "Without a kind." });
  if (chance(0.03)) made.push({ action: "forget", entry: "mem_none", citations: [cite()] });
  return made;
}

const waiting = new Map();
const send = (message) => process.stdout.write(`${JSON.stringify({ jsonrpc: "2.0", ...message })}\n`);
const ask = (method, params) =>
  new Promise((resolve) => {
    const id = `ask-${waiting.size + 1}`;
    waiting.set(id, resolve);
    send({ id, method, params: { sessionId: "s1", ...params } });
  });

async function turn(prompt) {
  const { TOLD, SEED } = process.env;
  const turns = existsSync(TOLD) ? readFileSync(TOLD, "utf8").split("\n").length : 1;
  appendFileSync(TOLD, `${JSON.stringify(prompt)}\n`);
  const [path] = CANDIDATES.exec(prompt) ?? [];
  if (path) {
    const file = join(process.cwd(), path);
    mkdirSync(dirname(file), { recursive: true });
    const answer = { candidates: candidates(prompt, seeded(Number(SEED) * 1_000 + turns)) };
    writeFileSync(file, `---\n${JSON.stringify(answer)}\n---\nThought about.\n`);
  } else
    for (const title of ["ls", "make"])
      await ask("session/request_permission", {
        toolCall: { toolCallId: title, title, kind: "execute", rawInput: { command: title } },
        options: [
          { optionId: "allow", name: "Allow", kind: "allow_once" },
          { optionId: "reject", name: "Reject", kind: "reject_once" },
        ],
      });
  if (prompt.includes("Fail now.")) return { error: { code: -32603, message: "It was told to fail" } };
  return { result: { stopReason: "end_turn" } };
}

const ANSWERS = {
  initialize: () => ({
    result: { protocolVersion: 1, agentCapabilities: {}, agentInfo: { name: "memory-agent", version: "1.0.0" } },
  }),
  "session/new": () => ({ result: { sessionId: "s1" } }),
  "session/prompt": ({ prompt }) => turn(prompt.map(({ text }) => text).join("")),
};

if (process.argv.includes("--acp"))
  createInterface({ input: process.stdin }).on("line", async (line) => {
    const { id, method, params } = JSON.parse(line);
    if (!method) return waiting.get(id)?.();
    if (id === undefined) return;
    const answer = Object.hasOwn(ANSWERS, method) ? await ANSWERS[method](params) : undefined;
    send({ id, ...(answer ?? { error: { code: -32601, message: "no such method" } }) });
  });
