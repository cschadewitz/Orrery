/**
 * Hooks (the `hooks` flag) whose programs every system can start: scripts for Node, and for the shells that this
 * system has. What is held of a program and what counts of its answer is another matter on each: a namespace of
 * its own on Linux, a job on Windows, and nothing on macOS, where none is started. Either daemon says the same.
 */
import { appendFileSync, existsSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { caseWorkflows, hooked, hookedEnv, runToItsEnd, set, trustHooks, withWeb, writeHooks } from "../hooked.mjs";

export const about = "what programs answer that a hook starts on any system, and what they are given";
export const env = hookedEnv;

const NODE = 'const { getBuiltinModule: of } = process, { spawn } = of("node:child_process"), fs = of("node:fs");\n';
/** A script that hears the whole event, and then does `text`. */
const hears = (text = "") => `${NODE}process.stdin.on("end", () => {\n${text}\n}).resume();\n`;
/** One that says `answer`, whose bytes stand in it as base64, so that nothing of them is read as code. */
const says = (answer, then = "") => {
  const bytes = Buffer.from(typeof answer === "string" ? answer : JSON.stringify(answer)).toString("base64");
  return hears(`process.stdout.write(Buffer.from("${bytes}", "base64"));${then}`);
};
/** Leaves a process that lives for a minute. */
const leaves = (options) =>
  `spawn(process.execPath, ["-e", "setTimeout(() => {}, 60_000)"], ${JSON.stringify(options)}).unref();`;

const pre = (js, more) => ({ event: "step.pre", js, ...more });
const CASES = {
  quiet: pre(hears()),
  deaf: pre(""),
  continues: pre(says({ decision: "continue", reason: "Fine by me." })),
  blocks: pre(says({ decision: "block", reason: "Not by \u00e9 \u201cprogram\u201d." })),
  "exits-2": pre(hears('process.stderr.write("Because I say so.\\r\\n"); process.exitCode = 2;')),
  "exits-2-with-an-answer": pre(says({ decision: "continue" }, "process.exitCode = 2;")),
  "exits-3": pre(hears('process.stderr.write("broken"); process.exitCode = 3;')),
  // A process on Windows ends with 32 bits, elsewhere with eight.
  "exits-with-much": pre(hears("process.exit(3_221_225_477);")),
  "exits-below-zero": pre(hears("process.exit(-1);")),
  text: pre(says("fine\r\n")),
  "answer-and-line-end": pre(says('{"decision":"block","reason":"With a line\'s end."}\r\n')),
  two: pre(says("{}\r\n{}\r\n")),
  "not-utf-8": pre(hears("process.stdout.write(Buffer.from([0x7b, 0x22, 0xff, 0x22, 0x7d]));")),
  "at-bound": pre(says(`{}${" ".repeat(65_534)}`)),
  "over-bound": pre(says(`{}${" ".repeat(65_535)}`)),
  "ends-itself": pre(hears('process.kill(process.pid, "SIGTERM"); setInterval(() => {}, 1_000);')),
  "kills-itself": pre(hears('process.kill(process.pid, "SIGKILL"); setInterval(() => {}, 1_000);')),
  hangs: pre(hears("setInterval(() => {}, 1_000);")),
  "leaves-a-child": pre(says({}, leaves({ stdio: "ignore" }))),
  "leaves-a-child-of-its-own": pre(says({}, leaves({ stdio: "ignore", detached: true }))),
  "leaves-a-writer": pre(says({}, leaves({ stdio: ["ignore", "inherit", "ignore"], detached: true }))),
  "lenient-exits-3": pre(hears("process.exitCode = 3;"), { onFailure: "continue" }),
  "prompt-adds": { event: "prompt.pre", js: says({ context: "The program says hello." }) },
  "completing-fails": { event: "step.completing", js: says({ decision: "fail", reason: "It is bad." }) },
  "tool-denies": { event: "tool.pre", js: says({ decision: "deny", reason: "Not that file." }), tool: "allowed" },
};

const blocks = (by) => JSON.stringify({ decision: "block", reason: `By ${by}.` });
/** Scripts for the shells of this system: `[shell, extension, text]`. */
const SHELLS =
  process.platform === "win32"
    ? [
        ["cmd", "cmd", `@echo ${blocks("cmd")}\r\n`],
        ["cmd", "bat", `@echo %~1 %~2>&2\r\n@exit /b 2\r\n`],
        ["powershell", "ps1", `[Console]::Out.Write('${blocks("PowerShell")}')\r\n`],
      ]
    : [
        ["sh", "sh", `echo '${blocks("sh")}'\n`],
        ["bash", "bash", `echo "$1 $2" >&2; exit 2\n`],
      ];
const shellId = ([, extension]) => `by-${extension}`;
const shellFile = (home, [, extension]) => join(home, "hooks", `by shell.${extension}`);

/** What a command line can lose on its way to a program. */
const WORDS = [
  "one",
  "$two",
  "th ree",
  'a "quoted" word',
  "back\\slash\\",
  'both\\"',
  "%PATH%",
  "^&|<>!",
  "\u00e9\u4e2d",
  "*",
];

/** Writes down what it was given, without the name of its scratch directory, which is new each time. */
const sees = (file) =>
  hears(`const own = (text) => text.replaceAll(process.cwd(), "the scratch directory");
const env = Object.entries(process.env).map(([name, value]) => [name, own(value)]).sort();
const seen = { env, cwd: own(process.cwd()), argv0: process.argv0, args: process.argv.slice(1), holds: fs.readdirSync(".") };
fs.writeFileSync(${JSON.stringify(file)}, JSON.stringify(seen));`);

const script = (home, id) => ({ program: join(home, "hooks", `${id}.mjs`), interpreter: process.execPath });

const workflows = (home) => [
  // As for the web, but that a script answers.
  ...caseWorkflows(home, CASES).map((workflow) => ({
    ...workflow,
    hooks: workflow.hooks.map(({ http: _, ...hook }) => ({ ...hook, command: script(home, hook.id) })),
  })),
  ...SHELLS.map((one) =>
    hooked(shellId(one), { it: set }, [
      {
        id: shellId(one),
        event: "step.pre",
        match: { node: "it" },
        command: { program: shellFile(home, one), shell: one[0], args: ["fi rst", "sec\u00e9nd"] },
      },
    ]),
  ),
  hooked("watched", { it: set }, [
    {
      id: "sees",
      event: "run.finished",
      command: { ...script(home, "sees"), args: WORDS },
      env: { PLAIN: "as it is", Mixed: "case", WORD: { secret: "hook-word" } },
    },
    { id: "fails", event: "run.finished", command: script(home, "exits-3") },
  ]),
];

export function prepare(workspace, home) {
  mkdirSync(join(home, "told"));
  writeHooks(workspace, home, { workflows: workflows(home) });
  const scripts = { ...CASES, sees: pre(sees(join(home, "told", "sees.json"))) };
  for (const [id, { js }] of Object.entries(scripts)) writeFileSync(script(home, id).program, js);
  for (const one of SHELLS) writeFileSync(shellFile(home, one), one[2]);
}

const settled = ({ state }) => state !== "pending" && state !== "running";

export const session = (opened) =>
  withWeb(opened, workflows(opened.home), {}, async () => {
    const { home, record } = opened;
    const daemon = await opened.start();
    const { call, until } = daemon;
    await trustHooks(daemon);
    for (const id of Object.keys(CASES)) await runToItsEnd(daemon, id, { log: !CASES[id].tool });
    for (const one of SHELLS) await runToItsEnd(daemon, shellId(one));

    const runId = await runToItsEnd(daemon, "watched");
    const deliveries = (id, done) =>
      until(
        "hooks.deliveries.list",
        { runId, hookRef: `workflow/watched/${id}` },
        (answer) => answer.deliveries.length > 0 && answer.deliveries.every(done),
        30_000,
      );
    await deliveries("sees", settled);
    // Tried again after one second, and then after four, when it is no longer trusted. Where none is started it is over.
    await deliveries("fails", (one) => settled(one) || (one.state === "pending" && one.attempts === 2));
    await call("hooks.revoke", { hookRef: "workflow/watched/fails" });
    await deliveries("fails", settled);
    await trustHooks(daemon, /^(?!workflow\/watched\/fails$)/);
    const file = join(home, "told", "sees.json");
    record("what a program is given", existsSync(file) ? JSON.parse(readFileSync(file, "utf8")) : "it never ran");

    // What an end is worth is told to a client that asks for it, where the daemon knows the question.
    const { events } = (await call("runs.events", { runId }, { quiet: true })).result;
    const recorded = { runId, seq: events.at(-1).seq };
    for (const more of [{}, { assurance: true }]) {
      await call("hooks.deliveries.list", { runId, hookRef: "workflow/watched/sees", ...more });
      for (const id of ["sees", "fails"])
        await call("hooks.test", { hookRef: `workflow/watched/${id}`, recorded, ...more });
    }

    // A program that has changed since it was trusted, back as it was, and one that has gone another way.
    const { program } = script(home, "blocks");
    const before = readFileSync(program);
    appendFileSync(program, "// changed\n");
    await runToItsEnd(daemon, "blocks", { key: "changed" });
    writeFileSync(program, before);
    await runToItsEnd(daemon, "blocks", { key: "as-it-was" });
    await call("hooks.revoke", { hookRef: "workflow/blocks/blocks" });
    await runToItsEnd(daemon, "blocks", { key: "revoked" });
    await daemon.stop();
  });
