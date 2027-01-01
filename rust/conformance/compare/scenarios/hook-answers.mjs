/**
 * Every kind of answer to a hook (the `hooks` flag), asked before a step starts: by program and over the web.
 *
 * Where the end of all that a program started cannot be verified, as in most containers, no program's
 * answer is read: each then counts as failed, and only the web's answers tell the two daemons apart.
 */
import { gzipSync } from "node:zlib";
import {
  cut,
  hangs,
  hooked,
  hookedEnv,
  http,
  program,
  runToItsEnd,
  says,
  set,
  trustHooks,
  withWeb,
  writeHooks,
} from "../hooked.mjs";

export const about = "what hooks answer, by program and over the web, well formed and not";
export const env = hookedEnv;

const block = { decision: "block", reason: "Not by web." };
/** What the web answers at `step.pre`, by the name of the hook that asks. */
const ANSWERS = {
  empty: says(),
  "no-content": says("", 204),
  object: says({}),
  continues: says({ decision: "continue", reason: "Fine by me." }),
  blocks: says(block),
  "blocks-barely": says({ decision: "block" }),
  spaced: says('\n { "decision" : "block" , "reason" : "Spaced." }\r\n '),
  twice: says('{"decision":"continue","decision":"block"}'),
  "two-objects": says("{}{}"),
  allows: says({ decision: "allow" }),
  asks: says({ decision: "ask" }),
  "says-more": says({ decision: "continue", more: 1 }),
  "adds-context": says({ context: "Not here." }),
  "no-decision": says({ decision: null }),
  list: says("[]"),
  null: says("null"),
  text: says("fine"),
  mark: says("\uFEFF{}"),
  "not-utf-8": says(Buffer.from([...Buffer.from('{"reason":"'), 0xff, 0xc3, 0x28, ...Buffer.from('"}')])),
  half: says('{"decision":"block","reason":"\\ud800"}'),
  odd: says('{"decision":"block","reason":"A \\u0000 tab\\t, <b>, \\u2028 and \\u202e."}'),
  "long-reason": says({ decision: "block", reason: "r".repeat(2000) }),
  "too-long-reason": says({ decision: "block", reason: "r".repeat(2001) }),
  "reason-only": says({ reason: "For no reason." }),
  accepted: says({}, 202),
  teapot: says(block, 418),
  broken: says("", 500),
  moved: says("", 302, { location: "/continues" }),
  "at-bound": says(`{}${" ".repeat(65_534)}`),
  "over-bound": says(`{}${" ".repeat(65_535)}`),
  zipped: says(gzipSync("{}"), 200, { "content-encoding": "gzip" }),
  slowly: (answer) => {
    answer.writeHead(200).write('{"decision":');
    setTimeout(() => answer.end('"block"}'), 300);
  },
  hangs,
  cut,
  "cut-short": (answer) => {
    answer.writeHead(200, { "content-length": 100 }).write("{}");
    setTimeout(() => answer.socket.destroy(), 50);
  },
};
/** Programs at `step.pre`. Each is told the event on standard input. */
const PROGRAMS = {
  "p-quiet": "cat >/dev/null",
  "p-deaf": "exit 0",
  "p-continues": `cat >/dev/null; echo '{"decision":"continue"}'`,
  "p-blocks": `cat >/dev/null; echo '{"decision":"block","reason":"Not by program."}'`,
  "p-exits-2": "cat >/dev/null; echo 'Because I say so.' >&2; exit 2",
  "p-exits-2-quietly": "exit 2",
  "p-exits-2-with-an-answer": `echo '{"decision":"continue"}'; exit 2`,
  "p-exits-3": "echo broken >&2; exit 3",
  "p-text": "echo fine",
  "p-two": "echo '{}'; echo '{}'",
  "p-allows": `echo '{"decision":"allow"}'`,
  "p-large": "head -c 70000 /dev/zero | tr '\\0' ' '",
  "p-ends-itself": "kill -TERM $$",
  "p-kills-itself": "kill -KILL $$",
  "p-hangs": "sleep 60",
  "p-leaves-a-child": "(sleep 60 </dev/null >/dev/null 2>&1 &); echo '{}'",
  "p-leaves-a-writer": "sleep 60 & echo '{}'",
};

const seconds = (id) => (/hangs/.test(id) ? { timeout: 1 } : {});
/** One workflow for each answer: only its step "it" is asked about, so that one answer decides. */
const workflows = (home) =>
  [
    ...Object.keys(ANSWERS).map((id) => [id, { http: http(id) }]),
    ...Object.keys(PROGRAMS).map((id) => [id, { command: program(home, id) }]),
  ].map(([id, handler]) =>
    hooked(id, { it: set }, [{ id, event: "step.pre", match: { node: "it" }, ...handler, ...seconds(id) }]),
  );

export const prepare = (workspace, home) =>
  writeHooks(workspace, home, { workflows: workflows(home), programs: PROGRAMS });

export const session = (opened) =>
  withWeb(opened, workflows(opened.home), ANSWERS, async (web) => {
    const daemon = await opened.start();
    await trustHooks(daemon);
    for (const id of [...Object.keys(ANSWERS), ...Object.keys(PROGRAMS)]) await runToItsEnd(daemon, id);
    web.tell("everything");
    await daemon.stop();
  });
