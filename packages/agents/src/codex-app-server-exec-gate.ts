/**
 * The Codex app-server thread's only executor: Orrery's gate (#1171).
 *
 * On the exec gate route (`driver: codex-app-server` with `codexExecGate: experimental`) Codex
 * runs no command, patch or file request itself. The app-server is told of one executor
 * environment, Orrery's gate, with `environment/add`: its loopback address, which carries no
 * secret, and a bearer token the gate checks on every connection (`openCodexExecGate` with
 * `auth: "bearer"`). The token goes to Codex only in that request, over the app-server's stdin.
 * Each thread is then started or resumed with `environments` naming that environment alone, and
 * Orrery refuses the session unless Codex's answer lists exactly that one, in the session's
 * directory. Codex's own `local` environment stays known to Codex but attached to no thread,
 * and Codex's tools reach only a thread's attached environments.
 *
 * What fences the route at run time is the session driver's: a `thread/environment/connected`
 * for any environment but the gate's ends the session, and so does the gate's environment
 * disconnecting. Nothing is retried against another environment. These are calls of Codex's
 * experimental API, so the session asks for it, and the methods are checked against the pinned
 * Codex's experimental protocol at the handshake.
 */
import { resolve } from "node:path";
import { OrreryError } from "@orrery/core";
import type { CodexAppServerClient } from "./codex-app-server-client.js";

/** The id Orrery gives its gate's environment in Codex. */
export const CODEX_GATE_ENVIRONMENT = "orrery-gate";

/** The experimental methods the route calls; the handshake refuses a protocol without them. */
export const CODEX_GATE_METHODS = ["environment/add", "environment/status"] as const;

/** Where the gate is, and the token it takes; from `openCodexExecGate({ auth: "bearer" })`. */
export interface CodexAppServerExecutor {
  /** The gate's address: `ws://127.0.0.1:<port>/`, no secret in it. */
  url: string;
  /** The bearer token the gate checks. Never logged, never in an error. */
  bearerToken: string;
  /**
   * Aborted by the caller once the gate or its executor is gone: the session then ends at once
   * rather than when Codex next fails to connect. A gate already gone refuses the open.
   */
  lost?: AbortSignal | undefined;
}

/** How long Codex has to report the gate's environment ready, and how often Orrery asks. */
export const CODEX_GATE_READY_MS = 10_000;
const READY_POLL_MS = 50;

const isObject = (v: unknown): v is Record<string, unknown> => typeof v === "object" && v !== null && !Array.isArray(v);

/** The gate's address, checked to be loopback with an empty path: a token never rides in it. */
function gateUrlProblem(url: string): string | undefined {
  let parsed: URL;
  try {
    parsed = new URL(url);
  } catch {
    return "the gate's address is not a URL";
  }
  if (parsed.protocol !== "ws:" || parsed.hostname !== "127.0.0.1") return "the gate's address is not loopback";
  if (parsed.pathname !== "/" || parsed.search !== "" || parsed.hash !== "" || parsed.username || parsed.password)
    return "the gate's address carries more than a port";
  return undefined;
}

/**
 * Tell Codex of the gate's environment and wait until Codex reports it ready. Refused, with a
 * fixed reason that never carries the token or Codex's own error text, when Codex does not
 * take it, reports it anything but ready or pending, or the time runs out. `signal` ends the
 * wait early (the connection closed, the session was closed or cancelled).
 */
export async function attachCodexGateEnvironment(
  client: Pick<CodexAppServerClient, "request">,
  executor: CodexAppServerExecutor,
  options: {
    agentId: string;
    signal?: AbortSignal | undefined;
    readyMs?: number | undefined;
    now?: (() => number) | undefined;
    sleep?: ((ms: number) => Promise<void>) | undefined;
  },
): Promise<void> {
  const refuse = (why: string) =>
    new OrreryError(
      "NOT_SUPPORTED",
      `agent ${options.agentId}: ${why}. On the exec gate route Orrery's gate is the thread's only executor, ` +
        `so Orrery refuses the session rather than let Codex run anything elsewhere.`,
      { agentId: options.agentId },
    );
  if (executor.lost?.aborted) throw refuse("Orrery's gate is gone");
  const urlProblem = gateUrlProblem(executor.url);
  if (urlProblem) throw refuse(urlProblem);
  if (typeof executor.bearerToken !== "string" || !/^[A-Za-z0-9_-]{32,}$/.test(executor.bearerToken))
    throw refuse("the gate has no bearer token");
  const now = options.now ?? (() => performance.now());
  const sleep = options.sleep ?? ((ms: number) => new Promise<void>((r) => setTimeout(r, ms)));
  const deadline = now() + (options.readyMs ?? CODEX_GATE_READY_MS);
  const stopped = () => {
    if (options.signal?.aborted)
      throw options.signal.reason instanceof Error ? options.signal.reason : refuse("the session stopped");
  };
  let added: unknown;
  try {
    added = await client.request("environment/add", {
      environmentId: CODEX_GATE_ENVIRONMENT,
      execServerUrl: executor.url,
      authBearerToken: executor.bearerToken,
    });
  } catch (error) {
    stopped();
    // Codex's error may repeat what it was sent; none of it is passed on.
    if (error instanceof OrreryError && error.code === "AGENT_TRANSPORT") throw error;
    throw refuse("Codex did not take the gate's environment (environment/add failed)");
  }
  if (!isObject(added) || Object.keys(added).length !== 0)
    throw refuse("Codex answered environment/add with a shape Orrery does not know");
  for (;;) {
    stopped();
    let answer: unknown;
    try {
      answer = await client.request("environment/status", { environmentId: CODEX_GATE_ENVIRONMENT });
    } catch (error) {
      stopped();
      if (error instanceof OrreryError && error.code === "AGENT_TRANSPORT") throw error;
      throw refuse("Codex did not report the gate's environment (environment/status failed)");
    }
    const status = isObject(answer) ? answer.status : undefined;
    if (status === "ready") return;
    if (status !== "pending" && status !== "disconnected" && status !== "unknown")
      throw refuse("Codex reported the gate's environment in a state Orrery does not know");
    if (now() >= deadline)
      throw refuse(`the gate's environment was not ready in time (Codex reports it ${status as string})`);
    await sleep(READY_POLL_MS);
  }
}

/** The `environments` a thread is started or resumed with: the gate's alone, in `cwd`. */
export const codexGateEnvironments = (cwd: string) => [{ environmentId: CODEX_GATE_ENVIRONMENT, cwd }];

/**
 * Why the thread Codex answered with is not on the gate alone, or undefined when it is: its
 * `environments` must be exactly one entry, the gate's, in `cwd`, with every runtime workspace
 * root inside one of `roots` (compared resolved, component by component). Enum-only: the
 * reason names no path or value Codex sent.
 */
export function codexGateThreadProblem(thread: unknown, cwd: string, roots: readonly string[]): string | undefined {
  if (!isObject(thread)) return "the thread is not an object";
  const environments = thread.environments;
  if (!Array.isArray(environments)) return "the thread lists no environments";
  if (environments.length !== 1) return "the thread lists other environments than the gate's";
  const only: unknown = environments[0];
  if (!isObject(only)) return "the thread's environment is not an object";
  if (only.environmentId !== CODEX_GATE_ENVIRONMENT) return "the thread's environment is not the gate's";
  if (typeof only.cwd !== "string" || resolve(only.cwd) !== resolve(cwd))
    return "the thread's environment is not in the session's directory";
  const runtime = only.runtimeWorkspaceRoots;
  if (!Array.isArray(runtime) || runtime.some((r) => typeof r !== "string"))
    return "the thread's environment has no readable workspace roots";
  const inside = (path: string, root: string) => {
    const p = resolve(path);
    const r = resolve(root);
    return p === r || p.startsWith(r.endsWith("/") ? r : `${r}/`);
  };
  if ((runtime as string[]).some((r) => !roots.some((root) => inside(r, root))))
    return "the thread's environment has a workspace root outside the session's writable roots";
  return undefined;
}

/** A `thread/environment/connected` or `disconnected` that is about the gate's environment. */
export const isCodexGateEnvironment = (params: unknown): boolean =>
  isObject(params) && params.environmentId === CODEX_GATE_ENVIRONMENT;
