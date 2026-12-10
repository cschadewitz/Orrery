/**
 * `orrery hooks trust <ref>|--pending` and `orrery hooks revoke <ref>` (#1934, incubating flag
 * `hooks`; docs/hooks.md): trust and revocation by the OS user who owns the workspace, straight
 * against the store, with no daemon between. The daemon methods come with protocol 2.132 (#1944).
 *
 * The acting principal is the OS user's standalone principal (`osUserPrincipalId`) holding
 * `hooks.trust`, and only when this user owns the configuration's directory and the store's
 * (POSIX), the same rule as standalone secret use; on Windows the store refuses unless the
 * native boundary keeps its files private. Each act is written to `auth/audit.jsonl` beside the
 * configuration, as the daemon's are, with transport `local`: ids and digests only.
 *
 * Trusting prints what was trusted (the program's real path and digest, and the interpreter's
 * path) so the owner sees what will run. `--pending` trusts every declared hook that is not
 * trusted now, edited ones included: that is the explicit act after the owner has looked.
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
  "hooks trust <ref>|--pending | hooks revoke <ref>  Trust or revoke a hook (incubating, flag hooks): its definition and program as they are now. Against the store, no daemon needed.";

export const HOOKS_USAGE = `Incubating: needs ORRERY_INCUBATING=hooks.

  hooks trust <ref>        trust one hook, named by its reference
  hooks trust --pending    trust every declared hook that is not trusted now
  hooks revoke <ref>       end trust in a hook; every run sees it at its next hook call

A reference is daemon/<id>, workflow/<workflowId>/<id> or node/<workflowId>/<nodeId>/<id>.
Trusting copies the program's bytes into the store; that copy is what runs. Only the owner of
the workspace's configuration and store may do either; each act is written to auth/audit.jsonl.
`;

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
  const pending = ctx.flags.pending === true;
  if ((sub !== "trust" && sub !== "revoke") || rest.length || (sub === "revoke" && pending) || !ref === !pending) {
    ctx.err(HOOKS_USAGE);
    return 1;
  }
  const { config, configDir: dir } = await loadConfig(ctx.cwd, ctx.configPath);
  const configDir = resolve(dir);
  const storeDir = resolve(configDir, config.storeDir);
  const principal = localOwner(configDir, storeDir);
  const privacy = storePrivacy();
  const acts: HookTrustActs = {
    store: openHookTrustStore(storeDir, privacy ? { privacy } : {}),
    audit: auditLog(configDir),
    transport: "local",
  };
  if (sub === "revoke") {
    if (await revokeHookAs(principal, ref!, acts)) {
      ctx.out(`revoked ${ref}`);
      return 0;
    }
    ctx.err(`${ref} was not trusted`);
    return 1;
  }
  const workflows = await loadWorkflows((await releaseAssets(config)).workflows, configDir);
  const declared: DeclaredHook[] = [...daemonHooks(config), ...workflows.list().flatMap((w) => workflowHooks(w))];
  const context = hookTrustContext(config, configDir);
  let targets: DeclaredHook[];
  if (pending) {
    targets = [];
    for (const hook of declared) if (!(await acts.store.check(hook, context.variables)).trusted) targets.push(hook);
    if (!targets.length) ctx.out("no hook is waiting for trust");
  } else {
    const hook = declared.find((candidate) => candidate.ref === ref);
    if (!hook) {
      ctx.err(`no hook ${ref} is declared in this workspace's configuration or workflows`);
      return 1;
    }
    targets = [hook];
  }
  let failed = 0;
  for (const hook of targets) {
    try {
      const trust = await trustHookAs(principal, { hook, ...context }, acts);
      ctx.out(`trusted ${hook.ref}`);
      if (trust.programPath) ctx.out(`  program      ${trust.programPath}  ${trust.programDigest}`);
      if (trust.interpreterPath) ctx.out(`  interpreter  ${trust.interpreterPath}`);
    } catch (error) {
      if (!(error instanceof OrreryError)) throw error;
      failed++;
      ctx.err(`not trusted ${hook.ref}: ${error.message}`);
    }
  }
  return failed ? 1 : 0;
}
