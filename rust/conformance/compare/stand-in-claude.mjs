/**
 * The stand-in Claude Code of the TypeScript suites, as a program that a scenario's agents run, and what each
 * of them was started with and told.
 */
import { mkdirSync, readdirSync, readFileSync, statSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { needsPosix } from "./systems.mjs";

const STAND_IN = fileURLToPath(
  new URL("../../../packages/agents/test/fixtures/claude-sdk-stand-in.mjs", import.meta.url),
);

const LATE_MS = 120;
const DECIDED_MS = 600;

/**
 * Writes it, and one that is not signed in, into `home`: the paths of both. It plays the script in `home/script`
 * and, where that is empty, its prompt.
 */
export function standInClaude(home) {
  needsPosix("its agent is a script that starts as a program");
  const [transcripts, logs] = [join(home, "transcripts"), join(home, "claude-logs")];
  mkdirSync(transcripts);
  mkdirSync(logs);
  const script = join(home, "script");
  writeFileSync(script, "");
  // Programs of their own, not shell scripts: what a process runs must not change while a daemon reads its image.
  const program = (name, ...script) => {
    const file = join(home, name);
    writeFileSync(file, [`#!${process.execPath}`, ...script, ""].join("\n"), { mode: 0o755 });
    return file;
  };
  const version = 'if (process.argv[2] === "--version") { console.log("2.1.357 (Claude Code)"); process.exit(0); }';
  const signedIn = { loggedIn: true, authMethod: "oauth_token", apiProvider: "firstParty" };
  const claude = program(
    "claude",
    version,
    `if (process.argv[2] === "auth") { console.log(${JSON.stringify(JSON.stringify(signedIn))}); process.exit(0); }`,
    `const { Transform } = require("node:stream");`,
    `const { readFileSync } = require("node:fs");`,
    `const { randomUUID } = require("node:crypto");`,
    `const script = ${JSON.stringify(script)};`,
    `if (readFileSync(script, "utf8")) process.env.STAND_IN_SCRIPT_FILE = script;`,
    `process.env.STAND_IN_INIT_SDK = "1";`,
    `process.env.STAND_IN_TRANSCRIPTS = ${JSON.stringify(transcripts)};`,
    `process.env.STAND_IN_LOG = ${JSON.stringify(`${logs}/`)} + randomUUID() + ".jsonl";`,
    // It hears everything a little late, as a model takes its time, and an answer to what it asked later still:
    // a daemon writes down what it decided while Claude goes on, and a run that ends before that loses the line.
    `const ms = (chunk) => (chunk.includes("control_response") ? ${DECIDED_MS} : ${LATE_MS});`,
    `const late = new Transform({ transform: (chunk, _, done) => setTimeout(done, ms(chunk), undefined, chunk) });`,
    `Object.defineProperty(process, "stdin", { value: process.stdin.pipe(late) });`,
    `import(${JSON.stringify(STAND_IN)});`,
  );
  const signedOut = program("claude-signed-out", version, `console.log('{"loggedIn":false}');`, "process.exit(1);");
  return { claude, signedOut };
}

/** What each Claude Code was started with and told, in the order they started. */
export const logsOf = (home) => {
  const dir = join(home, "claude-logs");
  const files = readdirSync(dir).map((name) => join(dir, name));
  files.sort((a, b) => statSync(a).birthtimeMs - statSync(b).birthtimeMs);
  return files.map((file) => readFileSync(file, "utf8").split("\n").filter(Boolean));
};
const by = (key) => (a, b) => (key(a) < key(b) ? -1 : 1);

/**
 * The same without the ids that the SDK draws for its requests: they are numbered. What the stand-in hears and notes
 * about a server's tools goes last. It asks for them as it starts, so whether the answer or its prompt comes first is
 * a matter of speed, and means nothing: a real Claude Code asks no model before it has them. One that is only looked
 * at, by `agents.ping`, is closed at once, and may not hear of them at all. `rust-daemon` and the variables that chose
 * a daemon are known to differ.
 */
export const told = (lines) => {
  const ids = new Map();
  const entries = lines.map((line) => {
    const entry = JSON.parse(line);
    if (entry.env) {
      for (const name of ["ORRERY_DAEMON_IMPL", "ORRERY_DAEMON_BIN", "ORRERY_PANIC_LOG"]) delete entry.env[name];
      entry.env.ORRERY_INCUBATING = entry.env.ORRERY_INCUBATING?.replace(/,?rust-daemon/, "");
    }
    const id = entry.in?.type === "control_request" && entry.in.request_id;
    if (id) ids.set(id, `request ${ids.size + 1}`);
    if (id) entry.in.request_id = ids.get(id);
    return entry;
  });
  const tools = entries.filter(({ sdkTools }) => sdkTools).sort(by(({ sdkTools }) => sdkTools.server));
  const answers = entries.filter((entry) => entry.in?.type === "control_response").slice(0, tools.length);
  const heard = entries.filter((entry) => !tools.includes(entry) && !answers.includes(entry));
  if (!heard.some((entry) => entry.in?.type === "user")) return heard;
  return [...heard, ...answers.sort(by((entry) => entry.in.response.request_id)), ...tools];
};
