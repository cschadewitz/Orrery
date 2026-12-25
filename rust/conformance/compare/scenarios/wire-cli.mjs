/**
 * The command line beside a daemon that serves: `orrery coordinator`, by who asks. The other `wire-cli-*`
 * scenarios take `commandsOf` from here. What a command refuses by itself, before it asks a daemon, is not here:
 * the command line is the same beside both daemons.
 */
import { spawn } from "node:child_process";
import { writeFileSync } from "node:fs";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { everyFeature } from "../features.mjs";
import { credentialsOf } from "./wire-auth.mjs";
import { prepare as withAgent } from "./wire-coordinator.mjs";

export const about = "orrery coordinator against a daemon: a thread typed into, listed, stopped, closed and exported";
export const env = everyFeature;
export const prepare = withAgent;

const CLI = fileURLToPath(new URL("../../../../packages/cli/dist/main.js", import.meta.url));

/** What a command prints, line by line, so that times in the middle of a line are compared too. */
const wordsOf = (text) => text.split("\n").filter(Boolean);

/** The first id of a kind in what was printed. */
export const idIn = (text, kind) => new RegExp(`${kind}_[0-9A-Z]{26}`).exec(text)?.[0];

/** The commands of one daemon's person: `line` runs one and records it, `typed` types into it or interrupts it. */
export function commandsOf(daemon, cli) {
  const url = daemon.url.href.replace(/\/$/, "");
  const at = (token) => ({ ...env, ORRERY_DAEMON_URL: url, ...(token && { ORRERY_DAEMON_TOKEN: token }) });
  const line = (args, { as, more } = {}) => cli(args, { ...at(as), ...more });
  const typed = async (step, args, { input = "", as, interrupt, by = at(as), printed = (text) => text } = {}) => {
    const child = spawn(process.execPath, [CLI, ...args, "--cwd", daemon.workspace], {
      cwd: daemon.workspace,
      env: { PATH: process.env.PATH, LANG: "C.UTF-8", HOME: daemon.home, ...by },
      stdio: ["pipe", "pipe", "pipe"],
    });
    let [out, err] = ["", ""];
    child.stdout.setEncoding("utf8").on("data", (text) => (out += text));
    child.stderr.setEncoding("utf8").on("data", (text) => (err += text));
    const ended = new Promise((resolve) => child.once("close", (code, signal) => resolve({ code, signal })));
    child.stdin.end(input);
    if (interrupt) {
      await interrupt();
      child.kill("SIGINT");
    }
    const timer = setTimeout(() => child.kill("SIGKILL"), 60_000);
    const end = await ended;
    clearTimeout(timer);
    daemon.record(step, { ...end, stdout: wordsOf(printed(out)), stderr: wordsOf(err) });
    return out;
  };
  return { line, typed };
}

export async function session({ start, home, cli }) {
  let daemon = await start();
  const { typed } = commandsOf(daemon, cli);
  let { line } = commandsOf(daemon, cli);
  const { issue } = credentialsOf(daemon, env);
  const robin = await issue("robin", { preset: "owner" });
  const viewer = await issue("viewer", { preset: "viewer" });

  // A thread: opened by a message, listed, typed into, stopped, closed and printed whole.
  const script = (text) => writeFileSync(join(home, "script"), text);
  script("hello");
  const threadId = idIn(await line(["coordinator", "chat", "--title", "Nightly", "--message", "What failed?"]), "thr");
  await line(["coordinator", "threads"]);
  await typed("a person types two lines", ["coordinator", "chat", threadId], { input: "And now?\nThank you.\n" });
  script("slow");
  const answering = async () => {
    await daemon.until(
      "coordinator.threads.get",
      { threadId, limit: 500 },
      ({ thread }) => thread.runningTurn !== undefined,
    );
    // The command reads the turn twice a second: it follows by now.
    await new Promise((next) => setTimeout(next, 1500));
  };
  await typed("a person interrupts", ["coordinator", "chat", threadId, "--message", "Work slowly."], {
    interrupt: answering,
  });
  script("hello");
  await line(["coordinator", "threads", "--status", "open", "--limit", "1"]);
  await line(["coordinator", "threads"], { as: robin.token });
  await line(["coordinator", "threads"], { as: viewer.token });
  await line(["coordinator", "chat", threadId, "--message", "Whose?"], { as: robin.token });
  await line(["coordinator", "export", threadId], { as: robin.token });
  await line(["coordinator", "export", threadId]);
  await line(["coordinator", "stop"]);
  await typed("a person types /close", ["coordinator", "chat", threadId], { input: "/close\n" });
  await line(["coordinator", "threads", "--status", "closed"]);
  await daemon.stop();

  // A daemon with none of it does not offer it, and one that only reads says what it lacks.
  daemon = await start({ env: { ...env, ORRERY_EXPERIMENTAL: "", ORRERY_INCUBATING: "" } });
  ({ line } = commandsOf(daemon, cli));
  await line(["coordinator", "threads"]);
  await daemon.stop();
  daemon = await start({ args: ["--read-only"] });
  ({ line } = commandsOf(daemon, cli));
  await line(["coordinator", "chat"]);
  await daemon.stop();
}
