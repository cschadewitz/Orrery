/**
 * Hooks (#1943, experimental flag `hooks`; docs/hooks.md "The `mcp` and `orrery` handlers"): what
 * `orrery serve` gives `mcp` hooks (`HookMcpSettings`): the decision whether the principal that
 * trusted the hook may use the catalog server, and the call itself.
 *
 * `grant`, afresh for every attempt, in order:
 *
 * 1. The server as the active generation's catalog defines it now. One no longer there is refused,
 *    and so is one defined otherwise than the hook's trust covers.
 * 2. Its executable on the daemon's own host (`resolveMcpServerCommand`): an absolute command, or a
 *    bare name found on `PATH`. A relative path is refused: a hook has no directory it could mean.
 * 3. That program, and every argument that is an absolute path, must lie outside every directory
 *    agents can write now, by real path, as a command hook's program must.
 * 4. One credential of the trusting principal covers the server and every secret its `env` names
 *    (`hookServerUseAuthority`, audited), and the call is held to that credential.
 * 5. The secrets are read, on this host.
 *
 * All of it is decided from one generation, the one active when `grant` was asked, and holds only
 * while that very generation is active: after any applied configuration, even an unrelated one,
 * `still` is `"stale"` and nothing is started or called. It is `"stale"` too once a session opened
 * since step 3 can write where the program or an argument is. A later attempt prepares afresh.
 *
 * `call` starts that program with those values (`callHookMcpTool`) and asks the binding again before
 * the server starts and before the tool call leaves. What step 2 or 5 could not get (not installed,
 * a secret missing) is found out here as `HookToolNotSent`, so it is tried again later.
 *
 * Every refusal is logged by hook, server and fixed reason: never a path, an argument or a value.
 */
import { realpathSync } from "node:fs";
import { isAbsolute } from "node:path";
import {
  HookPathError,
  hookPathContains,
  hookPathRules,
  hookRealPath,
  isSecretRef,
  type HookRefusedRoot,
  type Logger,
  type OrreryConfig,
} from "@orrery/core";
import {
  callHookMcpTool,
  LocalHost,
  McpToolNotSent,
  mcpServerDefinitionDigest,
  resolveHookSecretEnv,
  resolveMcpServerCommand,
  secretHostBinding,
  type HookProcessSlots,
} from "@orrery/agents";
import { hookServerUseAuthority, type AuditSink, type PrincipalsNow } from "@orrery/daemon";
import { HookToolNotSent, type HookMcpSettings, type HookToolGrant } from "@orrery/engine";

/** What a preparation needs of a configuration generation. Its identity is the object itself. */
interface Generation {
  readonly snapshot: { readonly config: OrreryConfig };
}

export interface ServeHookMcpOptions<G extends Generation> {
  /** The active generation: the same object until another is activated. */
  readonly generation: () => G;
  /**
   * Every directory agents can write now, with `active`'s configuration; with `runId`, under that
   * run's admitted generation too.
   */
  readonly writableRoots: (active: G, runId: string | undefined) => Promise<readonly HookRefusedRoot[]>;
  /** The directories of every agent session open now. */
  readonly sessionDirectories: () => readonly string[];
  readonly principals: PrincipalsNow;
  readonly audit?: AuditSink | undefined;
  readonly slots: HookProcessSlots;
  readonly logger: Logger;
  readonly clientInfo: { readonly name: string; readonly version: string };
}

export interface ServeHookMcp extends HookMcpSettings {
  /** Resolves once every server started so far has ended. */
  settled(): Promise<void>;
}

/** What a grant was decided for: exactly what `call` starts. */
interface Prepared {
  readonly command: string;
  readonly args: readonly string[];
  readonly env: Readonly<Record<string, string>>;
  readonly runId?: string | undefined;
  readonly event: Parameters<HookMcpSettings["grant"]>[0]["event"];
}

type Unavailable = { readonly unavailable: string };

/** The digest of catalog server `server` in `config`, which an `mcp` hook's trust covers. */
export function hookServerDefinition(config: OrreryConfig, server: string): string | undefined {
  const servers = config.capabilities?.mcpServers ?? {};
  return Object.hasOwn(servers, server) ? mcpServerDefinitionDigest(servers[server]!) : undefined;
}

export function serveHookMcp<G extends Generation>(options: ServeHookMcpOptions<G>): ServeHookMcp {
  const decide = hookServerUseAuthority({ principals: options.principals, audit: options.audit });
  const prepared = new WeakMap<HookToolGrant, Prepared | Unavailable>();
  const running = new Set<Promise<void>>();

  return {
    async grant(use) {
      const warn = (reason: string) =>
        options.logger.warn("mcp hook: the server was not used", {
          hookRef: use.hookRef,
          server: use.server,
          reason,
        });
      const refuse = (reason: string): HookToolGrant => {
        warn(reason);
        return { granted: false, refused: true };
      };
      // One generation for every input below, and for as long as the grant is used.
      const active = options.generation();
      const config = active.snapshot.config;
      const servers = config.capabilities?.mcpServers ?? {};
      const server = Object.hasOwn(servers, use.server) ? servers[use.server] : undefined;
      const spec = config.hosts.find((host) => host.type === "local");
      if (!server || spec?.type !== "local") {
        warn("not in the catalog");
        return { granted: false };
      }
      const definition = mcpServerDefinitionDigest(server);
      if (definition !== use.serverDefinition) return refuse("it is not defined as it was when the hook was trusted");
      if (/[\\/]/.test(server.command) && !isAbsolute(server.command)) return refuse("its command is a relative path");
      const found = await resolveMcpServerCommand(new LocalHost(spec), server, { cwd: "/", agentEnv: {} });
      const program = "path" in found ? found : undefined;
      const paths = [...(program ? [program.path] : []), ...server.args.filter((arg) => isAbsolute(arg))];
      const roots = await options.writableRoots(active, use.runId);
      const real = await realPathsOutside(paths, roots);
      if (!real) return refuse("its program or an argument is where agents can write");

      const catalog = config.secrets ?? {};
      const secrets = [];
      for (const value of Object.values(server.env)) {
        if (!isSecretRef(value)) continue;
        const secret = Object.hasOwn(catalog, value.secret) ? catalog[value.secret] : undefined;
        if (!secret) return refuse("its env names a secret that is not defined");
        secrets.push({ secret: value.secret, provider: secret.provider });
      }
      const decision = decide({
        principalId: use.principalId,
        hookRef: use.hookRef,
        deliveryId: use.deliveryId,
        server: use.server,
        hostId: spec.id,
        hostBinding: secretHostBinding(spec),
        definition,
        trustedExecutable: program?.trusted ?? false,
        secrets,
        ...(use.runId !== undefined ? { runId: use.runId } : {}),
      });
      if (!decision.granted) {
        warn("not granted to the principal that trusted the hook");
        return { granted: false };
      }
      const checked = new Set(roots.map((root) => root.path));
      const still = (): boolean | "stale" => {
        if (!decision.still()) return false;
        if (options.generation() !== active) return "stale";
        const opened = options.sessionDirectories().filter((path) => !checked.has(path));
        return opened.some((path) => mayContain(path, real)) ? "stale" : true;
      };
      const grant: HookToolGrant = { granted: true, still };
      if (!program) {
        warn("its command was not found");
        prepared.set(grant, { unavailable: "the server's command was not found" });
        return grant;
      }
      try {
        const { env } = await resolveHookSecretEnv(server.env, {
          hookId: use.hookRef,
          deliveryId: use.deliveryId,
          secrets: {
            catalog,
            hostId: spec.id,
            // Decided and audited above, with the server, on one credential; held to it here.
            authorize: async () => {
              if (still() !== true) throw new Error("no longer granted");
            },
          },
        });
        prepared.set(grant, {
          command: program.path,
          args: server.args,
          env,
          event: use.event,
          ...(use.runId !== undefined ? { runId: use.runId } : {}),
        });
      } catch {
        warn("a secret its env names could not be read");
        prepared.set(grant, { unavailable: "a secret could not be read" });
      }
      return grant;
    },

    async call(call) {
      const start = prepared.get(call.grant);
      if (!start || "unavailable" in start) throw new HookToolNotSent();
      try {
        return await callHookMcpTool(
          {
            command: start.command,
            args: start.args,
            env: start.env,
            tool: call.tool,
            arguments: call.arguments,
            event: start.event,
            hookId: call.hookRef.slice(call.hookRef.lastIndexOf("/") + 1),
            deliveryId: call.deliveryId,
            runId: start.runId,
          },
          {
            slots: options.slots,
            confirm: call.confirm,
            signal: call.signal,
            clientInfo: options.clientInfo,
            onStarted: (ended) => {
              running.add(ended);
              void ended.finally(() => running.delete(ended));
            },
          },
        );
      } catch (error) {
        if (!(error instanceof McpToolNotSent)) throw error;
        options.logger.warn("mcp hook: the tool was not called", {
          hookRef: call.hookRef,
          server: call.server,
          reason: error.message,
        });
        throw new HookToolNotSent();
      }
    },

    async settled() {
      await Promise.allSettled([...running]);
    },
  };
}

/** The real paths of `paths`, or `undefined` when one is inside a directory agents can write or is unknown. */
async function realPathsOutside(
  paths: readonly string[],
  roots: readonly HookRefusedRoot[],
): Promise<readonly string[] | undefined> {
  const rules = hookPathRules();
  try {
    const real = await Promise.all(paths.map((path) => hookRealPath(path, rules)));
    for (const root of roots) {
      const directory = await hookRealPath(root.path, rules);
      if (real.some((path) => hookPathContains(directory, path, rules))) return undefined;
    }
    return real;
  } catch (error) {
    if (error instanceof HookPathError) return undefined;
    throw error;
  }
}

/** Synchronous, for a directory opened since the check: whether it may contain one of the real paths `real`. */
function mayContain(directory: string, real: readonly string[]): boolean {
  if (real.length === 0) return false;
  try {
    const at = realpathSync.native(directory);
    return real.some((path) => hookPathContains(at, path));
  } catch {
    return true;
  }
}
