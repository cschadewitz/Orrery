/**
 * A local agent's own device-code sign-in, run for the person from "Connect an agent" (#1372).
 *
 * Main builds the command from the preset (`deviceSignIn`): the executable, its fixed arguments
 * and the profile variables the entry launches with. Nothing the renderer sends becomes an
 * argument. The agent prints a link and a code; only a link on one of the preset's origins is
 * taken (the same reading as a managed server's sign-in, #1236), and the output is otherwise
 * neither kept nor logged. The agent writes its credential itself; this stores and sends none.
 * Cancelling, or the window that asked going away, stops the agent's process and its children.
 */
import { spawn, type ChildProcess, type SpawnOptions } from "node:child_process";
import { createInterface } from "node:readline";
import { loginPrompt, type HostAgentLoginPrompt } from "@orca/protocol/server-agents";
import { agentChoiceProblems, type AgentPreset } from "../agent-presets.js";
import { ConnectionRefusal } from "./connection-target.js";
import { locateLocalCommand } from "./first-run/agent-preflight.js";

/** How long the person has to approve the sign-in in their browser. */
export const LOCAL_SIGN_IN_TIMEOUT_MS = 15 * 60_000;

export interface LocalSignInRequest {
  preset: AgentPreset;
  command: string;
  values: Readonly<Record<string, string>>;
}

export interface LocalSignInOptions {
  spawn?: (file: string, args: readonly string[], options: SpawnOptions) => ChildProcess;
  timeoutMs?: number;
  pathVariable?: string;
}

/**
 * Run the sign-in and resolve once the agent reports success. `onPrompt` gets the link and code
 * as soon as the agent has printed them, then again only when they change. Refusals say what to
 * do and never repeat the agent's output.
 */
export async function signInLocalAgent(
  request: LocalSignInRequest,
  onPrompt: (prompt: HostAgentLoginPrompt) => void,
  signal: AbortSignal,
  options: LocalSignInOptions = {},
): Promise<void> {
  const { preset } = request;
  const device = preset.deviceSignIn;
  if (!device) throw new ConnectionRefusal(`${preset.label} is signed in with its own command, run yourself.`);
  const command = request.command.trim();
  const values = Object.fromEntries(Object.entries(request.values).map(([key, value]) => [key, value.trim()]));
  // The same checks as saving: a sign-in for a profile that could not be saved is not started.
  const problems = agentChoiceProblems(preset, { id: preset.agentId, command, values, roles: [] }, []);
  if (problems.length) throw new ConnectionRefusal(problems.join(" "));
  const program = device.program(command);
  const found = await locateLocalCommand(program, options.pathVariable);
  if (found.state !== "handshake-required" || !found.path)
    throw new ConnectionRefusal(`${program} was not found on this computer, so ${preset.label} cannot sign in here.`);
  if (signal.aborted) throw new ConnectionRefusal(`${preset.label}'s sign-in was cancelled.`);

  const detached = process.platform !== "win32";
  const notStarted = () =>
    new ConnectionRefusal(`${program} could not be started, so ${preset.label} was not signed in.`);
  let child: ChildProcess;
  try {
    child = (options.spawn ?? spawn)(found.path, [...device.args], {
      env: { ...process.env, TERM: "dumb", NO_COLOR: "1", ...device.env(values) },
      stdio: ["pipe", "pipe", "pipe"],
      detached,
      windowsHide: true,
    });
  } catch {
    throw notStarted();
  }
  const stop = () => {
    if (child.exitCode !== null || child.signalCode !== null) return;
    try {
      // The whole group: an agent's sign-in may start helpers of its own.
      if (detached && child.pid !== undefined) process.kill(-child.pid, "SIGTERM");
      else child.kill();
    } catch {
      child.kill();
    }
  };

  const seen: HostAgentLoginPrompt = {};
  let shown = "";
  const read = (line: string) => {
    const prompt = loginPrompt(line, device.origins);
    if (prompt.url) seen.url = prompt.url;
    if (prompt.code) seen.code = prompt.code;
    const key = `${seen.url ?? ""} ${seen.code ?? ""}`;
    if (key.trim() && key !== shown) {
      shown = key;
      onPrompt({ ...seen });
    }
  };
  for (const stream of [child.stdout, child.stderr])
    if (stream) createInterface({ input: stream, crlfDelay: Infinity }).on("line", read);

  let timedOut = false;
  const timer = setTimeout(() => {
    timedOut = true;
    stop();
  }, options.timeoutMs ?? LOCAL_SIGN_IN_TIMEOUT_MS);
  signal.addEventListener("abort", stop, { once: true });
  try {
    const exit = await new Promise<{ code: number | null; error?: Error }>((resolve) => {
      child.once("error", (error) => resolve({ code: null, error }));
      // On exit, not close: a helper that kept the output open does not hold the answer.
      child.once("exit", (code) => resolve({ code }));
    });
    if (signal.aborted) throw new ConnectionRefusal(`${preset.label}'s sign-in was cancelled.`);
    if (timedOut) throw new ConnectionRefusal(`${preset.label}'s sign-in was not approved in time. Try again.`);
    if (exit.error) throw notStarted();
    if (exit.code !== 0)
      throw new ConnectionRefusal(
        `${preset.label} was not signed in. Try again, or run its sign-in yourself to see what it says.`,
      );
  } finally {
    clearTimeout(timer);
    signal.removeEventListener("abort", stop);
    stop();
  }
}
