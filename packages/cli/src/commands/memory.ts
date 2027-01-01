/**
 * `orrery memory ...` - tell Orrery to remember something, see what it holds, remove it (#1397).
 * Incubating: behind the `project-memory` flag (ADR 0012).
 *
 *   memory list [--status s,...] [--json]     the entries you may see: shared ones and your own
 *   memory show <id> [--json]                 one entry: sources, scope, trust, level, status
 *   memory history <id> [--json]              the moves one entry has made (#1407)
 *   memory add <text> --kind <kind> [--why text] [--topic t] [--mine] [--place p] [--shareable]
 *   memory supersede <id> <text> --kind <kind> [...the same options]
 *   memory pin <id> [--reason text]           move an entry into the pinned core
 *   memory unpin <id> [--reason text]
 *   memory forget <id> [--yes]                forget it and purge its text from Orrery's store
 *   memory digest [--since t] [--until t]     what was learned in a period, and what waits for you
 *   memory accept <id> [<your wording>]       accept a proposal (#1403)
 *   memory reject <id>                        reject a proposal: it is forgotten
 *   memory undo <id>                          undo a note the admission policy made active
 *   memory decline-pin <id>                   say no to a pin suggestion (#1404)
 *
 * Every command goes through the running daemon (`orrery serve`), the one writer of project
 * memory, which decides who you are from the credential this CLI presents (the workspace's local
 * token, or `ORRERY_DAEMON_TOKEN`). Nothing here writes the store itself, so a CLI beside a daemon
 * never makes a second writer.
 */
import readline from "node:readline/promises";
import { featureEnabled, MemoryStatusSchema, OrreryError, setProcessOptIns, type MemoryEntry } from "@orrery/core";
import {
  HELLO_METHOD,
  helloOffer,
  MEMORY_ACCEPT_METHOD,
  MEMORY_ADD_METHOD,
  MEMORY_DECLINE_PIN_METHOD,
  MEMORY_DIGEST_METHOD,
  MEMORY_FORGET_METHOD,
  MEMORY_REJECT_METHOD,
  MEMORY_UNDO_METHOD,
  MemoryDeclinePinResultSchema,
  MemoryDigestResultSchema,
  MEMORY_GET_METHOD,
  MEMORY_HISTORY_METHOD,
  MEMORY_LIST_METHOD,
  MEMORY_PIN_METHOD,
  MEMORY_SUPERSEDE_METHOD,
  MEMORY_UNPIN_METHOD,
  MemoryEntryResultSchema,
  MemoryForgetResultSchema,
  MemoryHistoryResultSchema,
  MemoryListResultSchema,
  type MemoryAddParams,
  type MemoryMoveView,
} from "@orrery/protocol";
import { workspaceOptIns } from "../bootstrap.js";
import { daemonCall } from "../daemon-client.js";
import { ORRERY_VERSION, type CommandContext } from "./index.js";
import { terminalBody, terminalText } from "./peers.js";

export const MEMORY_HELP =
  "memory <list|show|history|add|supersede|pin|unpin|forget|digest|accept|reject|undo|decline-pin> ...  Project memory (experimental, flag project-memory): what Orrery remembers for agent sessions here. Through the running daemon.";

export const MEMORY_USAGE = `Experimental: needs "experimental: { project-memory: true }" in orrery.config.yaml (or
ORRERY_EXPERIMENTAL=project-memory) here and on the daemon.

  memory list [--status proposed,active,...] [--json]
  memory show <id> [--json]
  memory history <id> [--json]
  memory add <text> --kind <kind> [--why text] [--topic t] [--mine] [--place everywhere|project|repo] [--shareable]
  memory supersede <id> <text> --kind <kind> [same options as add]
  memory pin <id> [--reason text]
  memory unpin <id> [--reason text]
  memory forget <id> [--yes]
  memory digest [--since <iso time>] [--until <iso time>] [--json]
  memory accept <id> [<your own wording>]
  memory reject <id>
  memory undo <id>
  memory decline-pin <id>

The digest lists what Orrery learned and made active on its own in the period (default the last
seven days), each with its id to undo, and the proposals waiting for you to accept or reject.
Orrery has no clock of its own yet: the digest is made when you ask for it.
It also lists notes read and confirmed often enough to suggest pinning: pin one with memory pin,
or decline-pin to stop suggesting it until later work confirms it again.
Notes are made active on their own only with memory.admission: auto in the workspace config;
with the default, ask, every learned note waits for you.
Kinds: preference, convention, lesson, person, rationale, context.
--mine makes it your own entry (only the daemon owner has one); otherwise it is shared.
--place defaults to project (this workspace); repo needs memory.repo in the workspace config.
Entries are private (never written outside Orrery) unless --shareable.
Without the daemon owner's credential an add is a proposal, and nothing else may change.
--host/--port or ORRERY_DAEMON_URL choose the daemon (default 127.0.0.1:6722).`;

type Call = (method: string, params: unknown) => Promise<unknown>;

/** The daemon at `url`, checked once to offer project memory. */
async function connect(ctx: CommandContext, url: string): Promise<Call> {
  const hello = (await daemonCall(ctx, url, HELLO_METHOD, {
    client: `orrery/${ORRERY_VERSION}`,
    ...helloOffer(),
  })) as { methods?: string[] } | undefined;
  if (!hello)
    throw new OrreryError("NOT_SUPPORTED", `no daemon answers at ${url}: start one with 'orrery serve'`, { url });
  if (!hello.methods?.includes(MEMORY_LIST_METHOD))
    throw new OrreryError(
      "NOT_SUPPORTED",
      `the daemon at ${url} keeps no project memory: turn on "experimental: { project-memory: true }" in its configuration and restart it (needs a release with protocol 2.15)`,
      { url },
    );
  const methods = new Set(hello.methods);
  return async (method, params) => {
    if (!methods.has(method))
      throw new OrreryError("NOT_SUPPORTED", `the daemon at ${url} does not offer '${method}' (is it --read-only?)`, {
        url,
      });
    const result = await daemonCall(ctx, url, method, params);
    if (result === undefined) throw new OrreryError("NOT_SUPPORTED", `the daemon at ${url} stopped answering`, { url });
    return result;
  };
}

const str = (ctx: CommandContext, flag: string): string | undefined =>
  typeof ctx.flags[flag] === "string" ? ctx.flags[flag] : undefined;

function need(value: string | undefined, what: string): string {
  if (!value) throw new OrreryError("CONFIG_INVALID", `memory needs ${what}`);
  return value;
}

function writeParams(ctx: CommandContext, text: string | undefined): MemoryAddParams {
  const place = str(ctx, "place");
  return {
    kind: need(str(ctx, "kind"), "--kind") as MemoryAddParams["kind"],
    text: need(text, "the text to remember"),
    ...(str(ctx, "why") ? { why: str(ctx, "why")! } : {}),
    ...(str(ctx, "topic") ? { topic: str(ctx, "topic")! } : {}),
    ...(ctx.flags.mine ? { owner: "user" as const } : {}),
    ...(place ? { place: place as NonNullable<MemoryAddParams["place"]> } : {}),
    ...(ctx.flags.shareable ? { visibility: "shareable" as const } : {}),
  };
}

/** A value under its name: its own further lines stand under its first, so none can pass for a field. */
const field = (text: string): string => terminalBody(text.replaceAll("\r\n", "\n")).join("\n              ");

/** Anybody's text on one line, with every terminal control visible: notes are written by agents too. */
const inLine = (text: string): string => terminalText(text.replace(/\s+/g, " ").trim());

/** One entry on one line: id, status, level, kind, trust, owner and place, then its text. */
export function entryLine(entry: MemoryEntry): string {
  const owner = entry.owner.kind === "shared" ? "shared" : "yours";
  return `${entry.id}  ${entry.status} ${entry.level} ${entry.kind} ${entry.trust} ${owner} ${entry.place.kind}${entry.visibility === "shareable" ? " shareable" : ""}  ${inLine(entry.text)}`;
}

function entryDetail(entry: MemoryEntry): string[] {
  const place =
    entry.place.kind === "everywhere"
      ? "everywhere"
      : entry.place.kind === "project"
        ? `project ${entry.place.workspace}`
        : `repo ${inLine(entry.place.repo)}`;
  return [
    `${entry.id}`,
    `  text:       ${field(entry.text)}`,
    ...(entry.why ? [`  why:        ${field(entry.why)}`] : []),
    `  kind:       ${entry.kind}${entry.topic ? ` (topic ${inLine(entry.topic)})` : ""}`,
    `  owner:      ${entry.owner.kind === "shared" ? "shared" : `yours (${inLine(entry.owner.principal)})`}`,
    `  place:      ${place}`,
    `  trust:      ${entry.trust}`,
    `  level:      ${entry.level}${entry.level === "L3" ? " (pinned)" : ""}`,
    `  status:     ${entry.status}${entry.supersededBy ? ` by ${entry.supersededBy}` : ""}`,
    `  visibility: ${entry.visibility}`,
    `  valid from: ${entry.validFrom}${entry.lastConfirmed ? `, confirmed ${entry.lastConfirmed}` : ""}`,
    ...(entry.supersedes.length ? [`  replaces:   ${entry.supersedes.join(", ")}`] : []),
    ...(entry.replaces ? [`  would replace: ${entry.replaces}`] : []),
    ...(entry.copyOf ? [`  copy of:    ${entry.copyOf}`] : []),
    ...(entry.copies.length ? [`  copies:     ${entry.copies.join(", ")}`] : []),
    `  sources:`,
    ...entry.sources.map(
      (source) =>
        `    - ${source.kind} ${inLine(source.ref)}${source.at ? ` at ${source.at}` : ""}${source.quote ? `: "${inLine(source.quote)}"` : ""}`,
    ),
  ];
}

/** One move on one line: when, what, by whom, then any reason. */
export function moveLine(move: MemoryMoveView): string {
  const by = inLine([move.origin.kind, move.origin.policy ?? move.origin.actor].filter(Boolean).join(" "));
  const what =
    move.kind === "written"
      ? `written ${[move.status, move.level].filter(Boolean).join(" ")}`
      : move.kind === "level"
        ? `level ${move.from} to ${move.to}`
        : move.kind === "superseded"
          ? `superseded by ${move.by}`
          : move.kind === "held"
            ? `held by gate ${move.gate}${move.failed ? ` (failed${move.failure ? `: ${inLine(move.failure)}` : ""})` : ""}`
            : move.kind;
  const replaced = move.replaced?.length ? `, replacing ${move.replaced.join(", ")}` : "";
  const reason = move.reason ? `: ${inLine(move.reason)}` : "";
  return `${move.at}  ${what}${replaced}  (${by})${reason}`;
}

async function confirmForget(ctx: CommandContext, id: string): Promise<boolean> {
  if (ctx.flags.yes) return true;
  if (!process.stdin.isTTY)
    throw new OrreryError("CONFIG_INVALID", "memory forget asks first: pass --yes to forget without asking");
  const rl = readline.createInterface({ input: process.stdin, output: process.stdout });
  try {
    const answer = await rl.question(
      `Forget ${id} and purge its text from Orrery's store? This cannot be undone. [y/N] `,
    );
    return /^y(es)?$/i.test(answer.trim());
  } finally {
    rl.close();
  }
}

export async function memoryCommand(ctx: CommandContext, url: string): Promise<number> {
  // The experimental `project-memory` feature (#1814) is on where this workspace's configuration
  // turns it on (`experimental: { project-memory: true }`), or `ORRERY_EXPERIMENTAL` names it.
  setProcessOptIns(await workspaceOptIns(ctx.cwd, ctx.configPath));
  if (!featureEnabled("project-memory"))
    throw new OrreryError(
      "NOT_SUPPORTED",
      "project memory is off: it is experimental; opt in with `experimental: { project-memory: true }` in orrery.config.yaml (or ORRERY_EXPERIMENTAL=project-memory)",
    );
  const [sub, ...args] = ctx.positionals;
  const json = ctx.flags.json === true;
  const show = (entry: MemoryEntry, verb: string) => {
    if (json) ctx.out(JSON.stringify(entry, null, 2));
    else ctx.out(`${verb} ${entryLine(entry)}`);
  };
  switch (sub) {
    case undefined:
    case "list": {
      const status = str(ctx, "status")
        ?.split(",")
        .map((s) => MemoryStatusSchema.parse(s.trim()));
      const call = await connect(ctx, url);
      const { entries } = MemoryListResultSchema.parse(await call(MEMORY_LIST_METHOD, status ? { status } : {}));
      if (json) ctx.out(JSON.stringify(entries, null, 2));
      else if (!entries.length) ctx.out("no memory entries you may see");
      else for (const entry of entries) ctx.out(entryLine(entry));
      return 0;
    }
    case "show": {
      const id = need(args[0], "an entry id");
      const { entry } = MemoryEntryResultSchema.parse(await (await connect(ctx, url))(MEMORY_GET_METHOD, { id }));
      if (json) ctx.out(JSON.stringify(entry, null, 2));
      else for (const line of entryDetail(entry)) ctx.out(line);
      return 0;
    }
    case "history": {
      const id = need(args[0], "an entry id");
      const history = MemoryHistoryResultSchema.parse(await (await connect(ctx, url))(MEMORY_HISTORY_METHOD, { id }));
      if (json) ctx.out(JSON.stringify(history, null, 2));
      else {
        if (history.earlier) ctx.out(`${history.earlier} earlier moves are not shown`);
        for (const move of history.moves) ctx.out(moveLine(move));
      }
      return 0;
    }
    case "add": {
      const params = writeParams(ctx, args.join(" ").trim() || undefined);
      const { entry } = MemoryEntryResultSchema.parse(await (await connect(ctx, url))(MEMORY_ADD_METHOD, params));
      show(entry, entry.status === "proposed" ? "proposed" : "remembered");
      if (!json && entry.visibility === "private")
        ctx.out(
          "private: agent sessions are told it only where the workspace sets memory.privateEntries; --shareable lets every session here see it",
        );
      return 0;
    }
    case "supersede": {
      const id = need(args[0], "the id of the entry it replaces");
      const params = { id, ...writeParams(ctx, args.slice(1).join(" ").trim() || undefined) };
      const { entry } = MemoryEntryResultSchema.parse(await (await connect(ctx, url))(MEMORY_SUPERSEDE_METHOD, params));
      show(entry, `replaced ${id} with`);
      return 0;
    }
    case "pin":
    case "unpin": {
      const id = need(args[0], "an entry id");
      const reason = str(ctx, "reason");
      const { entry } = MemoryEntryResultSchema.parse(
        await (
          await connect(ctx, url)
        )(sub === "pin" ? MEMORY_PIN_METHOD : MEMORY_UNPIN_METHOD, { id, ...(reason ? { reason } : {}) }),
      );
      show(entry, sub === "pin" ? "pinned" : "unpinned");
      return 0;
    }
    case "forget": {
      const id = need(args[0], "an entry id");
      // Connect first, so a refused or absent daemon is said before the question is asked.
      const call = await connect(ctx, url);
      if (!(await confirmForget(ctx, id))) {
        ctx.out("nothing forgotten");
        return 1;
      }
      const result = MemoryForgetResultSchema.parse(await call(MEMORY_FORGET_METHOD, { id }));
      if (json) {
        ctx.out(JSON.stringify(result, null, 2));
        return 0;
      }
      ctx.out(
        result.forgotten
          ? `forgot ${id}; purged its text from ${result.purged} journal event${result.purged === 1 ? "" : "s"}`
          : `${id} was already forgotten; purged ${result.purged} remaining copy${result.purged === 1 ? "" : "ies"} of its text`,
      );
      if (result.remains.length) {
        ctx.out("It may remain where Orrery cannot reach:");
        for (const line of result.remains) ctx.out(`  - ${line}`);
      }
      return 0;
    }
    case "digest": {
      const since = str(ctx, "since"),
        until = str(ctx, "until");
      const digest = MemoryDigestResultSchema.parse(
        await (
          await connect(ctx, url)
        )(MEMORY_DIGEST_METHOD, {
          ...(since ? { since } : {}),
          ...(until ? { until } : {}),
        }),
      );
      if (json) {
        ctx.out(JSON.stringify(digest, null, 2));
        return 0;
      }
      ctx.out(`Learned ${digest.since} to ${digest.until}:`);
      if (!digest.admitted.length) ctx.out("  nothing was made active on its own");
      for (const item of digest.admitted)
        ctx.out(
          item.entry
            ? `  ${item.undoable ? "" : "(no longer undoable) "}${entryLine(item.entry)}`
            : `  ${item.entryId}  undone or forgotten`,
        );
      if (digest.admitted.some((item) => item.undoable)) ctx.out("Undo one with: orrery memory undo <id>");
      ctx.out(`Waiting for you (${digest.waiting.length}):`);
      for (const entry of digest.waiting) ctx.out(`  ${entryLine(entry)}`);
      if (digest.waiting.length)
        ctx.out("Answer with: orrery memory accept <id> [your wording] | orrery memory reject <id>");
      if (digest.suggestionsUnknown !== undefined) ctx.out(`Pin suggestions: unknown, ${digest.suggestionsUnknown}`);
      else if (digest.suggestions?.length) {
        ctx.out(`Suggested for the pinned core (${digest.suggestions.length}):`);
        for (const item of digest.suggestions) ctx.out(`  ${entryLine(item.entry)}\n    ${inLine(item.reason)}`);
        ctx.out("Pin one with: orrery memory pin <id> | not now: orrery memory decline-pin <id>");
      }
      return 0;
    }
    case "decline-pin": {
      const id = need(args[0], "the id of the suggested note");
      const result = MemoryDeclinePinResultSchema.parse(
        await (
          await connect(ctx, url)
        )(MEMORY_DECLINE_PIN_METHOD, { id }),
      );
      if (json) ctx.out(JSON.stringify(result, null, 2));
      else ctx.out(`declined pinning ${id}: it is not suggested again until later work confirms it`);
      return 0;
    }
    case "accept": {
      const id = need(args[0], "the id of the proposal");
      const text = args.slice(1).join(" ").trim();
      const { entry } = MemoryEntryResultSchema.parse(
        await (
          await connect(ctx, url)
        )(MEMORY_ACCEPT_METHOD, { id, ...(text ? { text } : {}) }),
      );
      show(entry, "accepted");
      return 0;
    }
    case "reject":
    case "undo": {
      const id = need(args[0], sub === "reject" ? "the id of the proposal" : "the id of the note");
      const result = MemoryForgetResultSchema.parse(
        await (
          await connect(ctx, url)
        )(sub === "reject" ? MEMORY_REJECT_METHOD : MEMORY_UNDO_METHOD, { id }),
      );
      if (json) ctx.out(JSON.stringify(result, null, 2));
      else ctx.out(`${sub === "reject" ? "rejected" : "undid"} ${id}: it is forgotten and its text purged`);
      return 0;
    }
    default:
      throw new OrreryError("CONFIG_INVALID", `unknown memory command '${sub}'; see orrery memory --help`);
  }
}
