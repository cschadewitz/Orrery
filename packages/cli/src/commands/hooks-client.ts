/**
 * Where `orrery hooks` acts (#1945, experimental flag `hooks`; docs/hooks.md "The `orrery hooks`
 * CLI"): the running daemon's hook methods (protocol 2.130-2.134) when it offers them, or this
 * workspace's store directly, as the OS user who owns it, when no daemon answers.
 *
 * - A daemon that answers and offers the method is always used: its run visibility, its audit and
 *   its `hooks.changed` apply.
 * - No daemon at the default address, or one there without hooks at all (the flag off there, a
 *   protocol older than the method's minor, or a handshake it refuses), and the command acts on the
 *   store, as `orrery hooks trust`/`revoke` always have (#1934).
 * - A daemon named explicitly (`--host`, `--port`, `ORRERY_DAEMON_URL`) is the only target: when it
 *   does not answer, refuses the handshake or lacks the method, every subcommand (trust and revoke
 *   included) is refused and the store is never opened. Only `--local` acts on the store then.
 * - A daemon with hooks that leaves the method out (`--read-only`, or a credential without
 *   `hooks.trust`) is a refusal that says so; `--local` acts on the store instead, explicitly.
 * - `hooks.test` is the daemon's only: there is no store-side test, because a test may run only
 *   after the daemon's authoritative writable-roots check.
 *
 * Authentication denials and redirects always propagate: they never turn into a store-side act.
 */
import { mkdirSync, statSync } from "node:fs";
import { join, resolve } from "node:path";
import { userInfo } from "node:os";
import { loadWorkflows, OrreryError } from "@orrery/core";
import { AUDIT_FILE, FileAuditSink, hooksModel, UNRESTRICTED, type HookActor, type Principal } from "@orrery/daemon";
import { enterStoreFormat, openHookJournal, openHookTrustStore } from "@orrery/store";
import {
  formatProtocolVersion,
  HELLO_METHOD,
  helloOffer,
  HOOKS_DELIVERIES_LIST_METHOD,
  HOOKS_DELIVERIES_RETRY_METHOD,
  HOOKS_GET_METHOD,
  HOOKS_LIST_METHOD,
  HOOKS_REVOKE_METHOD,
  HOOKS_TEST_METHOD,
  HOOKS_TRUST_METHOD,
  type ProtocolVersion,
} from "@orrery/protocol";
import { loadConfig, releaseAssets } from "../bootstrap.js";
import { daemonCall, DaemonRedirectError, isAuthenticationFailure } from "../daemon-client.js";
import { hookServerDefinition } from "../hook-mcp-serve.js";
import { osUserPrincipalId } from "../local-secret-use.js";
import { storePrivacy } from "../store-privacy.js";
import { readOrreryVersion } from "../version.js";
import type { CommandContext } from "./index.js";

/** The protocol minor that added each hook method. */
export const HOOK_METHOD_MINOR: Record<string, number> = {
  [HOOKS_LIST_METHOD]: 130,
  [HOOKS_GET_METHOD]: 130,
  [HOOKS_TRUST_METHOD]: 132,
  [HOOKS_REVOKE_METHOD]: 132,
  [HOOKS_TEST_METHOD]: 133,
  [HOOKS_DELIVERIES_LIST_METHOD]: 134,
  [HOOKS_DELIVERIES_RETRY_METHOD]: 134,
};

/** What a daemon said in its handshake, or `refused` when it would not shake hands with this client. */
export interface DaemonHello {
  readonly methods: readonly string[];
  readonly protocol?: ProtocolVersion | undefined;
  /** The optional hook parameters the daemon takes; absent when it named none. */
  readonly hookFields?: readonly string[] | undefined;
  readonly refused?: boolean;
}

/**
 * The wire to one daemon. `hello` is `undefined` when nothing answers. `call` answers the method's
 * result or throws an `OrreryError` whose code is the daemon's own (`REVISION_STALE`,
 * `HOOK_REFUSED`, `PROTOCOL_METHOD`, ...) and whose message is the daemon's.
 */
export interface DaemonTransport {
  readonly url: string;
  hello(): Promise<DaemonHello | undefined>;
  call(method: string, params: unknown, options?: { timeoutMs?: number }): Promise<unknown>;
}

/** The strings of a list a daemon sent; none when it is not a list. */
function strings(value: unknown): string[] {
  return Array.isArray(value) ? value.filter((v): v is string => typeof v === "string") : [];
}

/** The daemon at `url` through `daemonCall`, the CLI's one RPC path. */
export function httpTransport(ctx: Pick<CommandContext, "cwd" | "configPath">, url: string): DaemonTransport {
  return {
    url,
    async hello() {
      let answer: unknown;
      try {
        answer = await daemonCall(ctx, url, HELLO_METHOD, {
          client: `orrery/${readOrreryVersion()}`,
          ...helloOffer(),
        });
      } catch (error) {
        if (
          error instanceof DaemonRedirectError ||
          isAuthenticationFailure(error) ||
          (error instanceof OrreryError && error.code === "CONFIG_INVALID")
        )
          throw error;
        // It answered and would not shake hands with this client: an older release, most likely.
        return { methods: [], refused: true };
      }
      if (answer === undefined) return undefined;
      const hello = answer as { methods?: unknown; protocol?: ProtocolVersion; hookFields?: unknown };
      return {
        methods: strings(hello.methods),
        protocol: hello.protocol,
        hookFields: strings(hello.hookFields),
      };
    },
    async call(method, params, options) {
      let result: unknown;
      try {
        result = await daemonCall(ctx, url, method, params, options);
      } catch (error) {
        // `daemonCall` wraps a daemon's refusal as NOT_SUPPORTED with the daemon's code in details.
        const code = (error as OrreryError).details?.code;
        if (error instanceof OrreryError && typeof code === "string") {
          const prefix = `daemon refused '${method}': `;
          throw new OrreryError(
            code as OrreryError["code"],
            error.message.startsWith(prefix) ? error.message.slice(prefix.length) : error.message,
          );
        }
        throw error;
      }
      if (result === undefined)
        throw new OrreryError("NOT_SUPPORTED", `the daemon at ${url} stopped answering`, { url });
      return result;
    },
  };
}

/** One place `orrery hooks` acts: a daemon or this workspace's store. */
export interface HooksBackend {
  /** `daemon`: through the daemon's methods; `store`: on the workspace's store as its owner. */
  readonly kind: "daemon" | "store";
  /** The optional hook parameters the daemon takes (`hello.hookFields`); absent when it named none. */
  readonly hookFields?: readonly string[] | undefined;
  /** Where, for messages: `the daemon at <url>` or `this workspace's store`. */
  readonly where: string;
  call(method: string, params: unknown, options?: { timeoutMs?: number }): Promise<unknown>;
}

export interface ConnectOptions {
  readonly transport: DaemonTransport;
  /** The daemon was named (`--host`, `--port`, `ORRERY_DAEMON_URL`): no silent switch to the store. */
  readonly explicit: boolean;
  /** `--local`: the store, without asking any daemon. */
  readonly local: boolean;
  /** Says why the store is used although a daemon answered. */
  readonly note: (line: string) => void;
  /** Opens this workspace's store side (default: the real store). Tests replace it. */
  readonly openStore?: ((ctx: CommandContext) => Promise<HooksBackend>) | undefined;
}

const LOCAL_HINT = "; --local acts on this workspace's store directly, as its owner";

/** Why `hello` leaves `method` out, in words; `hooksOff` when the daemon has no hooks surface at all. */
export function missingMethod(hello: DaemonHello, method: string, url: string): { reason: string; hooksOff: boolean } {
  const minor = HOOK_METHOD_MINOR[method] ?? 130;
  const protocol = hello.protocol;
  if (hello.refused)
    return { reason: `the daemon at ${url} refused this client's handshake (an older release?)`, hooksOff: true };
  if (protocol && (protocol.major < 2 || (protocol.major === 2 && protocol.minor < minor)))
    return {
      reason: `the daemon at ${url} speaks protocol ${formatProtocolVersion(protocol)}, older than 2.${minor}, which added '${method}'`,
      hooksOff: true,
    };
  if (!hello.methods.includes(HOOKS_LIST_METHOD))
    return {
      reason: `the daemon at ${url} has hooks off: its configuration does not opt in with \`experimental: { hooks: true }\` and it was not started with ORRERY_EXPERIMENTAL=hooks`,
      hooksOff: true,
    };
  if (method === HOOKS_TEST_METHOD && hello.methods.includes(HOOKS_TRUST_METHOD))
    return {
      reason:
        `the daemon at ${url} does not offer '${method}': it has no authoritative check of every directory ` +
        "agents can write now (live sessions' included), and a test may run only after that check. " +
        "`orrery serve` before 0.10 cannot make that check, so it does not offer hook tests",
      hooksOff: false,
    };
  return {
    reason: `the daemon at ${url} does not offer '${method}' to this client (is it --read-only, or does the credential lack hooks.trust?)`,
    hooksOff: false,
  };
}

/**
 * The backend for `methods`: the daemon when it offers every one of them, else the store when
 * that is allowed (see the file comment), else a refusal that names why.
 */
export async function connectHooks(
  ctx: CommandContext,
  methods: readonly string[],
  options: ConnectOptions,
  { storeAllowed = true }: { storeAllowed?: boolean } = {},
): Promise<HooksBackend> {
  const { transport } = options;
  const openStore = options.openStore ?? storeBackend;
  if (options.local) {
    if (!storeAllowed)
      throw new OrreryError("NOT_SUPPORTED", `--local cannot ${methods.join(", ")}: only a daemon can`);
    return openStore(ctx);
  }
  const hint = storeAllowed ? LOCAL_HINT : "";
  const hello = await transport.hello();
  if (!hello) {
    if (options.explicit || !storeAllowed)
      throw new OrreryError(
        "NOT_SUPPORTED",
        `no daemon answers at ${transport.url}: start one with 'orrery serve'${options.explicit ? hint : ""}`,
        { url: transport.url },
      );
    return openStore(ctx);
  }
  const missing = methods.find((method) => !hello.methods.includes(method));
  if (missing === undefined)
    return {
      kind: "daemon",
      hookFields: hello.hookFields,
      where: `the daemon at ${transport.url}`,
      call: (m, p, o) => transport.call(m, p, o),
    };
  const { reason, hooksOff } = missingMethod(hello, missing, transport.url);
  if (!storeAllowed || !hooksOff) throw new OrreryError("NOT_SUPPORTED", `${reason}${hint}`);
  // A named daemon is the only target: never a switch to this workspace's store (#1945 review).
  if (options.explicit)
    throw new OrreryError(
      "NOT_SUPPORTED",
      `${reason}; it was named (--host, --port or ORRERY_DAEMON_URL), so nothing acts on this workspace's store instead${hint}`,
      { url: transport.url },
    );
  options.note(`note: ${reason}; acting on this workspace's store directly`);
  return openStore(ctx);
}

/** The model reads no actor for a review; this one could not act if it did. */
const REVIEW_ONLY: HookActor = {
  principal: { id: "review", kind: "local", permissions: new Set(), scope: UNRESTRICTED },
  audit: { record() {} },
  transport: "local",
};

/** The OS user acting on the store: the owner of its directories, or no one. */
function localOwner(configDir: string, storeDir: string): Principal {
  const user = userInfo();
  if (process.platform !== "win32")
    for (const dir of [configDir, storeDir]) {
      const owner = statSync(dir, { throwIfNoEntry: false })?.uid;
      if (owner !== undefined && owner !== user.uid)
        throw new OrreryError(
          "NOT_SUPPORTED",
          `${dir} belongs to another user; only its owner may trust or revoke hooks`,
        );
    }
  return { id: osUserPrincipalId(user), kind: "local", permissions: new Set(["hooks.trust"]), scope: UNRESTRICTED };
}

function appVersion(): string {
  try {
    return readOrreryVersion();
  } catch {
    return "unknown";
  }
}

/**
 * The store's side: the daemon's own hooks model (`hooksModel`) over this workspace's
 * configuration, trust store and hook journal, acting as the OS user who owns them. Each act is
 * audited in `auth/audit.jsonl` with transport `local`; the audit log is opened before the act, so
 * an act that cannot be audited is not taken. No `hooks.test` here.
 */
async function storeBackend(ctx: CommandContext): Promise<HooksBackend> {
  const { config, configDir: dir } = await loadConfig(ctx.cwd, ctx.configPath);
  const configDir = resolve(dir);
  const storeDir = resolve(configDir, config.storeDir);
  const privacy = storePrivacy();
  const store = openHookTrustStore(storeDir, {
    ...(privacy ? { privacy } : {}),
    serverDefinition: (server) => hookServerDefinition(config, server),
  });
  const journal = openHookJournal(storeDir);
  const workflows = (await loadWorkflows((await releaseAssets(config)).workflows, configDir)).list();
  const model = hooksModel({
    generation: () => ({ config, workflows }),
    configDir,
    trust: store,
    journal,
    acts: { store, journal },
  });
  // A trust or revoke may be the first thing to write the store, before any `serve`: enter its format
  // first, as every writer does, so the store it creates carries its marker (#2601).
  const actor = async (): Promise<HookActor> => {
    const principal = localOwner(configDir, storeDir);
    await enterStoreFormat(storeDir, { appVersion: appVersion(), mode: "write" });
    const auditDir = join(configDir, "auth");
    mkdirSync(auditDir, { recursive: true, mode: 0o700 });
    return { principal, audit: new FileAuditSink(join(auditDir, AUDIT_FILE)), transport: "local" };
  };
  return {
    kind: "store",
    where: "this workspace's store",
    async call(method, params) {
      const p = params as never;
      switch (method) {
        case HOOKS_LIST_METHOD:
          return model.list(p);
        case HOOKS_GET_METHOD:
          return model.get(p);
        case HOOKS_DELIVERIES_LIST_METHOD:
          return model.deliveries(p);
        case HOOKS_TRUST_METHOD: {
          // A review (no `reviewed`) acts as no one and writes nothing; only a trust needs the owner.
          const reviewed = (params as { reviewed?: unknown }).reviewed !== undefined;
          return model.trust(p, reviewed ? await actor() : REVIEW_ONLY);
        }
        case HOOKS_REVOKE_METHOD:
          return model.revoke(p, await actor());
        default:
          throw new OrreryError("NOT_SUPPORTED", `'${method}' runs only through a daemon`);
      }
    },
  };
}
