/**
 * `orrery trackers ...` (#349): the issue trackers this workspace plans from. Incubating: behind the
 * `planning-trackers` flag (ADR 0018).
 *
 *   trackers add github <owner>/<repo> --secret <id>   add a repository, turned off
 *   trackers list                                      the repositories, and how far each is read
 *   trackers preview <id> [--all]                      read everything and show what an import would do
 *   trackers on <id> | off <id>                        turn it on, after a preview, or off
 *   trackers sync <id> [--full] [--all]                read what changed and keep it
 *   trackers watch                                     sync all that are on every 15 minutes, until stopped
 *   trackers pick <id> <issue>... [--plan <key>]       put the issues you name in a plan
 *   trackers remove <id>                               forget a repository that is off
 *
 * Each takes `--json`. Run on the store's own machine by its
 * owner. The token is read in this process from a secret pinned for `tracker-source`, and only
 * `GET` requests are made: nothing is ever written to the tracker.
 *
 * A sync keeps links (`FileTrackerSourceStore`), each with the plan item it stands for. Only `pick`
 * puts one in a plan, where the next dispatch can hand it to an agent.
 */
import { resolve } from "node:path";
import { setTimeout as sleep } from "node:timers/promises";
import {
  featureEnabled,
  OrreryError,
  syncTracker,
  systemClock,
  TrackerError,
  trackerRecordId,
  TRACKERS_FLAG,
  type OrreryConfig,
  type PlanOrigin,
  type TrackerAdapter,
  type TrackerImportChange,
  type TrackerSourceRecord,
  type TrackerSyncOptions,
  type TrackerSyncResult,
} from "@orrery/core";
import { FeedbackSecretRefused, trackerSourceToken } from "@orrery/daemon";
import { addTrackerItems } from "@orrery/engine";
import { GITHUB_API_URL, GitHubIssueTracker, GitHubReadClient, GitHubRequestError } from "@orrery/integrations/github";
import { enterStoreFormat, FileTrackerSourceStore } from "@orrery/store";
import { bootstrap, loadConfig } from "../bootstrap.js";
import { readOrreryVersion } from "../version.js";
import type { CommandContext } from "./index.js";
import { inertJson, inertLine } from "./ui.js";

export const TRACKERS_HELP =
  "trackers <add|list|preview|on|off|sync|watch|pick|remove> ...  Issue trackers (incubating, flag planning-trackers): read a GitHub repository's issues as plan items. Writes nothing to GitHub.";

export const TRACKERS_USAGE = `Incubating: needs ORRERY_INCUBATING=planning-trackers.

  trackers add github <owner>/<repo> --secret <id>
  trackers list [--json]
  trackers preview <id> [--all] [--json]
  trackers on <id>
  trackers off <id>
  trackers sync <id> [--full] [--all] [--json]
  trackers watch [--all] [--json]
  trackers pick <id> <issue>... [--plan <key>] [--json]
  trackers remove <id>

--secret names a secret in the configuration that is pinned for this use:
  secrets:
    gh-issues: { host: local, provider: env, name: GH_ISSUES_TOKEN,
                 destination: "https://api.github.com", purpose: tracker-source }
A token that can only read the repository's issues is enough.
preview reads every issue and shows what an import would add or change. It keeps none of it, and
only notes that you have seen one. on needs a preview first. That is not approval of exactly what
it showed: a sync reads GitHub again, later edits included.
sync reads what changed since the last one. Interrupted, it goes on from where it was. --full reads
everything again and looks up issues that are no longer listed, because GitHub does not announce a
deleted or transferred issue. A sync does this by itself when the last full read is a week old.
watch syncs every tracker that is on, now and every 15 minutes, until you stop it with Ctrl-C. Leave it
running, or have your system's service manager run it. One that fails is reported and tried again at the
next turn. After a rate limit, none that uses the same token is read before the time GitHub names.
Only this process knows of that time: a restart, a second watch or a sync by hand does not. If a
tracker's file is damaged, watch does not start, and one that runs syncs nothing until it is repaired. A
tracker you turn on or off meanwhile is followed; start it again after changing a secret. With --json
it prints one line for each sync, and failures as text on standard error.
What is read is kept in the workspace's store. It is not put in a plan, and starts no agent.
pick puts the issues you name, by number, in a plan (the default one without --plan). It starts no
agent, but the plan's next dispatch hands them to one, and a dispatch already running may too. So
read an issue before you pick it: the agent is given its text. The plan keeps the text as last synced, and
later edits on GitHub do not change it. An issue waits for the open ones that block it: pick those too, or
mark them done with orrery plan satisfy.
`;

/** What the command reaches outside this process. Tests give another GitHub. */
export interface TrackersCommandDeps {
  baseUrl?: string;
  /** Issues in one request. */
  perPage?: number;
  now?: () => number;
  /** What stops `watch`, in place of Ctrl-C and SIGTERM. */
  signal?: AbortSignal;
  /** The wait between two turns of `watch`. Returns early when the signal is aborted. */
  pause?: (ms: number, signal: AbortSignal) => Promise<void>;
}

/** How often `watch` syncs. A sync with nothing new is one or two requests. */
const WATCH_EVERY_MS = 15 * 60_000;

/** How many changes are listed without `--all`. */
const SHOWN = 20;

const HUMAN: PlanOrigin = { kind: "human", actor: "cli" };

const usage = (message: string) => new OrreryError("CONFIG_INVALID", `${message}; see orrery trackers --help`);

function github(
  config: Pick<OrreryConfig, "secrets" | "hosts">,
  secret: string,
  deps: TrackersCommandDeps,
  repositoryId?: number,
  onToken?: (value: string) => void,
): GitHubReadClient {
  const read = trackerSourceToken(
    { secrets: () => config.secrets, host: (id) => config.hosts.find((host) => host.id === id) },
    secret,
  );
  return new GitHubReadClient({
    baseUrl: deps.baseUrl ?? GITHUB_API_URL,
    token: async (handoff) => {
      const value = await read(handoff);
      onToken?.(value);
      return value;
    },
    ...(deps.now ? { now: deps.now } : {}),
    ...(deps.perPage === undefined ? {} : { perPage: deps.perPage }),
    ...(repositoryId === undefined ? {} : { scope: { repositoryId } }),
  });
}

function adapterFor(
  config: OrreryConfig,
  record: TrackerSourceRecord,
  deps: TrackersCommandDeps,
  onToken?: (value: string) => void,
): TrackerAdapter {
  const repositoryId = Number(/^repository:([1-9]\d*)$/.exec(record.source.namespace)?.[1]);
  if (record.source.provider !== "github" || !repositoryId)
    throw new OrreryError("NOT_SUPPORTED", `this version cannot read ${record.name}`);
  return new GitHubIssueTracker({ client: github(config, record.secret, deps, repositoryId, onToken), repositoryId });
}

/** When GitHub said to ask again, if that is why `error` was thrown. */
function retryTime(error: unknown): number | undefined {
  for (let cause = error; cause instanceof Error; cause = cause.cause)
    if (cause instanceof GitHubRequestError) return cause.retryAt;
  return undefined;
}

/** Thrown in place of a request whose token is left alone until a rate limit ends. */
class TokenResting extends Error {}

/**
 * Call `turn` now and every `WATCH_EVERY_MS` until stopped. A stop during a turn aborts its signal,
 * and a second Ctrl-C ends the process at once.
 */
async function untilStopped(deps: TrackersCommandDeps, turn: (signal: AbortSignal) => Promise<void>): Promise<void> {
  const controller = new AbortController();
  const stop = () => controller.abort();
  const signal = deps.signal ?? controller.signal;
  const pause =
    deps.pause ?? ((ms: number, aborted: AbortSignal) => sleep(ms, undefined, { signal: aborted }).catch(() => {}));
  if (!deps.signal) for (const name of ["SIGINT", "SIGTERM"] as const) process.once(name, stop);
  try {
    while (!signal.aborted) {
      await turn(signal);
      if (!signal.aborted) await pause(WATCH_EVERY_MS, signal);
    }
  } finally {
    if (!deps.signal) for (const name of ["SIGINT", "SIGTERM"] as const) process.off(name, stop);
  }
}

/** `call`, with a failure to reach the tracker in words a person can act on. */
async function asking<T>(name: string, secret: string, call: () => Promise<T>): Promise<T> {
  try {
    return await call();
  } catch (error) {
    // The adapter wraps what its client threw; the first cause says what to do.
    const cause = error instanceof TrackerError ? (error.cause ?? error) : error;
    if (cause instanceof FeedbackSecretRefused)
      throw new OrreryError(
        "CONFIG_INVALID",
        cause.code === "missing"
          ? `the token '${secret}' is not set in this process's environment`
          : `the secret '${secret}' cannot be used for ${name} (${cause.code}): pin it to ${GITHUB_API_URL} with purpose tracker-source, provider env, on a local host`,
      );
    if (cause instanceof GitHubRequestError || error instanceof TrackerError) {
      const kind = cause instanceof GitHubRequestError ? cause.kind : (error as TrackerError).kind;
      const retryAt = cause instanceof GitHubRequestError ? cause.retryAt : undefined;
      const said =
        kind === "not-found"
          ? "it was not found, or the token cannot see it"
          : kind === "unauthorized"
            ? "the token was refused"
            : kind === "rate-limited"
              ? `GitHub's rate limit was reached${retryAt === undefined ? "" : `; it ends at ${new Date(retryAt).toISOString()}`}`
              : `the request failed (${kind})`;
      throw new OrreryError("CONFIG_INVALID", `${name}: ${said}`, undefined, { cause: error });
    }
    throw error;
  }
}

const counted = (n: number, noun: string) => `${n} ${noun}${n === 1 ? "" : "s"}`;

function describe(record: TrackerSourceRecord): string {
  const read = record.scan
    ? "a full read is unfinished"
    : record.lastSyncAt
      ? `last sync ${record.lastSyncAt}, last full read ${record.lastFullAt ?? "never"}`
      : "never synced";
  return `${record.id}  ${inertLine(record.name, 200)}  ${record.state}  ${counted(record.mappings.length, "issue")}  ${read}`;
}

const VERBS: Record<TrackerImportChange["action"], string> = {
  add: "add",
  update: "update",
  moved: "moved away",
  gone: "deleted",
  "not-visible": "not visible",
  returned: "back again",
};

function printChanges(ctx: CommandContext, changes: readonly TrackerImportChange[]): void {
  const count = new Map<string, number>();
  for (const { action } of changes) count.set(VERBS[action], (count.get(VERBS[action]) ?? 0) + 1);
  const pending = changes.filter((change) => change.proposal.status === "pending").length;
  ctx.out(
    changes.length ? `${[...count].map(([verb, n]) => `${n} ${verb}`).join(", ")}; ${pending} open` : "nothing changed",
  );
  // Open work first: an old repository has far more that is closed.
  const closed = (change: TrackerImportChange) => Number(change.proposal.status !== "pending");
  const ordered = [...changes].sort((a, b) => closed(a) - closed(b));
  const shown = ctx.flags.all === true ? ordered : ordered.slice(0, SHOWN);
  for (const { action, proposal, fields, movedTo } of shown) {
    const waits = proposal.dependsOn.length ? `  waits for ${proposal.dependsOn.join(", ")}` : "";
    const what = fields.length ? ` (${fields.join(", ")})` : movedTo ? ` (${inertLine(movedTo, 200)})` : "";
    ctx.out(
      `  ${VERBS[action]}${what}  ${proposal.slug}  ${proposal.status}  ${inertLine(proposal.title, 100)}${inertLine(waits, 300)}`,
    );
  }
  if (shown.length < changes.length) ctx.out(`  and ${changes.length - shown.length} more; --all lists them`);

  // One line for each kind of thing that could not be taken over, not one for each issue.
  const notes = new Map<string, { n: number; first: string }>();
  for (const { proposal } of changes)
    for (const { field, message } of proposal.notes) {
      const line = `${field}: ${message.replace(/\d+/g, "some")}`;
      const seen = notes.get(line);
      notes.set(line, { n: (seen?.n ?? 0) + 1, first: seen?.first ?? proposal.source.displayId });
    }
  if (notes.size) ctx.out("Not taken over as it is:");
  for (const [line, { n, first }] of notes)
    ctx.out(`  ${inertLine(line)} (${n === 1 ? first : `${n} times, first on ${first}`})`);
}

/** Put the named issues of a source in a plan. */
async function pick(
  ctx: CommandContext,
  store: FileTrackerSourceStore,
  id: string,
  names: readonly string[],
): Promise<number> {
  if (!names.length) throw usage("trackers pick takes a tracker id and the issues to add, such as 12 or '#12'");
  const app = await bootstrap({
    cwd: ctx.cwd,
    ...(ctx.configPath ? { configPath: ctx.configPath } : {}),
    logLevel: "warn",
  });
  const key = ctx.flags.plan as string | undefined;
  const { plan, picks } = await store.exclusively(async () => {
    const record = await store.get(id);
    if (!record) throw noTracker(id);
    if (record.state !== "on") throw isOff(record);
    const picked = names.map((name) => {
      const found = record.mappings.find((mapping) => mapping.item.displayId === `#${name.replace(/^#/, "")}`);
      if (!found)
        throw new OrreryError(
          "CONFIG_INVALID",
          `${record.name} has no issue '${inertLine(name, 40)}' here; if it is new: orrery trackers sync ${id}`,
        );
      return found.key;
    });
    // A plan that was named has to exist, so a typing mistake does not make one.
    const plan = key === undefined ? await app.plan.ensurePlan({}, HUMAN) : await app.plan.requirePlan(key);
    const { mappings } = record;
    return {
      plan,
      picks: await addTrackerItems(
        { plan: app.plan, stores: app.orchestrator.stores },
        { plan, mappings, picked, origin: HUMAN },
      ),
    };
  });
  if (ctx.flags.json === true) {
    ctx.out(
      inertJson({
        plan: plan.key,
        items: picks.map(({ mapping, workItem, added, waitsOutside }) => ({
          issue: mapping.item.displayId,
          slug: workItem.slug,
          workItemId: workItem.id,
          status: workItem.status,
          added,
          waitsOutside,
        })),
      }),
    );
    return 0;
  }
  for (const { workItem, added, waitsOutside } of picks) {
    const waits = waitsOutside.length ? `  waits for ${waitsOutside.join(", ")}, not in the plan` : "";
    const verb = added ? "added" : "already there";
    ctx.out(`  ${verb}  ${workItem.slug}  ${inertLine(workItem.title, 100)}${inertLine(waits, 300)}`);
  }
  ctx.out(`In plan ${plan.key}. To have agents work on it: orrery plan dispatch ${plan.key}`);
  return 0;
}

const noTracker = (id: string) =>
  new OrreryError("CONFIG_INVALID", `no tracker '${inertLine(id, 80)}'; see orrery trackers list`);
const isOff = ({ id, name }: TrackerSourceRecord) =>
  new OrreryError("CONFIG_INVALID", `${name} is off; turn it on with orrery trackers on ${id}`);

export async function trackersCommand(ctx: CommandContext, deps: TrackersCommandDeps = {}): Promise<number> {
  if (!featureEnabled(TRACKERS_FLAG))
    throw new OrreryError(
      "NOT_SUPPORTED",
      `trackers are off: they are incubating; set ORRERY_INCUBATING=${TRACKERS_FLAG} to try them`,
    );
  const [sub = "list", ...args] = ctx.positionals;
  if (!["add", "list", "preview", "on", "off", "sync", "watch", "pick", "remove"].includes(sub))
    throw usage(`unknown trackers command '${inertLine(sub, 40)}'`);

  const { config, configDir } = await loadConfig(ctx.cwd, ctx.configPath);
  const storeDir = resolve(configDir, config.storeDir);
  const store = new FileTrackerSourceStore(storeDir);
  const json = ctx.flags.json === true;
  const now = deps.now ?? (() => systemClock.now());
  const isoNow = () => new Date(now()).toISOString();
  // The first write to a new store enters its format, as every writer does (#2326).
  const enterStore = () => enterStoreFormat(storeDir, { appVersion: readOrreryVersion(), mode: "write" });
  const show = (record: TrackerSourceRecord) => {
    const { mappings, scan, ...rest } = record;
    ctx.out(json ? inertJson({ ...rest, issues: mappings.length, scanning: scan !== undefined }) : describe(record));
  };

  if (sub === "list") {
    if (args.length) throw usage("trackers list takes no arguments");
    const records = await store.list();
    if (json)
      ctx.out(
        inertJson({
          trackers: records.map(({ mappings, scan, ...rest }) => ({
            ...rest,
            issues: mappings.length,
            scanning: scan !== undefined,
          })),
        }),
      );
    else if (!records.length) ctx.out("no tracker is added");
    else records.forEach(show);
    return 0;
  }

  if (sub === "add") {
    const [provider, name = "", ...extra] = args;
    const [owner, repo, ...rest] = name.split("/");
    if (provider !== "github" || !owner || !repo || rest.length || extra.length)
      throw usage("trackers add takes github <owner>/<repo>");
    const given = ctx.flags.secret;
    const [secret, ...others] = Array.isArray(given) ? given : [given];
    if (typeof secret !== "string" || !secret || others.length) throw usage("trackers add needs one --secret <id>");
    const found = await asking(name, secret, () => github(config, secret, deps).repositoryByName(owner, repo));
    const { source } = new GitHubIssueTracker({ client: github(config, secret, deps), repositoryId: found.id });
    await enterStore();
    const record = await store.create({
      version: 1,
      id: trackerRecordId(source),
      source,
      name: found.fullName,
      secret,
      state: "off",
      createdAt: isoNow(),
      mappings: [],
    });
    show(record);
    if (!json) ctx.out(`It is off. See what an import would do: orrery trackers preview ${record.id}`);
    return 0;
  }

  const read = async (
    record: TrackerSourceRecord,
    options: Pick<TrackerSyncOptions, "full" | "save" | "signal" | "onReadFailure">,
    onToken?: (value: string) => void,
  ): Promise<TrackerSyncResult> => {
    const others = (await store.list()).filter((other) => other.id !== record.id);
    return asking(record.name, record.secret, () =>
      syncTracker(adapterFor(config, record, deps, onToken), record, {
        ...options,
        now,
        takenSlugs: others.flatMap((other) => other.mappings.map((mapping) => mapping.slug)),
      }),
    );
  };
  const save = (next: TrackerSourceRecord) => store.save(next);
  const asJson = ({ id, name, state }: TrackerSourceRecord, { full, changes }: TrackerSyncResult) => ({
    id,
    name,
    state,
    full,
    changes,
  });

  if (sub === "watch") {
    if (args.length) throw usage("trackers watch takes no arguments");
    /**
     * When each token that reached a rate limit may be used again. By its value, because two secrets
     * can hold the same one. Kept in this process only: never stored, printed or hashed.
     */
    const resting = new Map<string, number>();
    const syncOne = async (id: string, signal: AbortSignal) => {
      const record = await store.get(id);
      if (record?.state !== "on") return;
      let token = "";
      const onToken = (value: string) => {
        token = value;
        if (now() < (resting.get(value) ?? 0)) throw new TokenResting();
        resting.delete(value);
      };
      const onReadFailure = (error: unknown) => {
        const retryAt = retryTime(error);
        if (retryAt !== undefined) resting.set(token, retryAt);
      };
      try {
        const result = await read(record, { save, signal, onReadFailure }, onToken);
        if (json) ctx.out(inertJson({ at: isoNow(), ...asJson(record, result) }, 0));
        else if (result.changes.length) {
          ctx.out(`${isoNow()}  ${inertLine(record.name, 200)}`);
          printChanges(ctx, result.changes);
        }
      } catch (error) {
        if (!(error instanceof TokenResting)) throw error;
      }
    };
    /** Only what Orrery itself reports is waited out. Anything else is a fault and ends the watch. */
    const reported = async (call: () => Promise<void>, signal: AbortSignal) => {
      try {
        await call();
      } catch (error) {
        if (signal.aborted) return;
        if (!(error instanceof OrreryError)) throw error;
        ctx.err(`${isoNow()}  ${inertLine(error.message, 500)}`);
      }
    };
    const on = (await store.list()).filter((record) => record.state === "on").length;
    if (!json) ctx.out(`Syncing every 15 minutes what is on (${counted(on, "tracker")} now). Ctrl-C stops it.`);
    await untilStopped(deps, async (signal) => {
      // Each turn, so a store that a newer Orrery took over meanwhile is left alone.
      await enterStore();
      await reported(async () => {
        for (const { id } of await store.list()) if (!signal.aborted) await reported(() => syncOne(id, signal), signal);
      }, signal);
    });
    return 0;
  }

  const [id, ...extra] = args;
  if (id && sub === "pick") return pick(ctx, store, id, extra);
  if (!id || extra.length) throw usage(`trackers ${sub} takes one tracker id`);
  const record = await store.get(id);
  if (!record) throw noTracker(id);
  await enterStore();

  const print = (result: TrackerSyncResult) => {
    if (json) ctx.out(inertJson(asJson(record, result)));
    else printChanges(ctx, result.changes);
  };

  switch (sub) {
    case "preview": {
      // The same read as a full sync, kept nowhere.
      const result = await read(record, { full: true, save: async (next) => next });
      await store.save({ ...record, previewedAt: isoNow() });
      print(result);
      if (!json)
        ctx.out(
          record.state === "on"
            ? "This was a preview: nothing was kept."
            : `This was a preview: nothing was kept. To import it: orrery trackers on ${id}, then orrery trackers sync ${id}`,
        );
      return 0;
    }
    case "sync": {
      if (record.state !== "on") throw isOff(record);
      print(await read(record, { full: ctx.flags.full === true, save }));
      return 0;
    }
    case "on":
      if (record.previewedAt === undefined)
        throw new OrreryError(
          "CONFIG_INVALID",
          `see what an import of ${record.name} would do first: orrery trackers preview ${id}`,
        );
      show(record.state === "on" ? record : await store.save({ ...record, state: "on" }));
      return 0;
    case "off":
      show(record.state === "off" ? record : await store.save({ ...record, state: "off" }));
      return 0;
    default:
      if (record.state === "on")
        throw new OrreryError("CONFIG_INVALID", `${record.name} is on; turn it off first: orrery trackers off ${id}`);
      await store.remove(record);
      ctx.out(json ? inertJson({ removed: id }) : `Removed ${inertLine(record.name, 200)} and its links.`);
      return 0;
  }
}
