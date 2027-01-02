/**
 * `orrery triggers ...` (#449; experimental flag `feedback-triggers`, #1852): enroll a GitHub
 * repository for feedback-triggered workflows, and list, disable, enable or unenroll it.
 *
 *   triggers enroll github <owner>/<repo> --reviewer <login>... --source-secret <id>
 *       --publish-secret <id> --agent <id> --verify '<json argv>'... [--prepare '<json argv>']
 *       [--workflow address-feedback] [--protected-branch <pattern>]... [--opt-out-label <name>]
 *   triggers enroll --update <bindingId>
 *   triggers list [--json]
 *   triggers disable <bindingId>
 *   triggers enable <bindingId>
 *   triggers unenroll <bindingId>
 *
 * Run on the daemon's machine by the owner, like `orrery auth issue` and `orrery remote enroll`:
 * it writes the workspace's bindings file beside the config (FileFeedbackBindingStore) and the
 * binding's restricted trigger principal into the credentials file, both of which the daemon
 * re-reads. Every subcommand refuses while the flag is off.
 *
 * Command vectors are JSON arrays of strings (`--verify '["pnpm","test"]'`), never a shell line
 * split by a guess.
 */
import {
  featureEnabled,
  featureTurnOn,
  FeedbackArgvSchema,
  OrreryError,
  setProcessOptIns,
  type FeedbackArgv,
  type FeedbackBinding,
  type OrreryConfig,
  secretDefinition,
} from "@orrery/core";
import {
  enrollFeedbackRepository,
  setFeedbackBindingEnabled,
  unenrollFeedbackBinding,
  updateFeedbackProfile,
  type FeedbackProfileCheck,
  type FeedbackProviderDirectory,
  type FeedbackTriggerPrincipals,
} from "@orrery/engine";
import {
  feedbackEnrollmentToken,
  feedbackSecretGrantEntry,
  FeedbackSecretRefused,
  issueTriggerPrincipal,
  type FeedbackSecretGrant,
  openAuthDirectory,
  reconcileTriggerPrincipals,
  revokeTriggerPrincipalsFor,
} from "@orrery/daemon";
import { GITHUB_API_URL, GitHubReadClient, GitHubRequestError } from "@orrery/integrations/github";
import {
  enterStoreFormat,
  FileFeedbackBindingStore,
  workspaceIdentity,
  type FeedbackBindingStore,
} from "@orrery/store";
import { join, resolve } from "node:path";
import { loadConfig, workspaceOptIns } from "../bootstrap.js";
import { workspaceProfileCheck } from "../feedback-profile.js";
import { readOrreryVersion } from "../version.js";
import { daemonAddress, type CommandContext } from "./index.js";
import { triggersStatusCommand } from "./triggers-status.js";
import type { FeedbackSealedVerifyHost } from "../feedback-sealed-verify.js";

export const TRIGGERS_HELP =
  "triggers <enroll|list|status|disable|enable|unenroll> ...  Feedback triggers (experimental, flag feedback-triggers): enroll a GitHub repository so reviews on its pull requests start address-feedback runs.";

export const TRIGGERS_USAGE = `Experimental: needs experimental: { feedback-triggers: true } in orrery.config.yaml (or
ORRERY_EXPERIMENTAL=feedback-triggers). Not a certified execution guard.

  triggers enroll github <owner>/<repo> --reviewer <login> [--reviewer <login>...]
      --source-secret <id> --publish-secret <id> --agent <id>
      --verify '<json argv>' [--verify ...] [--prepare '<json argv>']
      [--workflow address-feedback] [--protected-branch <pattern>...] [--opt-out-label <name>]
  triggers enroll --update <bindingId>   re-verify the execution profile and accept its digest
  triggers list [--json]
  triggers status [<bindingId>] [--json]   where each binding stands, from the running daemon, and
                                   whether this host offers sealed verify (feedbackTriggers.verifyIsolation)
  triggers disable <bindingId>     stop intake and new runs; a started run's commands are refused
  triggers enable <bindingId>
  triggers unenroll <bindingId>    remove a disabled binding
`;

/** What the command reaches outside this process. Tests inject both. */
export interface TriggersCommandDeps {
  /** The provider, read with the binding's source secret. */
  directory(input: { config: unknown; configDir: string; sourceSecret: string }): Promise<FeedbackProviderDirectory>;
  checkProfile(input: { cwd: string; configPath: string | undefined }): FeedbackProfileCheck;
  store?(configDir: string): FeedbackBindingStore;
  /** The workspace's credential store by default (`auth/` beside the config). */
  principals?(configDir: string): WorkspaceTriggerPrincipals;
  /** `triggers status`: the host asked for sealed verify; this system's by default. */
  sealedVerifyHost?: FeedbackSealedVerifyHost;
}

export interface WorkspaceTriggerPrincipals extends FeedbackTriggerPrincipals {
  /** Revoke every live trigger credential no binding names (`reconcileTriggerPrincipals`). */
  reconcile?(bindings: FeedbackBindingStore): Promise<string[]>;
}

/**
 * The token grant for a binding's two secrets as `config` pins them now (`feedbackSecretGrantEntry`):
 * refused, with the reason, for a secret the daemon could not read for that use.
 */
export function triggerTokenGrant(
  config: Pick<OrreryConfig, "secrets" | "hosts">,
  binding: Pick<FeedbackBinding, "sourceSecret" | "publishSecret">,
): FeedbackSecretGrant {
  const host = (id: string) => config.hosts.find((h) => h.id === id);
  const uses = [
    [binding.sourceSecret, "feedback-source"],
    [binding.publishSecret, "feedback-publisher"],
  ] as const;
  return uses.map(([id, purpose]) => {
    const refused = (code: string) =>
      new OrreryError(
        "CONFIG_INVALID",
        `'${id}' cannot be a feedback trigger token (${code}): pin it to the provider's API endpoint ` +
          `with purpose ${purpose}, provider env, on a local host`,
      );
    let entry: FeedbackSecretGrant[number];
    try {
      entry = feedbackSecretGrantEntry(config.secrets, host, id);
    } catch (error) {
      if (error instanceof FeedbackSecretRefused) throw refused(error.code);
      throw error;
    }
    if (entry.purpose !== purpose) throw refused("wrong-purpose");
    return entry;
  });
}

/**
 * Trigger principals in the workspace's own credentials file, which the daemon re-reads. Each is
 * issued with its binding's token grant (`triggerTokenGrant`), which the daemon's token reads check.
 */
export function workspaceTriggerPrincipals(
  configDir: string,
  config: Pick<OrreryConfig, "secrets" | "hosts">,
): WorkspaceTriggerPrincipals {
  const { credentials } = openAuthDirectory(join(configDir, "auth"));
  return {
    issue: (binding) => issueTriggerPrincipal(credentials, binding, triggerTokenGrant(config, binding)),
    revokeForBinding: (binding) => revokeTriggerPrincipalsFor(credentials, binding),
    reconcile: (bindings) => reconcileTriggerPrincipals(credentials, bindings),
  };
}

/**
 * The provider as enrollment reads it: GitHub's read client on `https://api.github.com` (GitHub
 * Enterprise is not served yet), with the binding's source token read in this process, from its
 * own environment, by `feedbackEnrollmentToken` (pinned for `feedback-source` to that endpoint;
 * checked per request). Only `GET`s: the repository and reviewers by name, the token's account,
 * and the opt-out label. Run the command with the source secret's variable set, as `serve` has it.
 */
export function githubEnrollmentDirectory(
  input: { config: Pick<OrreryConfig, "secrets" | "hosts">; sourceSecret: string },
  options: {
    baseUrl?: string;
    fetch?: typeof fetch;
    read?: Parameters<typeof feedbackEnrollmentToken>[0]["read"];
  } = {},
): FeedbackProviderDirectory {
  const { config, sourceSecret } = input;
  const client = new GitHubReadClient({
    baseUrl: options.baseUrl ?? GITHUB_API_URL,
    ...(options.fetch ? { fetch: options.fetch } : {}),
    token: feedbackEnrollmentToken(
      {
        secrets: () => config.secrets,
        host: (id) => config.hosts.find((h) => h.id === id),
        ...(options.read ? { read: options.read } : {}),
      },
      sourceSecret,
    ),
  });
  const ask = async <T>(what: string, call: () => Promise<T>): Promise<T> => {
    try {
      return await call();
    } catch (error) {
      if (error instanceof FeedbackSecretRefused)
        throw new OrreryError(
          "CONFIG_INVALID",
          error.code === "missing"
            ? `the source token '${sourceSecret}' is not set in this process's environment`
            : `the source token '${sourceSecret}' cannot be read for enrollment (${error.code})`,
        );
      if (error instanceof GitHubRequestError) {
        const reason =
          error.kind === "not-found"
            ? "not found, or the source token cannot see it"
            : error.kind === "unauthorized"
              ? "the source token was refused"
              : error.kind;
        throw new OrreryError("CONFIG_INVALID", `GitHub: ${what}: ${reason}`);
      }
      throw error;
    }
  };
  return {
    repository: (fullName) => {
      const [owner = "", name = ""] = fullName.split("/");
      return ask(`repository ${fullName}`, async () => {
        const repository = await client.repositoryByName(owner, name);
        return { id: repository.id, fullName: repository.fullName };
      });
    },
    user: (login) =>
      ask(`user ${login}`, async () => {
        const user = await client.user(login);
        return { id: user.id, login: user.login };
      }),
    tokenAccount: () =>
      ask("the source token's account", async () => {
        const user = await client.authenticatedUser();
        return { id: user.id, login: user.login };
      }),
    label: (repositoryId, name) => ask(`label '${name}'`, () => client.label(repositoryId, name)),
  };
}

/** The GitHub provider and the workspace's profile check; tests inject both. */
export const DEFAULT_TRIGGERS_DEPS: TriggersCommandDeps = {
  directory: async ({ config, sourceSecret }) =>
    githubEnrollmentDirectory({ config: config as Pick<OrreryConfig, "secrets" | "hosts">, sourceSecret }),
  checkProfile: ({ cwd, configPath }) => workspaceProfileCheck(cwd, configPath),
};

const orreryVersion = (): string => {
  try {
    return readOrreryVersion();
  } catch {
    return "unknown";
  }
};
const strings = (value: unknown): string[] =>
  Array.isArray(value) ? value.map(String) : typeof value === "string" ? [value] : [];
const single = (ctx: CommandContext, name: string): string | undefined => {
  const value = ctx.flags[name];
  if (Array.isArray(value)) throw new OrreryError("CONFIG_INVALID", `--${name} is given once`);
  return typeof value === "string" ? value : undefined;
};
const required = (ctx: CommandContext, name: string): string => {
  const value = single(ctx, name);
  if (!value) throw new OrreryError("CONFIG_INVALID", `triggers enroll needs --${name}`);
  return value;
};

/** One `--verify`/`--prepare` value: a JSON array of strings, the command first. */
export function parseArgv(flag: string, text: string): FeedbackArgv {
  let parsed: unknown;
  try {
    parsed = JSON.parse(text);
  } catch {
    throw new OrreryError("CONFIG_INVALID", `--${flag} takes a JSON array of strings, such as '["pnpm","test"]'`);
  }
  const result = FeedbackArgvSchema.safeParse(parsed);
  if (!result.success)
    throw new OrreryError("CONFIG_INVALID", `--${flag} takes a JSON array of strings, the command first`);
  return result.data;
}

function describe(binding: FeedbackBinding): string {
  const state = binding.reason ? `${binding.state} (${binding.reason})` : binding.state;
  const reviewers = binding.reviewers.map((r) => r.login).join(", ");
  return `${binding.bindingId}  ${binding.repositoryName} (#${binding.repositoryId})  ${state}  rev ${binding.revision}  reviewers: ${reviewers}`;
}

export async function triggersCommand(
  ctx: CommandContext,
  deps: TriggersCommandDeps = DEFAULT_TRIGGERS_DEPS,
): Promise<number> {
  // On where this workspace's configuration opts in, or the environment names the flag.
  setProcessOptIns(await workspaceOptIns(ctx.cwd, ctx.configPath));
  if (!featureEnabled("feedback-triggers"))
    throw new OrreryError("NOT_SUPPORTED", `feedback triggers are off; turn on ${featureTurnOn("feedback-triggers")}`);
  const [sub, ...args] = ctx.positionals;
  // Through the running daemon, read-only (#1852, C7): no store opened here; the config file is only read.
  if (sub === "status") return triggersStatusCommand(ctx, args, daemonAddress(ctx), deps.sealedVerifyHost);
  const { config, configDir } = await loadConfig(ctx.cwd, ctx.configPath);
  const store = deps.store?.(configDir) ?? FileFeedbackBindingStore.forConfigDir(configDir);
  const principals = () => deps.principals?.(configDir) ?? workspaceTriggerPrincipals(configDir, config);
  const oneId = () => {
    if (args.length !== 1) throw new OrreryError("CONFIG_INVALID", `triggers ${sub} takes one binding id`);
    return args[0]!;
  };
  switch (sub) {
    case "enroll": {
      if (ctx.flags.update) {
        const binding = await updateFeedbackProfile(
          store,
          deps.checkProfile({ cwd: ctx.cwd, configPath: ctx.configPath }),
          oneId(),
        );
        ctx.out(describe(binding));
        ctx.out(
          `The execution profile is re-verified; its digest is ${binding.profileDigest}. ` +
            "The digest detects a changed profile; it is not an enforcement or a certification.",
        );
        return 0;
      }
      const [provider, repository, ...extra] = args;
      if (provider !== "github" || !repository || extra.length)
        throw new OrreryError("CONFIG_INVALID", "usage: triggers enroll github <owner>/<repo> ...");
      const sourceSecret = required(ctx, "source-secret");
      const publishSecret = required(ctx, "publish-secret");
      for (const id of [sourceSecret, publishSecret])
        if (!secretDefinition(config.secrets, id))
          throw new OrreryError("CONFIG_INVALID", `'${id}' is not a configured secret (secrets: in the config)`);
      if (sourceSecret === publishSecret)
        throw new OrreryError("CONFIG_INVALID", "the source and publish secrets are two different secrets");
      // Refused here, before anything is stored, when the daemon could not read either for its use.
      triggerTokenGrant(config, { sourceSecret, publishSecret });
      const verify = strings(ctx.flags.verify).map((text) => parseArgv("verify", text));
      if (!verify.length) throw new OrreryError("CONFIG_INVALID", "triggers enroll needs at least one --verify");
      const prepareText = single(ctx, "prepare");
      const agents = strings(ctx.flags.agent);
      if (agents.length !== 1) throw new OrreryError("CONFIG_INVALID", "triggers enroll needs one --agent");
      const optOutLabel = single(ctx, "opt-out-label");
      const protectedBranches = strings(ctx.flags["protected-branch"]);
      // Enrollment may be the first thing to write the store (before any `serve`): enter its
      // format first, as every writer does, so the store it creates carries its marker (#2326).
      const storeDir = resolve(configDir, config.storeDir);
      await enterStoreFormat(storeDir, { appVersion: orreryVersion(), mode: "write" });
      const binding = await enrollFeedbackRepository(
        {
          workspaceId: await workspaceIdentity(storeDir),
          repository,
          reviewers: strings(ctx.flags.reviewer),
          sourceSecret,
          publishSecret,
          workflowId: single(ctx, "workflow") ?? "address-feedback",
          agentId: agents[0]!,
          ...(prepareText !== undefined ? { prepare: parseArgv("prepare", prepareText) } : {}),
          verify,
          ...(protectedBranches.length ? { protectedBranches: ["main", "release/*", ...protectedBranches] } : {}),
          ...(optOutLabel !== undefined ? { optOutLabel } : {}),
        },
        {
          store,
          directory: await deps.directory({ config, configDir, sourceSecret }),
          checkProfile: deps.checkProfile({ cwd: ctx.cwd, configPath: ctx.configPath }),
          principals: principals(),
        },
      );
      if (ctx.flags.json) ctx.out(JSON.stringify(binding, null, 2));
      else {
        ctx.out(describe(binding));
        ctx.out("Enrolling: nothing is dispatched until the daemon has taken the repository's baseline.");
      }
      return 0;
    }
    case "list": {
      if (args.length) throw new OrreryError("CONFIG_INVALID", "triggers list takes no arguments");
      const bindings = await store.list();
      if (ctx.flags.json) ctx.out(JSON.stringify(bindings, null, 2));
      else if (!bindings.length) ctx.out("No repository is enrolled.");
      else for (const binding of bindings) ctx.out(describe(binding));
      return 0;
    }
    case "disable":
    case "enable": {
      const binding = await setFeedbackBindingEnabled(store, oneId(), sub === "enable");
      ctx.out(describe(binding));
      return 0;
    }
    case "unenroll": {
      const owner = principals();
      const binding = await unenrollFeedbackBinding(store, owner, oneId());
      ctx.out(`Unenrolled ${binding.bindingId} (${binding.repositoryName}); its trigger principal is revoked.`);
      // Also revoke any trigger credential an earlier enrollment or unenrollment left behind.
      const orphans = (await owner.reconcile?.(store)) ?? [];
      if (orphans.length) ctx.out(`Revoked ${orphans.length} trigger credential(s) that no binding named.`);
      return 0;
    }
    default:
      throw new OrreryError("CONFIG_INVALID", `usage: orrery ${TRIGGERS_HELP.split("  ")[0]}`);
  }
}
