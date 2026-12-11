/**
 * `orrery hooks pending`, `orrery hooks trust <ref>` and `orrery hooks revoke <ref>` (#1934,
 * incubating flag `hooks`; docs/hooks.md): review, trust and revocation by the OS user who owns
 * the workspace, straight against the store, with no daemon between. The daemon methods come with
 * protocol 2.132 (#1944).
 *
 * The acting principal is the OS user's standalone principal (`osUserPrincipalId`) holding
 * `hooks.trust`, and only when this user owns the configuration's directory and the store's
 * (POSIX), the same rule as standalone secret use; on Windows the store refuses unless the
 * native boundary keeps its files private. Each act is written to `auth/audit.jsonl` beside the
 * configuration, as the daemon's are, with transport `local`: ids and digests only.
 *
 * Trust is two steps, so that what is trusted is exactly what the owner looked at. `hooks trust
 * <ref>` alone, and `hooks pending` for every hook not trusted now, trust nothing: they show the
 * review (the definition digest, the program's real path and digest, the interpreter's path) and
 * the command that trusts it. That command names those digests (`--definition`, `--program`,
 * `--interpreter`), and the store refuses it if the definition or the program's bytes have
 * changed since. Nothing trusts several hooks at once.
 */
import { mkdirSync, statSync } from "node:fs";
import { join, resolve } from "node:path";
import { userInfo } from "node:os";
import {
  daemonHooks,
  featureEnabled,
  loadWorkflows,
  OrreryError,
  workflowHooks,
  type DeclaredHook,
} from "@orrery/core";
import type { HookTrustReview } from "@orrery/store";
import {
  AUDIT_FILE,
  FileAuditSink,
  hookTrustContext,
  revokeHookAs,
  trustHookAs,
  UNRESTRICTED,
  type AuditSink,
  type HookTrustActs,
  type Principal,
} from "@orrery/daemon";
import { openHookTrustStore } from "@orrery/store";
import { loadConfig, releaseAssets } from "../bootstrap.js";
import { osUserPrincipalId } from "../local-secret-use.js";
import { storePrivacy } from "../store-privacy.js";
import type { CommandContext } from "./index.js";

export const HOOKS_HELP =
  "hooks pending | hooks trust <ref> [--definition d --program d --interpreter p] | hooks revoke <ref>  Review, trust or revoke a hook (incubating, flag hooks): exactly the definition and program reviewed. Against the store, no daemon needed.";

export const HOOKS_USAGE = `Incubating: needs ORRERY_INCUBATING=hooks.

  hooks pending            review every declared hook that is not trusted now; trusts nothing
  hooks trust <ref>        review one hook; trusts nothing
  hooks trust <ref> --definition <digest> [--program <digest>] [--interpreter <path>]
                           trust exactly what the review showed; refused if it has changed since
  hooks revoke <ref>       end trust in a hook; every run sees it at its next hook call

A reference is daemon/<id>, workflow/<workflowId>/<id> or node/<workflowId>/<nodeId>/<id>.
Saving or applying a configuration never trusts a hook. Trusting copies the program's bytes
into the store; that copy is what runs. Only the owner of the workspace's configuration and
store may trust or revoke; each act is written to auth/audit.jsonl.
`;

/** The review of one hook, and the command that trusts exactly it. */
function showReview(out: (line: string) => void, review: HookTrustReview): void {
  out(`  definition   ${review.definitionDigest}`);
  if (review.programPath) out(`  program      ${review.programPath}  ${review.programDigest}`);
  if (review.interpreterPath) out(`  interpreter  ${review.interpreterPath}`);
  const words = [
    "orrery hooks trust",
    review.ref,
    `--definition ${review.definitionDigest}`,
    ...(review.programDigest ? [`--program ${review.programDigest}`] : []),
    ...(review.interpreterPath ? [`--interpreter ${JSON.stringify(review.interpreterPath)}`] : []),
  ];
  out(`  to trust it: ${words.join(" ")}`);
}

/** The digests a trust request names, or `undefined` when it names none (a review). */
function reviewedFlags(ctx: CommandContext, ref: string): HookTrustReview | undefined {
  const flag = (name: string): string | undefined => {
    const value = ctx.flags[name];
    return typeof value === "string" ? value : undefined;
  };
  const definitionDigest = flag("definition");
  const programDigest = flag("program");
  const interpreterPath = flag("interpreter");
  if (definitionDigest === undefined) {
    if (programDigest !== undefined || interpreterPath !== undefined)
      throw new OrreryError("CONFIG_INVALID", "--program and --interpreter go with the --definition that was reviewed");
    return undefined;
  }
  return {
    ref,
    definitionDigest,
    ...(programDigest !== undefined ? { programDigest } : {}),
    ...(interpreterPath !== undefined ? { interpreterPath } : {}),
  };
}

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

/** The workspace's audit log, opened before anything is acted on: an act that cannot be audited is not taken. */
function auditLog(configDir: string): AuditSink {
  const dir = join(configDir, "auth");
  mkdirSync(dir, { recursive: true, mode: 0o700 });
  return new FileAuditSink(join(dir, AUDIT_FILE));
}

export async function hooksCommand(ctx: CommandContext): Promise<number> {
  if (!featureEnabled("hooks"))
    throw new OrreryError(
      "NOT_SUPPORTED",
      "hooks are off: they are incubating; set ORRERY_INCUBATING=hooks to try them",
    );
  const [sub, ref, ...rest] = ctx.positionals;
  const usable =
    (sub === "pending" && ref === undefined) || ((sub === "trust" || sub === "revoke") && ref !== undefined);
  if (!usable || rest.length) {
    ctx.err(HOOKS_USAGE);
    return 1;
  }
  const reviewed = sub === "trust" ? reviewedFlags(ctx, ref!) : undefined;
  const { config, configDir: dir } = await loadConfig(ctx.cwd, ctx.configPath);
  const configDir = resolve(dir);
  const storeDir = resolve(configDir, config.storeDir);
  const privacy = storePrivacy();
  const store = openHookTrustStore(storeDir, privacy ? { privacy } : {});
  if (sub === "revoke" || reviewed) {
    const principal = localOwner(configDir, storeDir);
    const acts: HookTrustActs = { store, audit: auditLog(configDir), transport: "local" };
    if (sub === "revoke") {
      if (await revokeHookAs(principal, ref!, acts)) {
        ctx.out(`revoked ${ref}`);
        return 0;
      }
      ctx.err(`${ref} was not trusted`);
      return 1;
    }
    const hook = (await declaredHooks(config, configDir)).find((candidate) => candidate.ref === ref);
    if (!hook) return undeclared(ctx, ref!);
    try {
      const trust = await trustHookAs(
        principal,
        { hook, ...hookTrustContext(config, configDir), reviewed: reviewed! },
        acts,
      );
      ctx.out(`trusted ${hook.ref}`);
      if (trust.programPath) ctx.out(`  program      ${trust.programPath}  ${trust.programDigest}`);
      if (trust.interpreterPath) ctx.out(`  interpreter  ${trust.interpreterPath}`);
      return 0;
    } catch (error) {
      if (!(error instanceof OrreryError)) throw error;
      ctx.err(`not trusted ${hook.ref}: ${error.message}`);
      return 1;
    }
  }
  // A review: trusts nothing, writes nothing.
  const declared = await declaredHooks(config, configDir);
  const context = hookTrustContext(config, configDir);
  let targets: DeclaredHook[];
  if (sub === "pending") {
    targets = [];
    for (const hook of declared) if (!(await store.check(hook, context.variables)).trusted) targets.push(hook);
    if (!targets.length) {
      ctx.out("no hook is waiting for trust");
      return 0;
    }
  } else {
    const hook = declared.find((candidate) => candidate.ref === ref);
    if (!hook) return undeclared(ctx, ref!);
    targets = [hook];
  }
  for (const hook of targets) {
    const check = await store.check(hook, context.variables);
    ctx.out(`${hook.ref}  ${check.trusted ? "trusted" : `not trusted (${check.reason})`}`);
    try {
      showReview(ctx.out, await store.inspect({ hook, ...context }));
    } catch (error) {
      if (!(error instanceof OrreryError)) throw error;
      ctx.out(`  cannot be trusted: ${error.message}`);
    }
  }
  // Only `pending` reports success: `trust <ref>` without the reviewed digests trusted nothing.
  return sub === "pending" ? 0 : 1;
}

async function declaredHooks(config: Awaited<ReturnType<typeof loadConfig>>["config"], configDir: string) {
  const workflows = await loadWorkflows((await releaseAssets(config)).workflows, configDir);
  return [...daemonHooks(config), ...workflows.list().flatMap((w) => workflowHooks(w))];
}

function undeclared(ctx: CommandContext, ref: string): number {
  ctx.err(`no hook ${ref} is declared in this workspace's configuration or workflows`);
  return 1;
}
