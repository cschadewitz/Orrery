/**
 * `orrery remote add [user@]host`: make a reachable Linux machine a managed Orrery server in one
 * step (#881), from a terminal. The same setup as the desktop app's "Add a machine": this
 * checkout's `tools/deploy/orrery-server-setup.py`, with its managed adapter embedded, runs on
 * the server over Orrery's own config-free ssh. It installs this version's signed server bundle,
 * the wrappers and the systemd user unit, and starts and checks the daemon; a re-run verifies
 * and repairs. A Windows machine (#1238) runs `tools/deploy/orrery-server-setup.ps1` in its own
 * Windows PowerShell instead, which downloads and verifies the bundle there and runs the daemon
 * as a scheduled task.
 *
 * Nothing is installed on a key nobody confirmed: the first run only inspects, read only and
 * with a first-seen host key held aside rather than pinned, and prints the host keys, the
 * account, what it would do, and a code bound to all of it. Running again with `--confirm CODE`
 * inspects again, and only when the code still matches what the server presents pins those
 * keys (in `~/.config/orrery/known_hosts/`) and runs the setup over a pinned-only connection, as
 * exactly the confirmed account.
 *
 * It issues no credential and prints none: sign in from the app, whose profile for the
 * machine runs the managed launcher this prints (`ServerSetupResult.command`).
 *
 * With the experimental `tailnet-hosts` flag (#1225), `--tailnet` names a machine on this
 * computer's tailnet instead of a host (`build-1`, its full MagicDNS name, or its node ID): ssh
 * dials that node's current address, a Tailscale SSH check-mode login prints its approval link,
 * and the host keys the tailnet advertises are what ssh checks the server against (#1227).
 * `--push-bundle` carries the signed bundle from this computer for a host with no internet
 * access (#1234). `orrery remote push-repo` puts a repository on such a server from this computer,
 * through the host key `remote add` pinned (#1235), and `orrery remote copy-workflows` copies this
 * workspace's workflows there and lists them in its configuration (#1235). `orrery remote agent install|status|login`
 * installs a pinned agent there from this computer and signs it in with the agent's own device
 * code, approved in this computer's browser (#1236).
 */
import { existsSync, mkdirSync, renameSync, rmSync } from "node:fs";
import { homedir } from "node:os";
import { basename, dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { OrreryError, setProcessOptIns } from "@orrery/core";
import { workspaceOptIns } from "../bootstrap.js";
import { ConnectionProfileSchema, profileIdFor, SshTunnel } from "@orrery/protocol/remote-access";
import {
  confirmationCode,
  confirmedResult,
  discoverServer,
  dropDiscovery,
  enrollDiscovered,
  keyFingerprints,
  launcherCommand,
  windowsSshBootstrap,
  readSetup,
  setupInvocation,
  SETUP_SCRIPT,
  type InspectOutcome,
  type ServerOs,
  type SetupOutcome,
  type SetupTunnel,
} from "@orrery/protocol/server-setup";
import {
  bindingFor,
  findTailnetPeer,
  readTailnet,
  TAILNET_TURN_ON,
  tailnetEnabled,
  tailnetHostResolver,
  tailnetLoginOrigins,
  type ReadTailnetOptions,
  type TailnetPeer,
} from "@orrery/protocol/tailnet";
import {
  dropCourier,
  httpsFetch,
  prepareCourier,
  pushCourier,
  type CourierFetch,
} from "@orrery/protocol/server-courier";
import {
  bundleRepository,
  hostRepositories,
  localGit,
  pushRepository,
  refsToPush,
  repositoryName,
  RepositoryRefused,
  workspaceSnippet,
  type LocalGit,
} from "@orrery/protocol/server-repository";
import {
  hostAgent,
  hostAgentEntry,
  hostAgentSettings,
  hostAgentSignInCommand,
  hostAgentsProgram,
  hostAgentStatus,
  HostAgentRefused,
  HOST_AGENTS,
  installHostAgent,
  prepareHostAgent,
  signInHostAgent,
} from "@orrery/protocol/server-agents";
import { readOrreryVersion } from "../version.js";
import type { CommandContext } from "./index.js";
import { remoteEnrollCommand, remoteUnenrollCommand } from "./remote-enroll.js";
import { ConfigModel } from "@orrery/daemon";
import { copyWorkflowFiles, serverRoot, workflowCatalog, WorkflowCopyRefused } from "@orrery/protocol/server-workflows";
import { loadConfig } from "../bootstrap.js";
import { applyServerConfig, type ServerWorkflowWants } from "./remote-server-config.js";
import {
  hostSetupBinding,
  hostSetupDone,
  markHostSetupStep,
  newHostSetupJournal,
  resumeHostSetup,
  type HostSetupBinding,
  type HostSetupJournal,
} from "@orrery/protocol/host-setup";
import {
  continueHostSetup,
  dropHostSetupJournal,
  hostSetupJournalFile,
  hostSetupPlan,
  hostSetupRequested,
  readHostSetupJournal,
  type HostSetupPlan,
  writeHostSetupJournal,
} from "./remote-setup.js";

const ORRERY_VERSION = readOrreryVersion();

/** This checkout's setup files; a bundled CLI carries none. */
export function setupScripts(): string | undefined {
  const dir = fileURLToPath(new URL("../../../../tools/deploy/", import.meta.url));
  return existsSync(join(dir, SETUP_SCRIPT)) ? dir : undefined;
}

/**
 * Where the CLI keeps the host keys it pinned for `id`: one file per server, like the app's.
 * A server pinned only under the folder from before the rename to Orrery has its pin moved here
 * once: without it the next connection would trust whatever key it is shown. The marks that a pin
 * was enrolled go first and the pin itself last, so an interrupted move is resumed, and refused
 * by {@link pinState} until then.
 */
function pinFile(id: string): string {
  const base = process.env.XDG_CONFIG_HOME || join(homedir(), ".config");
  const file = join(base, "orrery", "known_hosts", id);
  const legacy = join(base, "orca", "known_hosts", id); // rename-keep: pins from before the rename, moved once
  if (!existsSync(file))
    for (const suffix of [".enrolled", ".jump.enrolled", ".jump", ""]) {
      if (!existsSync(legacy + suffix) || existsSync(file + suffix)) continue;
      mkdirSync(dirname(file), { recursive: true, mode: 0o700 });
      renameSync(legacy + suffix, file + suffix);
    }
  return file;
}

function port(value: unknown, flag: string): number | undefined {
  if (value === undefined) return undefined;
  const n = Number(value);
  if (typeof value !== "string" || !Number.isInteger(n) || n < 1 || n > 65535)
    throw new OrreryError("CONFIG_INVALID", `${flag} must be a port number from 1 to 65535`);
  return n;
}

const RESULT_WORDS = {
  ok: "already done",
  changed: "done",
  repaired: "repaired",
  warning: "warning",
  refused: "refused",
  failed: "failed",
} as const;

export async function remoteCommand(
  ctx: CommandContext,
  deps: {
    tunnel?: (options: ConstructorParameters<typeof SshTunnel>[0]) => SetupTunnel;
    scripts?: string;
    version?: string;
    /** Test seams for `--tailnet` and `--push-bundle`. */
    tailnet?: ReadTailnetOptions;
    courierFetch?: CourierFetch;
    cacheDir?: string;
    /** Test seam for `push-repo`: git on this computer. */
    git?: LocalGit;
    /** Test seams for the zero-touch setup's journal (#1233). */
    stateDir?: string;
    now?: () => string;
    enroll?: (ctx: CommandContext, id: string, keys: readonly string[]) => Promise<number>;
    /** Test seam: requests to the server's daemon through the tunnel. */
    serverFetch?: typeof fetch;
  } = {},
): Promise<number> {
  // `orrery remote enroll <id>` (#883): delegation's one-time trust step for a configured remote.
  if (ctx.positionals[0] === "enroll") return remoteEnrollCommand(ctx);
  // `orrery remote unenroll <id> --coordinator` (#1897): take back the coordinator's credential.
  if (ctx.positionals[0] === "unenroll") return remoteUnenrollCommand(ctx);
  // The experimental `tailnet-hosts` feature (#1225) is on where this workspace's configuration
  // turns it on (`experimental: { tailnet-hosts: true }`), or `ORRERY_EXPERIMENTAL` names it.
  if (!deps.tailnet?.features) setProcessOptIns(await workspaceOptIns(ctx.cwd, ctx.configPath));
  const [sub, destination, ...extra] = ctx.positionals;
  if (sub === "push-repo" && destination && !extra.length) return pushRepoCommand(ctx, destination, deps);
  if (sub === "agent" && destination && extra.length === 1) return agentCommand(ctx, destination, extra[0]!, deps);
  if (sub === "copy-workflows" && destination && !extra.length) return copyWorkflowsCommand(ctx, destination, deps);
  if (sub === "windows-ssh" && !destination) return windowsSshCommand(ctx, deps);
  if (sub !== "add" || !destination || extra.length)
    throw new OrreryError(
      "CONFIG_INVALID",
      "usage: orrery remote add [user@]host [--tailnet] [--ssh-port N] [--identity FILE] [--port N] [--push-bundle] [--confirm CODE] [--join] [--pool ID] [--remote-id ID] [--repo DIR] [--agent ID]... [--workflow ID]... [--restart], orrery remote push-repo [user@]host [--tailnet] [--repo DIR] [--name NAME] [--ref REF]..., orrery remote copy-workflows [user@]host [--tailnet] --workflow ID..., orrery remote agent install|status|login [user@]host [--tailnet] [--agent ID], orrery remote windows-ssh, orrery remote enroll <id> [--coordinator] [--host-key SHA256:... | --tailnet], or orrery remote unenroll <id> --coordinator",
    );
  const scripts = deps.scripts ?? setupScripts();
  if (!scripts)
    throw new OrreryError(
      "CONFIG_INVALID",
      "orrery remote add runs from a source checkout; in the desktop app, use Add a machine in the connection dialog.",
    );
  if (ctx.flags["push-bundle"] && !tailnetEnabled(deps.tailnet?.features))
    throw new OrreryError(
      "CONFIG_INVALID",
      `--tailnet and --push-bundle need the tailnet-hosts feature. ${TAILNET_TURN_ON}`,
    );
  const { profile, peer, base } = await profileFor(ctx, destination, deps);
  const version = deps.version ?? ORRERY_VERSION;
  const confirm = ctx.flags.confirm;
  if (confirm !== undefined && typeof confirm !== "string")
    throw new OrreryError("CONFIG_INVALID", "--confirm takes the code the first run printed");
  const make = deps.tunnel ?? ((options: ConstructorParameters<typeof SshTunnel>[0]) => new SshTunnel(options));

  ctx.err(`Checking ${destination} (read only).`);
  const discovery = await discoverServer({
    base,
    tunnel: make,
    version,
    scripts,
    // A machine shared in from another tailnet is vouched for by that tailnet, not yours: confirm by hand.
    ...(peer?.sshHostKeys.length && !peer.sharedIn
      ? { advertised: { alias: `orca-${profile.id}`, keys: peer.sshHostKeys } } // rename-keep: the HostKeyAlias tunnelHops pins under
      : {}),
  });
  const found = discovery.outcome;
  if (found.kind !== "inspected") {
    dropDiscovery(discovery);
    return finish(ctx, destination, found);
  }
  const { account, root, current } = found.inspected;
  const { os } = discovery;

  // The zero-touch setup (#1233): a journal per tailnet node, bound to what was confirmed.
  const plan = hostSetupPlan(ctx);
  if (hostSetupRequested(plan) && (!peer || os === "windows")) {
    dropDiscovery(discovery);
    throw new OrreryError(
      "CONFIG_INVALID",
      "--join, --pool, --remote-id, --repo, --agent and --workflow continue the setup of a Linux machine named with --tailnet.",
    );
  }
  const binding: HostSetupBinding | undefined = peer
    ? hostSetupBinding({ node: peer.nodeId, account, root, fingerprints: keyFingerprints(discovery.keys).server })
    : undefined;
  const journalFile = peer ? hostSetupJournalFile(peer.nodeId, deps.stateDir) : undefined;
  if (journalFile && ctx.flags.restart === true) dropHostSetupJournal(journalFile);
  const resumed = binding && journalFile ? resumeHostSetup(readHostSetupJournal(journalFile), binding) : undefined;
  if (resumed?.kind === "refused") {
    dropDiscovery(discovery);
    ctx.err(
      `${resumed.reason} If ${destination} was rebuilt or reinstalled, check it, then run again with --restart to set it up from the start.`,
    );
    return 2;
  }
  const earlier = resumed?.kind === "resume" ? resumed.journal : undefined;
  const steps = {
    pushRepo: (c: CommandContext) => pushRepoCommand(c, destination, deps),
    agent: (c: CommandContext, action: "install" | "login") => agentCommand(c, action, destination, deps),
    signsIn: (id: string) => hostAgent(id).signIn !== "yourself",
    // Bound to what this run confirmed: the same profile (node, account), exactly the host keys
    // discovery checked, and the confirmed root, never a profile rebuilt from the name.
    serverConfig: (wanted: HostSetupPlan) =>
      serverConfigCommand(ctx, destination, deps, { base, keys: discovery.keys, root }, wanted),
    ...(deps.now ? { now: deps.now } : {}),
    ...(deps.enroll ? { enroll: deps.enroll } : {}),
  };
  // Installed before on exactly these keys, account and directory: carry on from there, without
  // asking again for what was confirmed then.
  if (earlier && hostSetupDone(earlier, "install") && confirm === undefined && hostSetupRequested(plan)) {
    dropDiscovery(discovery);
    ctx.err(`${destination} was set up before with the host keys and account shown above; carrying on from there.`);
    return continueHostSetup(ctx, { profile, journal: earlier, journalFile: journalFile!, plan, steps });
  }
  const code = confirmationCode({
    profile,
    keys: discovery.keys,
    account,
    root,
    current,
    version,
    scope: "install",
    ...(os === "windows" ? { os } : {}),
  });
  if (confirm !== code) {
    dropDiscovery(discovery);
    const fingerprints = keyFingerprints(discovery.keys);
    if (ctx.flags.json)
      ctx.out(
        JSON.stringify({
          kind: "confirm",
          fingerprints,
          firstUse: discovery.firstUse,
          ...(discovery.advertised ? { advertised: true } : {}),
          account,
          root,
          current,
          version,
          ...(os === "windows" ? { os } : {}),
          confirmation: code,
        }),
      );
    else {
      for (const key of fingerprints.server)
        ctx.out(
          `Host key: ${key}${discovery.advertised ? " (advertised by your tailnet's coordination server)" : discovery.firstUse ? " (not pinned yet)" : " (pinned)"}`,
        );
      ctx.out(`Account: ${account}`);
      const service = os === "windows" ? "its scheduled task \\Orrery\\orrery-server" : "its systemd user service";
      ctx.out(
        current
          ? `Would verify and repair Orrery ${current} in ${root}, and ${service}.`
          : os === "windows"
            ? `Would install Orrery ${version} from its signed server bundle in ${root}, and register and start ${service} (at boot where ${account} may register that, otherwise at its logon, and the setup says so).`
            : `Would install Orrery ${version} from its signed server bundle in ${root}, and enable and start ${service} with lingering.`,
      );
    }
    if (confirm !== undefined) {
      ctx.err(
        `--confirm ${confirm} does not match what ${destination} presents now (its host keys, account or this version). Nothing was changed. Check the above, then confirm with ${code}.`,
      );
      return 2;
    }
    ctx.err(
      `${discovery.firstUse && !discovery.advertised ? "Check that the host key is the server's own (ssh-keygen -lf on the server). " : ""}To set it up, run again with --confirm ${code}`,
    );
    return 3;
  }

  if (ctx.flags["push-bundle"] && os === "windows") {
    dropDiscovery(discovery);
    throw new OrreryError(
      "CONFIG_INVALID",
      "--push-bundle is not available for a Windows server yet; it downloads its own bundle.",
    );
  }
  // Confirmed: pin exactly the keys shown, and set up only through them, as that account.
  enrollDiscovered(discovery, base.knownHostsFile, profile.jump !== undefined);
  const tunnel = make({ ...base, pinnedOnly: true, expectKeys: discovery.keys });
  ctx.err(`Setting up Orrery ${version} on ${destination} as ${account}. This takes a few minutes.`);
  let outcome: SetupOutcome;
  const courier = ctx.flags["push-bundle"]
    ? await prepareCourier({
        version,
        cacheDir: deps.cacheDir ?? cacheDir(),
        ...(deps.courierFetch ? { fetch: deps.courierFetch } : {}),
      })
    : undefined;
  try {
    await tunnel.open();
    if (courier) ctx.err(`Copying the signed server bundle to ${destination}.`);
    const transport = {
      exec: (command: readonly string[], timeoutMs?: number) => tunnel.exec(command, timeoutMs),
      upload: (path: string, remotePath: string, timeoutMs?: number) => {
        if (!tunnel.upload) throw new OrreryError("CONFIG_INVALID", "This connection cannot copy files to the server.");
        return tunnel.upload(path, remotePath, timeoutMs);
      },
    };
    const scratch = courier ? await pushCourier(transport, courier) : undefined;
    try {
      // Only the setup that was confirmed counts: what the server reports must match it.
      const run = setupInvocation(os, scripts, version, profile.remotePort, { account, root, current }, scratch?.path);
      outcome = confirmedResult(
        readSetup(await tunnel.exec(run.command, run.timeoutMs, run.input)),
        { version, port: profile.remotePort, account, root },
        os,
      );
    } finally {
      if (scratch) await dropCourier(transport, scratch);
    }
  } finally {
    await tunnel.close();
  }
  const finished = finish(ctx, destination, outcome, os);
  if (finished !== 0 || outcome.kind !== "ready" || !binding || !journalFile || !peer) return finished;
  let journal: HostSetupJournal = earlier ?? newHostSetupJournal(binding, peer.dnsName);
  journal = markHostSetupStep(journal, "install", (deps.now ?? (() => new Date().toISOString()))());
  writeHostSetupJournal(journalFile, journal);
  if (!hostSetupRequested(plan)) return finished;
  return continueHostSetup(ctx, { profile, journal, journalFile, plan, steps });
}

type RemoteDeps = NonNullable<Parameters<typeof remoteCommand>[1]>;

/**
 * The profile a destination names, as `remote add` and `push-repo` both build it: the same id,
 * so the same pin file. With `--tailnet`, bound to the node and dialled at its current address.
 */
async function profileFor(ctx: CommandContext, destination: string, deps: RemoteDeps) {
  const sshPort = port(ctx.flags["ssh-port"], "--ssh-port");
  const daemonPort = port(ctx.flags.port, "--port") ?? 6722;
  const identity = ctx.flags.identity;
  if (identity !== undefined && typeof identity !== "string")
    throw new OrreryError("CONFIG_INVALID", "--identity takes a key file");
  if (ctx.flags.tailnet && !tailnetEnabled(deps.tailnet?.features))
    throw new OrreryError(
      "CONFIG_INVALID",
      `--tailnet and --push-bundle need the tailnet-hosts feature. ${TAILNET_TURN_ON}`,
    );
  const peer = ctx.flags.tailnet ? await tailnetPeer(ctx, destination, deps.tailnet) : undefined;
  const at = destination.lastIndexOf("@");
  const user = at < 0 ? "" : destination.slice(0, at + 1);
  const parsed = ConnectionProfileSchema.safeParse({
    id: profileIdFor(peer ? peer.dnsName.split(".")[0]! : destination, new Set()),
    name: peer ? peer.dnsName : destination,
    destination: peer ? `${user}${peer.dnsName}` : destination,
    ...(peer ? { tailnet: bindingFor(peer) } : {}),
    remotePort: daemonPort,
    ...(sshPort ? { sshPort } : {}),
    ...(identity ? { identityFile: identity } : {}),
  });
  if (!parsed.success)
    throw new OrreryError("CONFIG_INVALID", parsed.error.issues[0]?.message ?? "Invalid destination");
  const profile = parsed.data;
  const base = {
    profile,
    knownHostsFile: pinFile(profile.id),
    ...(profile.tailnet ? { resolveHost: tailnetHostResolver(profile.tailnet, deps.tailnet) } : {}),
    // Only for a machine on the tailnet, and only a page on its control plane (#1228).
    ...(profile.tailnet
      ? {
          onLoginApproval: (url: string) =>
            ctx.err(`Tailscale asks you to approve this login. Open this page, then wait here: ${url}`),
          approvalOrigins: tailnetLoginOrigins(),
        }
      : {}),
  };
  return { profile, peer, base };
}

/**
 * `orrery remote push-repo [user@]host` (#1235): put this repository's current branch (or each
 * `--ref`) on a server `remote add` set up, over its pinned ssh only. The host needs no git
 * credentials; it fetches from a bundle this computer carries. Prints the workspace settings
 * that point the server's daemon at the checkout.
 */
export async function pushRepoCommand(ctx: CommandContext, destination: string, deps: RemoteDeps): Promise<number> {
  if (!tailnetEnabled(deps.tailnet?.features))
    throw new OrreryError(
      "CONFIG_INVALID",
      `orrery remote push-repo needs the tailnet-hosts feature. ${TAILNET_TURN_ON}`,
    );
  const repoFlag = ctx.flags.repo;
  if (repoFlag !== undefined && typeof repoFlag !== "string")
    throw new OrreryError("CONFIG_INVALID", "--repo takes a directory");
  const nameFlag = ctx.flags.name;
  if (nameFlag !== undefined && typeof nameFlag !== "string")
    throw new OrreryError("CONFIG_INVALID", "--name takes a name");
  const refFlag = ctx.flags.ref;
  const requested = refFlag === undefined ? [] : Array.isArray(refFlag) ? refFlag.map(String) : [String(refFlag)];
  const git = deps.git ?? localGit;
  const repo = resolve(ctx.cwd, repoFlag ?? ".");
  const top = await git(["rev-parse", "--show-toplevel"], repo);
  if (top.code !== 0) throw new OrreryError("CONFIG_INVALID", `${repo} is not in a git repository.`);
  const worktree = top.stdout.trim();
  try {
    const name = repositoryName(nameFlag ?? basename(worktree));
    const refs = await refsToPush(git, worktree, requested);
    const { base } = await profileFor(ctx, destination, deps);
    // Only through a host key `remote add` already pinned: a push never trusts a key on first use.
    const make = deps.tunnel ?? ((options: ConstructorParameters<typeof SshTunnel>[0]) => new SshTunnel(options));
    const tunnel = make({ ...base, pinnedOnly: true });
    ctx.err(`Bundling ${refs.join(", ")}.`);
    const bundle = await bundleRepository(git, worktree, refs);
    try {
      await tunnel.open();
      ctx.err(`Copying it to ${destination}.`);
      const pushed = await pushRepository(
        {
          exec: (command, timeoutMs) => tunnel.exec(command, timeoutMs),
          upload: (path, remotePath, timeoutMs) => {
            if (!tunnel.upload)
              throw new OrreryError("CONFIG_INVALID", "This connection cannot copy files to the server.");
            return tunnel.upload(path, remotePath, timeoutMs);
          },
        },
        bundle,
        { name, refs },
      );
      if (ctx.flags.json) ctx.out(JSON.stringify(pushed));
      else {
        ctx.out(`Pushed ${refs.join(", ")} to ${pushed.hub}.`);
        ctx.out(
          pushed.checkoutState.kind === "kept"
            ? `The checkout ${pushed.checkout} was left as it was: ${pushed.checkoutState.reason}.`
            : `Checkout: ${pushed.checkout} (${pushed.checkoutState.kind}).`,
        );
        const snippet = workspaceSnippet(pushed);
        if (snippet) {
          ctx.out("To work there, set this in the server's orrery.config.yaml, then apply it:");
          ctx.out(snippet);
        } else ctx.err(`There is no checkout of ${pushed.hub} to work in yet. Fix the above, then push again.`);
      }
      return workspaceSnippet(pushed) ? 0 : 1;
    } finally {
      rmSync(bundle.dir, { recursive: true, force: true });
      await tunnel.close();
    }
  } catch (error) {
    if (error instanceof RepositoryRefused) throw new OrreryError("CONFIG_INVALID", error.message);
    throw error;
  }
}

/**
 * `orrery remote agent install|status|login [user@]host --agent ID` (#1236): on a server `remote
 * add` set up, over its pinned ssh only. `install` carries the agent's pinned packages from
 * this computer (downloaded once, then from the cache) and prints the server config that runs
 * it; `login` runs the agent's own sign-in there and prints its link and code to approve in a
 * browser here; `status` lists each agent's installed versions and whether it is signed in.
 * Claude Code is never signed in by Orrery: the person runs its own sign-in on the server, with
 * the command `install` and `status` print.
 */
export async function agentCommand(ctx: CommandContext, action: string, destination: string, deps: RemoteDeps) {
  if (!tailnetEnabled(deps.tailnet?.features))
    throw new OrreryError("CONFIG_INVALID", `orrery remote agent needs the tailnet-hosts feature. ${TAILNET_TURN_ON}`);
  if (!["install", "status", "login"].includes(action))
    throw new OrreryError("CONFIG_INVALID", "usage: orrery remote agent install|status|login [user@]host [--agent ID]");
  const scripts = deps.scripts ?? setupScripts();
  if (!scripts) throw new OrreryError("CONFIG_INVALID", "orrery remote agent runs from a source checkout.");
  // `--agent` may be given more than once for other commands; here it names exactly one.
  const agentValue = ctx.flags.agent;
  const agentFlag = Array.isArray(agentValue) ? (agentValue.length === 1 ? agentValue[0] : undefined) : agentValue;
  if (action !== "status" && typeof agentFlag !== "string")
    throw new OrreryError("CONFIG_INVALID", `--agent names the agent: ${Object.keys(HOST_AGENTS).join(" or ")}.`);
  try {
    const agent = action === "status" ? undefined : hostAgent(agentFlag as string);
    // Refused before any profile, connection or prompt: Orrery offers no sign-in for it.
    if (agent && action === "login" && agent.signIn === "yourself")
      throw new HostAgentRefused(
        `Orrery does not sign ${agent.name} in. Sign it in on ${destination} yourself: orrery remote agent status ${destination} names the command to run there.`,
      );
    const program = hostAgentsProgram(scripts);
    const { base } = await profileFor(ctx, destination, deps);
    // Only through a host key `remote add` already pinned, as for push-repo.
    const make = deps.tunnel ?? ((options: ConstructorParameters<typeof SshTunnel>[0]) => new SshTunnel(options));
    const tunnel = make({ ...base, pinnedOnly: true });
    const transport = {
      exec: (command: readonly string[], timeoutMs?: number, input?: string) => tunnel.exec(command, timeoutMs, input),
      upload: (path: string, remotePath: string, timeoutMs?: number) => {
        if (!tunnel.upload) throw new OrreryError("CONFIG_INVALID", "This connection cannot copy files to the server.");
        return tunnel.upload(path, remotePath, timeoutMs);
      },
    };
    try {
      if (agent && action === "install") {
        ctx.err(`Getting ${agent.name} ${agent.version} ready on this computer.`);
        const prepared = await prepareHostAgent(agent.id, {
          fetch: deps.courierFetch ?? httpsFetch,
          cacheDir: join(deps.cacheDir ?? cacheDir(), "agents"),
        });
        try {
          await tunnel.open();
          ctx.err(`Copying it to ${destination}.`);
          const installed = await installHostAgent(transport, prepared, program);
          if (ctx.flags.json) ctx.out(JSON.stringify(installed));
          else {
            ctx.out(
              installed.result === "ok"
                ? `${agent.name} ${installed.version} was already installed at ${installed.dir}.`
                : `Installed ${agent.name} ${installed.version} at ${installed.dir}.`,
            );
            ctx.out("To run it there, add this to the server's orrery.config.yaml, then apply it:");
            ctx.out(hostAgentSettings(installed));
            const yourself = hostAgentSignInCommand(installed);
            if (agent.signIn === "yourself")
              ctx.out(
                `Then sign it in yourself on ${destination} (Orrery does not take part)${
                  yourself ? `, by running there: ${yourself}` : ": orrery remote agent status names the command."
                }`,
              );
            else ctx.out(`Then sign it in: orrery remote agent login ${destination} --agent ${agent.id}`);
          }
          return 0;
        } finally {
          rmSync(prepared.dir, { recursive: true, force: true });
        }
      }
      await tunnel.open();
      if (agent) {
        if (!tunnel.execStreaming)
          throw new OrreryError("CONFIG_INVALID", "This connection cannot follow a sign-in on the server.");
        const stream = tunnel.execStreaming.bind(tunnel);
        ctx.err(`Starting ${agent.name}'s sign-in on ${destination}.`);
        await signInHostAgent(stream, agent.id, program, (prompt) => {
          if (prompt.url && prompt.code)
            ctx.err(`Open ${prompt.url} in your browser and enter the code ${prompt.code}, then wait here.`);
          else if (prompt.url) ctx.err(`Open ${prompt.url} in your browser to sign in, then wait here.`);
          else ctx.err(`Enter the code ${prompt.code} where ${agent.name} asks for it, then wait here.`);
        });
        ctx.out(`${agent.name} is signed in on ${destination}.`);
        return 0;
      }
      const status = await hostAgentStatus(transport, program);
      if (ctx.flags.json) ctx.out(JSON.stringify(status));
      else
        for (const item of status)
          ctx.out(
            `${HOST_AGENTS[item.agent]!.name}: ${
              item.versions.length ? `installed ${item.versions.join(", ")}` : "not installed"
            }; signed in: ${item.signedIn}${item.problem ? `. Not usable: ${item.problem}` : ""}${
              item.signInCommand ? `. Sign it in yourself by running this on the server: ${item.signInCommand}` : ""
            }`,
          );
      return 0;
    } finally {
      await tunnel.close();
    }
  } catch (error) {
    if (error instanceof HostAgentRefused) throw new OrreryError("CONFIG_INVALID", error.message);
    throw error;
  }
}

/**
 * `orrery remote copy-workflows [user@]host --workflow ID` (#1235): copy workflows from this
 * workspace, with the prompt templates they use that the server lacks, to a server `remote add`
 * set up, over its pinned ssh only, and list them in the server's own configuration (applied on
 * its daemon). A workflow one of them runs that the server lacks comes along. The same as Config's
 * **Copy to configuration** in the app, and as `remote add --tailnet --workflow`.
 */
export async function copyWorkflowsCommand(
  ctx: CommandContext,
  destination: string,
  deps: RemoteDeps,
): Promise<number> {
  if (!tailnetEnabled(deps.tailnet?.features))
    throw new OrreryError(
      "CONFIG_INVALID",
      `orrery remote copy-workflows needs the tailnet-hosts feature. ${TAILNET_TURN_ON}`,
    );
  const workflows = hostSetupPlan(ctx).workflows;
  if (!workflows.length)
    throw new OrreryError(
      "CONFIG_INVALID",
      "usage: orrery remote copy-workflows [user@]host [--tailnet] --workflow ID...",
    );
  // Resolved once here: the copy and the config change go through this one pinned profile.
  const { base } = await profileFor(ctx, destination, deps);
  return serverConfigCommand(ctx, destination, deps, { base }, { join: false, agents: [], workflows });
}

/** This workspace's workflows, as its daemon would load them, for a copy to a server. */
async function localWorkflows(ctx: CommandContext) {
  const { configDir, configFile } = await loadConfig(ctx.cwd, ctx.configPath);
  if (!configFile)
    throw new OrreryError(
      "CONFIG_INVALID",
      "There is no orrery.config.yaml here to copy workflows from. Run this in your workspace, or pass --config.",
    );
  const document = await new ConfigModel({ configDir, configFile }).read("config");
  try {
    return await workflowCatalog(configFile, document.parsed);
  } catch (error) {
    if (error instanceof WorkflowCopyRefused) throw new OrreryError("CONFIG_INVALID", error.message);
    throw error;
  }
}

/**
 * The server's own configuration, set from here (#1233's last step, #1235): `workspace:` for the
 * repository this run pushed, `agents:` for the agents it installed, and the workflows it asked
 * for, copied from this workspace; written and applied on its daemon over the pinned ssh only
 * (see `remote-server-config.ts`). `target` is the connection to use: from `remote add`, the
 * profile it confirmed, with the host keys it checked and the root it confirmed; the server's
 * root must still be exactly that one, or nothing is copied or changed.
 */
async function serverConfigCommand(
  ctx: CommandContext,
  destination: string,
  deps: RemoteDeps,
  target: { base: Awaited<ReturnType<typeof profileFor>>["base"]; keys?: string; root?: string },
  plan: HostSetupPlan,
): Promise<number> {
  const confirmedRoot = target.root;
  // The directory `remote add` confirmed must name the server's CLI before anything is opened.
  if (confirmedRoot !== undefined && !launcherCommand(confirmedRoot))
    throw new OrreryError("CONFIG_INVALID", `No command can name the Orrery CLI in ${confirmedRoot}.`);
  let repositoryName_: string | undefined;
  if (plan.repo !== undefined) {
    const git = deps.git ?? localGit;
    const top = await git(["rev-parse", "--show-toplevel"], resolve(ctx.cwd, plan.repo));
    if (top.code !== 0) throw new OrreryError("CONFIG_INVALID", `${plan.repo} is not in a git repository.`);
    const nameFlag = ctx.flags.name;
    repositoryName_ = repositoryName(typeof nameFlag === "string" ? nameFlag : basename(top.stdout.trim()));
  }
  const catalog = plan.workflows.length ? await localWorkflows(ctx) : undefined;
  const make = deps.tunnel ?? ((options: ConstructorParameters<typeof SshTunnel>[0]) => new SshTunnel(options));
  const tunnel = make({
    ...target.base,
    pinnedOnly: true,
    ...(target.keys !== undefined ? { expectKeys: target.keys } : {}),
  });
  try {
    const url = await tunnel.open();
    const transport = {
      exec: (command: readonly string[], timeoutMs?: number) => tunnel.exec(command, timeoutMs),
      upload: (path: string, remotePath: string, timeoutMs?: number) => {
        if (!tunnel.upload) throw new OrreryError("CONFIG_INVALID", "This connection cannot copy files to the server.");
        return tunnel.upload(path, remotePath, timeoutMs);
      },
    };
    let root: string;
    try {
      // The root as the server resolves it now, which is where `copyWorkflowFiles` puts copies.
      root = await serverRoot(transport);
    } catch (error) {
      if (error instanceof WorkflowCopyRefused) throw new OrreryError("CONFIG_INVALID", error.message);
      throw error;
    }
    if (confirmedRoot !== undefined && root !== confirmedRoot) {
      ctx.err(
        `${destination}'s Orrery server is now at ${root}, not at ${confirmedRoot} as confirmed. Nothing was copied or changed there. Check the machine, then run this again with --restart to set it up from the start.`,
      );
      return 2;
    }
    const workflows: ServerWorkflowWants | undefined = catalog
      ? { catalog, ids: plan.workflows, root, copy: (files) => copyWorkflowFiles(transport, files) }
      : undefined;
    const serverCommand = launcherCommand(root);
    if (!serverCommand) throw new OrreryError("CONFIG_INVALID", `No command can name the Orrery CLI in ${root}.`);
    const repository =
      repositoryName_ === undefined
        ? undefined
        : (await hostRepositories(transport)).find((item) => item.name === repositoryName_);
    if (repositoryName_ !== undefined && !repository) {
      ctx.err(`${destination} has no repository ${repositoryName_} to work in. Push it again, then run this again.`);
      return 1;
    }
    ctx.err(
      `Setting ${destination}'s own configuration: ${[repository ? "its workspace" : undefined, plan.agents.length ? "its agents" : undefined, plan.workflows.length ? `the workflows ${plan.workflows.join(", ")} from this workspace` : undefined].filter(Boolean).join(" and ")}.`,
    );
    const outcome = await applyServerConfig({
      exec: transport.exec,
      url,
      serverCommand,
      wants: { repository, agents: plan.agents.map((id) => hostAgentEntry(id, root)), workflows },
      ...(deps.serverFetch ? { fetch: deps.serverFetch } : {}),
    });
    for (const reason of outcome.left) ctx.err(`Left as it is: ${reason}`);
    // The change's credential: revoked, or said plainly when that could not be confirmed.
    if (!outcome.credential.revoked)
      ctx.err(
        `The credential this change used on ${destination} could not be confirmed revoked; it expires at ${outcome.credential.expiresAt}. Its label starts orrery-host-setup-; revoke it there with orrery auth revoke if you want it gone sooner.`,
      );
    const cleanup = outcome.credential.revoked ? 0 : 1;
    const partial = outcome.left.length ? 2 : cleanup;
    switch (outcome.kind) {
      case "current":
        ctx.out(`${destination}'s configuration already had all of it, and its daemon runs it.`);
        return partial;
      case "applied":
        ctx.out(`${destination}'s configuration is set and applied.`);
        return partial;
      case "restart-required":
        ctx.out(`${destination}'s configuration is saved; its daemon uses it after a restart.`);
        return partial;
      case "pending":
        ctx.err(
          outcome.state === "restart-required"
            ? `${destination}'s configuration is saved, and its daemon runs it only after a restart. Restart it there (systemctl --user restart orrery.service), then run this again to check.`
            : `${destination}'s saved configuration is not the one its daemon runs (${outcome.state}), so nothing was written: applying now would also apply whatever else is saved there. Review and apply it from the app's Config surface for that machine, then run this again.`,
        );
        return 1;
      case "apply-unknown":
        ctx.err(
          `${destination}'s configuration was saved, but whether its daemon applied it is not known (${outcome.detail}). Run this again: it checks what the daemon runs before doing anything.`,
        );
        return 1;
      case "invalid":
        ctx.err(`${destination}'s daemon did not apply the change: ${outcome.errors.join("; ")}`);
        return 1;
    }
  } finally {
    await tunnel.close();
  }
}

/** Where the CLI caches what it carries to servers (#1234). */
function cacheDir(): string {
  const base = process.env.XDG_CACHE_HOME || join(homedir(), ".cache");
  return join(base, "orrery", "courier");
}

/** The machine `--tailnet` names, from this computer's own Tailscale client (#1226). */
async function tailnetPeer(
  ctx: CommandContext,
  destination: string,
  options: ReadTailnetOptions | undefined,
): Promise<TailnetPeer> {
  const read = await readTailnet(options);
  if (read.state !== "running")
    throw new OrreryError("CONFIG_INVALID", "Tailscale is not installed, running and signed in on this computer.");
  const name = destination.slice(destination.lastIndexOf("@") + 1);
  const peer = findTailnetPeer(read.snapshot, name);
  if (!peer) throw new OrreryError("CONFIG_INVALID", `No single machine named ${name} on your tailnet.`);
  if (!peer.hostSupported)
    throw new OrreryError(
      "CONFIG_INVALID",
      `${peer.dnsName} is not a Linux or Windows machine; Orrery servers run on those.`,
    );
  if (!peer.online) throw new OrreryError("CONFIG_INVALID", `${peer.dnsName} is offline on your tailnet.`);
  if (peer.sharedIn)
    ctx.err(`${peer.dnsName} is shared from another tailnet: check its host key by hand before you confirm.`);
  if (!peer.tailscaleSsh)
    ctx.err(
      peer.os.toLowerCase() === "windows"
        ? // Tailscale SSH has no Windows server: Windows' own OpenSSH Server it is (#1238).
          `${peer.dnsName} is a Windows machine, so its host key is not advertised: check it by hand before you confirm. It needs the Windows OpenSSH Server; if that is not on yet, run the line orrery remote windows-ssh prints on it, in an administrator PowerShell.`
        : `${peer.dnsName} does not run Tailscale SSH, so its host key is not advertised and it needs its own sshd. To log in with Tailscale SSH instead, run this on it: sudo tailscale set --ssh`,
    );
  return peer;
}

/**
 * `orrery remote windows-ssh` (#1238): the line that turns a Windows machine's OpenSSH Server on,
 * which runs the download only if it matches this checkout's own copy.
 */
function windowsSshCommand(ctx: CommandContext, deps: { scripts?: string; version?: string }): number {
  const scripts = deps.scripts ?? setupScripts();
  if (!scripts)
    throw new OrreryError(
      "CONFIG_INVALID",
      "orrery remote windows-ssh runs from a source checkout; in the desktop app, pick the Windows machine in Add a machine.",
    );
  const bootstrap = windowsSshBootstrap(scripts, deps.version ?? ORRERY_VERSION);
  if (ctx.flags.json) {
    ctx.out(JSON.stringify(bootstrap));
    return 0;
  }
  ctx.err(
    "Run this once on the Windows machine, in an administrator PowerShell. It downloads orrery-windows-ssh.ps1 for this version and runs it only if its SHA-256 is that of this Orrery's own copy:",
  );
  ctx.err(`  ${bootstrap.sha256}`);
  ctx.err(
    "If the OpenSSH Server is already on, it changes nothing. Otherwise it lists each change (install the Windows feature, allow SSH over the Tailscale adapter and block it on every other network adapter, start sshd automatically, with a scheduled task that adds adapters appearing later to the block and tries to stop sshd when it cannot) and asks before making any. Windows Update keeps the OpenSSH Server updated; Orrery does not bundle it.",
  );
  ctx.err(
    "This is best-effort repair for a machine you trust, not a Tailscale-only boundary: at startup, or when an adapter appears, sshd can be running before the task has updated the block, and until then only an address rule covers the new adapter, which checks where a connection comes from, not that it arrived over Tailscale. The task runs about every minute, but Windows does not promise when. If sshd is stopped, run the line again to recover.",
  );
  ctx.out(bootstrap.command);
  return 0;
}

function finish(
  ctx: CommandContext,
  destination: string,
  outcome: SetupOutcome | InspectOutcome,
  os: ServerOs = "linux",
): number {
  if (ctx.flags.json) ctx.out(JSON.stringify(outcome));
  else {
    for (const step of outcome.steps)
      ctx.out(`${step.step}: ${RESULT_WORDS[step.result]}${step.detail ? ` (${step.detail})` : ""}`);
  }
  switch (outcome.kind) {
    case "inspected":
      return 0;
    case "ready":
      if (!ctx.flags.json)
        ctx.out(
          `${destination} is a managed Orrery server (v${outcome.version}). To connect and sign in, add an SSH profile for it in the desktop app with server command ${os === "linux" ? outcome.command : launcherCommand(outcome.root, os)}, or use Add a machine there.`,
        );
      if (!ctx.flags.json && outcome.startsAt === "logon")
        ctx.out(
          `Its daemon starts when ${outcome.account} logs on, not at boot: that account may not register a task that starts at boot. To start it at boot, run this again while ${outcome.account} is an administrator there (an administrator's SSH sessions on Windows are elevated).`,
        );
      return 0;
    case "refused":
      ctx.err(`Not set up: ${outcome.detail}`);
      return 2;
    case "failed":
      ctx.err(
        `Setup failed at "${outcome.step}": ${outcome.detail} Everything it changed is back as it was; run it again once this is fixed.`,
      );
      return 1;
    case "mismatch":
      ctx.err(`${outcome.detail} Use none of it; check the server.`);
      return 1;
    case "no-python":
      ctx.err(`${destination} has no python3. Install Python 3.8 or newer there, then run this again.`);
      return 1;
    default:
      ctx.err(
        outcome.kind === "unknown" && outcome.detail
          ? `The setup could not confirm that everything is back as it was: ${outcome.detail}`
          : "The setup did not report how it ended (the connection may have dropped). Run it again: it first puts back anything an unfinished run changed.",
      );
      return 1;
  }
}
