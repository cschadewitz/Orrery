/**
 * A local agent's own device-code sign-in, run for the person from "Connect an agent" (#1372).
 *
 * What runs is decided here, not by the renderer:
 * - The preset, named by the renderer, must offer a device sign-in (`deviceSignIn`). Main builds
 *   the executable, its fixed arguments and the profile variables from it; nothing the renderer
 *   sends becomes an argument, and only the preset's own fields reach the environment.
 * - The executable is resolved to an absolute path. Where the preset pins builds (Copilot CLI),
 *   it must hash to the one ORCA verified for this platform, or nothing runs.
 * - The person then confirms, in a native dialog the renderer cannot answer, that this very
 *   executable may run its sign-in. No confirmation, no process.
 *
 * The agent prints a link and a code; only a link on one of the preset's origins is taken (the
 * same reader as a managed server's sign-in, #1236), and the output is otherwise neither kept
 * nor logged. The agent writes its credential itself; this stores and sends none.
 *
 * Cancelling, the window that asked going away, or the timeout stops the sign-in's whole
 * process group: SIGTERM, then SIGKILL after a grace period, and the attempt settles within a
 * bounded time even if a process ignores both. Nothing it prints after that is shown. Not
 * offered on Windows, where a process tree cannot be ended this way.
 */
import { spawn, type ChildProcess, type SpawnOptions } from "node:child_process";
import { createHash } from "node:crypto";
import { createReadStream } from "node:fs";
import { createInterface } from "node:readline";
import { loginPrompt, type HostAgentLoginPrompt } from "@orca/protocol/server-agents";
import { AGENT_PRESETS, agentChoiceProblems, type AgentPreset } from "../agent-presets.js";
import { ConnectionRefusal } from "./connection-target.js";
import { locateLocalCommand } from "./first-run/agent-preflight.js";

/** How long the person has to approve the sign-in in their browser. */
export const LOCAL_SIGN_IN_TIMEOUT_MS = 15 * 60_000;
/** After SIGTERM, how long before SIGKILL; after SIGKILL, how long before the attempt settles anyway. */
export const LOCAL_SIGN_IN_GRACE_MS = 5_000;

export interface LocalSignInRequest {
  preset: AgentPreset;
  command: string;
  values: Readonly<Record<string, string>>;
}

/** What is about to run, for the person to confirm. */
export interface LocalSignInPlan {
  label: string;
  program: string;
  args: readonly string[];
}

export interface LocalSignInOptions {
  /** The person's own yes, outside the renderer (a native dialog in the app). */
  confirm: (plan: LocalSignInPlan) => Promise<boolean>;
  spawn?: (file: string, args: readonly string[], options: SpawnOptions) => ChildProcess;
  digest?: (path: string) => Promise<string>;
  timeoutMs?: number;
  graceMs?: number;
  pathVariable?: string;
  platform?: NodeJS.Platform;
  arch?: string;
}

/** A bounded string with no NUL. */
const plainText = (value: unknown): value is string =>
  typeof value === "string" && value.length <= 4096 && !value.includes("\0");

/**
 * The request the renderer sent, as main will use it, or why it is refused. Only a preset that
 * offers a device sign-in, a plain command and the preset's own fields as plain strings pass.
 */
export function parseLocalSignInRequest(params: unknown): LocalSignInRequest | { refused: string } {
  const { kind, command, values } = (params && typeof params === "object" ? params : {}) as Record<string, unknown>;
  const preset = AGENT_PRESETS.find((candidate) => candidate.kind === kind && candidate.deviceSignIn);
  if (!preset || !plainText(command)) return { refused: "This agent cannot be signed in from the app." };
  const given = values && typeof values === "object" ? (values as Record<string, unknown>) : {};
  const fields: Record<string, string> = {};
  for (const field of preset.fields) {
    if (!Object.hasOwn(given, field.key)) continue;
    const value = given[field.key];
    if (!plainText(value)) return { refused: `${field.label} is not a usable value.` };
    fields[field.key] = value;
  }
  return { preset, command, values: fields };
}

/** SHA-256 of a file, streamed. */
function sha256File(path: string): Promise<string> {
  return new Promise((resolve, reject) => {
    const hash = createHash("sha256");
    createReadStream(path)
      .on("data", (chunk) => hash.update(chunk))
      .on("error", reject)
      .on("end", () => resolve(hash.digest("hex")));
  });
}

/**
 * Run the sign-in and resolve once the agent reports success. `onPrompt` gets the link and code
 * as soon as the agent has printed them, then again only when they change, and never after the
 * attempt ended. Refusals say what to do and never repeat the agent's output.
 */
export async function signInLocalAgent(
  request: LocalSignInRequest,
  onPrompt: (prompt: HostAgentLoginPrompt) => void,
  signal: AbortSignal,
  options: LocalSignInOptions,
): Promise<void> {
  const { preset } = request;
  const device = preset.deviceSignIn;
  if (!device) throw new ConnectionRefusal(`${preset.label} is signed in with its own command, run yourself.`);
  const platform = options.platform ?? process.platform;
  if (platform === "win32")
    throw new ConnectionRefusal(
      `Signing ${preset.label} in from the app is not offered on Windows. Run its sign-in yourself.`,
    );
  const command = request.command.trim();
  const values = Object.fromEntries(Object.entries(request.values).map(([key, value]) => [key, value.trim()]));
  // The same checks as saving: a sign-in for a profile that could not be saved is not started.
  const problems = agentChoiceProblems(preset, { id: preset.agentId, command, values, roles: [] }, []);
  if (problems.length) throw new ConnectionRefusal(problems.join(" "));
  const program = device.program(command);
  const found = await locateLocalCommand(program, options.pathVariable);
  if (found.state !== "handshake-required" || !found.path)
    throw new ConnectionRefusal(`${program} was not found on this computer, so ${preset.label} cannot sign in here.`);
  const path = found.path;
  if (device.verifiedSha256) {
    const pinned = device.verifiedSha256[`${platform}-${options.arch ?? process.arch}`];
    const actual = pinned ? await (options.digest ?? sha256File)(path).catch(() => undefined) : undefined;
    if (!pinned || actual !== pinned)
      throw new ConnectionRefusal(
        `${path} is not the ${preset.label} build ORCA verified for this computer, so the app will not run it. Run its sign-in yourself.`,
      );
  }
  const cancelled = () => new ConnectionRefusal(`${preset.label}'s sign-in was cancelled.`);
  if (signal.aborted) throw cancelled();
  const plan: LocalSignInPlan = { label: preset.label, program: path, args: [...device.args] };
  if (!(await options.confirm(plan))) throw new ConnectionRefusal(`${preset.label}'s sign-in was not run.`);
  if (signal.aborted) throw cancelled();

  const notStarted = () =>
    new ConnectionRefusal(`${program} could not be started, so ${preset.label} was not signed in.`);
  let child: ChildProcess;
  try {
    // Its own process group, so that ending it ends what it started.
    child = (options.spawn ?? spawn)(path, plan.args, {
      env: { ...process.env, TERM: "dumb", NO_COLOR: "1", ...device.env(values) },
      stdio: ["pipe", "pipe", "pipe"],
      detached: true,
    });
  } catch {
    throw notStarted();
  }

  let ended = false;
  const seen: HostAgentLoginPrompt = {};
  let shown = "";
  const read = (line: string) => {
    if (ended || signal.aborted) return;
    const prompt = loginPrompt(line, device.origins);
    if (prompt.url) seen.url = prompt.url;
    if (prompt.code) seen.code = prompt.code;
    const key = `${seen.url ?? ""} ${seen.code ?? ""}`;
    if (key.trim() && key !== shown) {
      shown = key;
      onPrompt({ ...seen });
    }
  };
  const readers = [child.stdout, child.stderr].flatMap((stream) =>
    stream ? [createInterface({ input: stream, crlfDelay: Infinity })] : [],
  );
  for (const reader of readers) reader.on("line", read);

  const group = (name: NodeJS.Signals) => {
    try {
      if (child.pid !== undefined) process.kill(-child.pid, name);
    } catch {
      // Already gone.
    }
  };
  const grace = options.graceMs ?? LOCAL_SIGN_IN_GRACE_MS;
  const timers: NodeJS.Timeout[] = [];
  let settleNow: () => void = () => {};
  let stopping = false;
  /** SIGTERM to the group; SIGKILL after the grace period; settle after another, exited or not. */
  const stop = () => {
    if (stopping) return;
    stopping = true;
    group("SIGTERM");
    timers.push(
      setTimeout(() => {
        group("SIGKILL");
        timers.push(setTimeout(() => settleNow(), grace));
      }, grace),
    );
  };

  let timedOut = false;
  timers.push(
    setTimeout(() => {
      timedOut = true;
      stop();
    }, options.timeoutMs ?? LOCAL_SIGN_IN_TIMEOUT_MS),
  );
  signal.addEventListener("abort", stop, { once: true });
  try {
    const exit = await new Promise<{ code: number | null; error?: Error }>((resolve) => {
      settleNow = () => resolve({ code: null });
      child.once("error", (error) => resolve({ code: null, error }));
      // On exit, not close: a helper that kept the output open does not hold the answer.
      child.once("exit", (code) => resolve({ code }));
    });
    ended = true;
    if (signal.aborted) throw cancelled();
    if (timedOut) throw new ConnectionRefusal(`${preset.label}'s sign-in was not approved in time. Try again.`);
    if (exit.error) throw notStarted();
    if (exit.code !== 0)
      throw new ConnectionRefusal(
        `${preset.label} was not signed in. Try again, or run its sign-in yourself to see what it says.`,
      );
  } finally {
    ended = true;
    signal.removeEventListener("abort", stop);
    for (const timer of timers) clearTimeout(timer);
    for (const reader of readers) reader.close();
    // Whatever it started ends with it.
    group("SIGKILL");
  }
}
