/**
 * A local agent's own device-code sign-in, run for the person from "Connect an agent" (#1372).
 *
 * What runs is decided here, not by the renderer, and only a build ORCA verified runs:
 * - The preset, named by the renderer, must offer a device sign-in (`deviceSignIn`), and only a
 *   preset with pinned builds does (Copilot CLI). Main takes the fixed arguments and the profile
 *   variables from it; nothing the renderer sends becomes an argument, and only the preset's
 *   own fields reach the environment.
 * - The command is resolved to an absolute path and must hash to the build pinned for this
 *   platform before the person is asked.
 * - The person then confirms, in a native dialog the renderer cannot answer, that this very
 *   executable may run its sign-in. No confirmation, no process.
 * - After that yes, the executable is copied into a new private directory, hashing the very
 *   bytes written, and only that copy runs, and only if it still hashes to the pin. A file
 *   changed at the path after the check, or during the dialog, is refused, not run.
 * - The sign-in writes the account to the agent's profile directory (`COPILOT_HOME`), so that
 *   destination is checked as well: a canonical absolute path with no link on it, every
 *   directory on the way the person's or root's and closed to other writers, and the profile
 *   itself the person's own and private (no access for group or others). It is named in the
 *   confirmation. A missing profile is created private after the yes; an existing one must be
 *   the same directory after the yes as before it. Anything else is refused before the spawn,
 *   and the agent is given only that checked path.
 *
 * The agent prints a link and a code; only a link on one of the preset's origins is taken (the
 * same reader as a managed server's sign-in, #1236), and the output is otherwise neither kept
 * nor logged. The agent writes its credential itself; this stores and sends none.
 *
 * Cancelling, the window that asked going away, or the timeout stops the sign-in's whole
 * process group: SIGTERM, then SIGKILL after a grace period, and the attempt settles within a
 * bounded time even if a process ignores both. Nothing it prints once stopping began is shown.
 * Not offered on Windows, where a process tree cannot be ended this way.
 */
import { spawn, type ChildProcess, type SpawnOptions } from "node:child_process";
import { createHash } from "node:crypto";
import { createReadStream, createWriteStream } from "node:fs";
import type { Stats } from "node:fs";
import { chmod, lstat, mkdir, mkdtemp, rm } from "node:fs/promises";
import { basename, dirname, isAbsolute, join, resolve } from "node:path";
import { createInterface } from "node:readline";
import { Transform } from "node:stream";
import { pipeline } from "node:stream/promises";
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
  /** Where the sign-in writes the account: the variable the agent reads, and the checked path. */
  profile: { variable: string; path: string };
}

export interface LocalSignInOptions {
  /** The person's own yes, outside the renderer (a native dialog in the app). */
  confirm: (plan: LocalSignInPlan) => Promise<boolean>;
  /** Where the verified copy is made: a directory of the app's own, not shared with others. */
  stageRoot: string;
  spawn?: (file: string, args: readonly string[], options: SpawnOptions) => ChildProcess;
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

/** A private copy of an executable, and the SHA-256 of exactly the bytes it holds. */
export interface StagedExecutable {
  path: string;
  sha256: string;
  dispose(): Promise<void>;
}

/**
 * Copy `source` into a new directory under `root` that only this user can open, hashing the
 * bytes as they are written, so the hash is the identity of what will run.
 */
export async function stageExecutable(source: string, root: string): Promise<StagedExecutable> {
  await mkdir(root, { recursive: true, mode: 0o700 });
  await chmod(root, 0o700);
  const dir = await mkdtemp(join(root, "run-"));
  const dispose = () => rm(dir, { recursive: true, force: true });
  try {
    const path = join(dir, basename(source));
    const hash = createHash("sha256");
    await pipeline(
      createReadStream(source),
      new Transform({
        transform(chunk: Buffer, _encoding, done) {
          hash.update(chunk);
          done(null, chunk);
        },
      }),
      createWriteStream(path, { flags: "wx", mode: 0o700 }),
    );
    return { path, sha256: hash.digest("hex"), dispose };
  } catch (error) {
    await dispose();
    throw error;
  }
}

const errorCode = (error: unknown) => (error as NodeJS.ErrnoException).code ?? "error";

/** Every directory from `dir` up to the root: no link, the person's or root's, closed to others. */
async function pathProblem(dir: string, what: string): Promise<string | undefined> {
  const uid = process.getuid?.();
  for (let path = dir; ; path = dirname(path)) {
    let info: Stats;
    try {
      info = await lstat(path);
    } catch (error) {
      return `${path}, on the way to ${what}, cannot be checked (${errorCode(error)}).`;
    }
    if (info.isSymbolicLink()) return `${path}, on the way to ${what}, is a link. Give the path without links.`;
    if (!info.isDirectory()) return `${path}, on the way to ${what}, is not a folder.`;
    if (info.uid !== 0 && info.uid !== uid) return `${path}, on the way to ${what}, belongs to another user.`;
    // A root-owned sticky folder such as /tmp is closed: no one else can replace an entry in it.
    if (info.mode & 0o022 && !(info.uid === 0 && info.mode & 0o1000))
      return `${path}, on the way to ${what}, can be changed by other users.`;
    if (path === dirname(path)) return undefined;
  }
}

/** The profile as it is now: its identity when it is a private folder of the person's, or why not. */
export async function checkProfile(
  path: string,
  label: string,
): Promise<{ missing: true } | { missing: false; dev: number; ino: number } | { refused: string }> {
  const what = `${label} ${path}`;
  if (!isAbsolute(path) || resolve(path) !== path)
    return { refused: `${what} must be written as a plain absolute path (${resolve(path)}).` };
  let info: Stats;
  try {
    info = await lstat(path);
  } catch (error) {
    if (errorCode(error) !== "ENOENT") return { refused: `${what} cannot be checked (${errorCode(error)}).` };
    // Where it would be created: the nearest folder that exists must pass the same checks.
    let parent = dirname(path);
    for (;;) {
      try {
        await lstat(parent);
        break;
      } catch (missing) {
        if (errorCode(missing) !== "ENOENT" || parent === dirname(parent))
          return { refused: `${parent}, where ${what} would be created, cannot be checked (${errorCode(missing)}).` };
        parent = dirname(parent);
      }
    }
    const problem = await pathProblem(parent, what);
    return problem ? { refused: problem } : { missing: true };
  }
  if (info.isSymbolicLink()) return { refused: `${what} is a link. Give the folder itself.` };
  if (!info.isDirectory()) return { refused: `${what} is not a folder.` };
  if (info.uid !== process.getuid?.()) return { refused: `${what} belongs to another user.` };
  if (info.mode & 0o077)
    return { refused: `${what} can be opened by other users. Make it private to you (chmod 700) and try again.` };
  const problem = await pathProblem(dirname(path), what);
  return problem ? { refused: problem } : { missing: false, dev: info.dev, ino: info.ino };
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
  const found = await locateLocalCommand(command, options.pathVariable);
  if (found.state !== "handshake-required" || !found.path)
    throw new ConnectionRefusal(`${command} was not found on this computer, so ${preset.label} cannot sign in here.`);
  const path = found.path;
  const pinned = device.verifiedSha256[`${platform}-${options.arch ?? process.arch}`];
  const unverified = () =>
    new ConnectionRefusal(
      `${path} is not the ${preset.label} build ORCA verified for this computer, so the app will not run it. Run its sign-in yourself.`,
    );
  if (!pinned || (await sha256File(path).catch(() => undefined)) !== pinned) throw unverified();
  const profileLabel = preset.fields.find((field) => field.key === device.profile.field)?.label ?? "Profile";
  const home = values[device.profile.field] ?? "";
  const before = await checkProfile(home, profileLabel);
  if ("refused" in before) throw new ConnectionRefusal(`${before.refused} ${preset.label} was not signed in.`);
  const cancelled = () => new ConnectionRefusal(`${preset.label}'s sign-in was cancelled.`);
  if (signal.aborted) throw cancelled();
  const plan: LocalSignInPlan = {
    label: preset.label,
    program: path,
    args: [...device.args],
    profile: { variable: device.profile.variable, path: home },
  };
  if (!(await options.confirm(plan))) throw new ConnectionRefusal(`${preset.label}'s sign-in was not run.`);
  if (signal.aborted) throw cancelled();
  // The destination the person confirmed, and no other: created private now if it was missing,
  // else the very folder that was checked.
  if (before.missing) await mkdir(home, { recursive: true, mode: 0o700 }).catch(() => undefined);
  const after = await checkProfile(home, profileLabel);
  if (
    "refused" in after ||
    after.missing ||
    (!before.missing && (after.dev !== before.dev || after.ino !== before.ino))
  )
    throw new ConnectionRefusal(
      `${profileLabel} ${home} changed after it was checked, so ${preset.label} was not signed in. Try again.`,
    );

  // What runs is a private copy whose own bytes hash to the pin, not whatever is at the path now.
  const staged = await stageExecutable(path, options.stageRoot).catch(() => undefined);
  if (!staged) throw new ConnectionRefusal(`${path} could not be read, so ${preset.label} was not signed in.`);
  if (staged.sha256 !== pinned || signal.aborted) {
    await staged.dispose();
    throw signal.aborted ? cancelled() : unverified();
  }
  try {
    await runStaged(staged.path, plan, preset.label, device.origins, onPrompt, signal, options);
  } finally {
    await staged.dispose().catch(() => undefined);
  }
}

/** Run the verified copy until it exits, is stopped, or the attempt settles anyway. */
async function runStaged(
  file: string,
  plan: LocalSignInPlan,
  label: string,
  origins: readonly string[],
  onPrompt: (prompt: HostAgentLoginPrompt) => void,
  signal: AbortSignal,
  options: LocalSignInOptions,
): Promise<void> {
  const cancelled = () => new ConnectionRefusal(`${label}'s sign-in was cancelled.`);
  const notStarted = () =>
    new ConnectionRefusal(`${plan.program} could not be started, so ${label} was not signed in.`);
  let child: ChildProcess;
  try {
    // Its own process group, so that ending it ends what it started.
    child = (options.spawn ?? spawn)(file, plan.args, {
      // Only the checked profile; nothing else from the request reaches the environment.
      env: { ...process.env, TERM: "dumb", NO_COLOR: "1", [plan.profile.variable]: plan.profile.path },
      stdio: ["pipe", "pipe", "pipe"],
      detached: true,
    });
  } catch {
    throw notStarted();
  }

  let ended = false;
  let stopping = false;
  const seen: HostAgentLoginPrompt = {};
  let shown = "";
  const read = (line: string) => {
    // Once stopping began, for whatever reason, nothing more is shown.
    if (ended || stopping || signal.aborted) return;
    const prompt = loginPrompt(line, origins);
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
    if (timedOut) throw new ConnectionRefusal(`${label}'s sign-in was not approved in time. Try again.`);
    if (exit.error) throw notStarted();
    if (exit.code !== 0)
      throw new ConnectionRefusal(
        `${label} was not signed in. Try again, or run its sign-in yourself to see what it says.`,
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
