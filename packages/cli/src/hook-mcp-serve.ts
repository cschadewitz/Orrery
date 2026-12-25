/**
 * Hooks (#1943, experimental flag `hooks`; docs/hooks.md "The `mcp` and `orrery` handlers"): what
 * `orrery serve` gives `mcp` hooks (`HookMcpSettings`): the decision whether the principal that
 * trusted the hook may use the catalog server, and the call itself.
 *
 * `grant`, afresh for every attempt, in order:
 *
 * 1. The server as the active generation's catalog defines it now. One no longer there is refused.
 * 2. Its executable on the daemon's own host (`resolveMcpServerCommand`): an absolute command, or a
 *    bare name found on `PATH`. A relative path is refused: a hook has no directory it could mean.
 * 3. That program, and every argument that is an absolute path, must lie outside every directory
 *    agents can write now, by real path, as a command hook's program must.
 * 4. One credential of the trusting principal covers the server and every secret its `env` names
 *    (`hookServerUseAuthority`, audited). Its `still` is held to that credential and to the very
 *    definition decided on, so a configuration applied meanwhile calls nothing.
 * 5. The secrets are read, on this host.
 *
 * `call` starts that program with those values (`callHookMcpTool`) and asks the binding again before
 * the server starts and before the tool call leaves. What step 2 or 5 could not get (not installed,
 * a secret missing) is found out here as `HookToolNotSent`, so it is tried again later.
 *
 * Every refusal is logged by hook, server and fixed reason: never a path, an argument or a value.
 */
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

export interface ServeHookMcpOptions {
  /** The active generation's configuration, read at each use. */
  readonly config: () => OrreryConfig;
  /** Every directory agents can write now; with `runId`, under that run's admitted generation too. */
  readonly writableRoots: (runId: string | undefined) => Promise<readonly HookRefusedRoot[]>;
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

export function serveHookMcp(options: ServeHookMcpOptions): ServeHookMcp {
  const decide = hookServerUseAuthority({ principals: options.principals, audit: options.audit });
  const prepared = new WeakMap<HookToolGrant, Prepared | Unavailable>();
  const running = new Set<Promise<void>>();

  const definitionNow = (server: string) => {
    const servers = options.config().capabilities?.mcpServers ?? {};
    return Object.hasOwn(servers, server) ? servers[server] : undefined;
  };
  const localHost = () => {
    const spec = options.config().hosts.find((host) => host.type === "local");
    return spec?.type === "local" ? spec : undefined;
  };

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
      const server = definitionNow(use.server);
      const spec = localHost();
      if (!server || !spec) {
        warn("not in the catalog");
        return { granted: false };
      }
      if (/[\\/]/.test(server.command) && !isAbsolute(server.command)) return refuse("its command is a relative path");
      const found = await resolveMcpServerCommand(new LocalHost(spec), server, { cwd: "/", agentEnv: {} });
      const program = "path" in found ? found : undefined;
      const paths = [...(program ? [program.path] : []), ...server.args.filter((arg) => isAbsolute(arg))];
      if (await inWritableRoot(paths, await options.writableRoots(use.runId)))
        return refuse("its program or an argument is where agents can write");

      const definition = mcpServerDefinitionDigest(server);
      const catalog = options.config().secrets ?? {};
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
      const still = () => {
        const now = definitionNow(use.server);
        const host = localHost();
        return (
          now !== undefined &&
          mcpServerDefinitionDigest(now) === definition &&
          host !== undefined &&
          secretHostBinding(host) === secretHostBinding(spec) &&
          decision.still()
        );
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
              if (!still()) throw new Error("no longer granted");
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

/** Whether any of `paths` is, by real path, inside a directory agents can write. Unknown counts as inside. */
async function inWritableRoot(paths: readonly string[], roots: readonly HookRefusedRoot[]): Promise<boolean> {
  const rules = hookPathRules();
  try {
    const real = await Promise.all(paths.map((path) => hookRealPath(path, rules)));
    for (const root of roots) {
      const directory = await hookRealPath(root.path, rules);
      if (real.some((path) => hookPathContains(directory, path, rules))) return true;
    }
    return false;
  } catch (error) {
    if (error instanceof HookPathError) return true;
    throw error;
  }
}
