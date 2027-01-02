/**
 * `orrery coordinator ...` - talk to the daemon's coordinator from a terminal (#1884, C1.7), for a
 * server reached over SSH and for tests. Incubating: behind the `coordinator` flag (ADR 0014).
 *
 *   coordinator threads [--status open|closed] [--limit n] [--json]   your threads, newest first
 *   coordinator chat [<threadId>] [--title text] [--message text]     open or resume a thread and talk
 *   coordinator stop                                                  stop your sessions, turns and mandates
 *   coordinator export <threadId> [--out file]                        one of your threads as text
 *   coordinator daemons [--json]                                      the daemons your coordinator reaches (#1898)
 *
 * Every command goes over the same daemon methods the app uses (protocol 2.83), with the
 * credential this CLI presents: the workspace's local token, `ORRERY_DAEMON_TOKEN`, or the file
 * `ORRERY_DAEMON_TOKEN_FILE` names, which is how a remote daemon is reached
 * (`ORRERY_DAEMON_URL=https://...`). Nothing here reads or writes the store itself.
 *
 * A chat reads the thread in the daemon's bounded pages, moving its cursor only past what a page
 * returned and printing every message it has not printed, from any client, except the exact
 * messages this CLI sent (already on screen as typed). Ctrl-C cancels only the turn this CLI's
 * message started, by its id; a cancel the daemon refuses or cannot do is said, and the chat stops
 * following that turn rather than waiting on it.
 *
 * A chat also prints each one-off workflow waiting for approval (#2445, `one-off-card.ts`), and
 * takes `/approve <id>` and `/deny <id> [note]` for those it printed: an approval names the digest
 * of the very arguments printed. Every other action is decided in the app. An answer that is lost
 * is never called a refusal: the daemon may have started the workflow, so the chat reads the action
 * again and says what the daemon shows, and `/check <id>` reads it once more.
 *
 * An export (#1906) is built here from `coordinator.threads.get` pages and nothing else, so it holds
 * exactly what the thread's owner can read (another principal's thread answers as not found) and no
 * more: no tool bodies, no agent session ids, and not the model-written summary the daemon primes
 * sessions from, which no read method returns. `--out` writes a new file with mode 0600 (only the
 * caller can read it) and never over an existing one. On Windows a file mode sets no DACL, and the new
 * file inherits its folder's ACL, which this CLI cannot verify is private, so `--out` is refused there
 * before anything is read: the export goes to standard output, for the caller to put somewhere they
 * know is private.
 *
 * What the coordinator says is printed inert, the way the CLI prints an agent's question: under
 * Orrery's own label, each line indented, every control character shown as `?`, so agent text can
 * only be read and never act on the terminal.
 */
import { writeFile } from "node:fs/promises";
import readline from "node:readline";
import { featureEnabled, featureTurnOn, OrreryError, setProcessOptIns } from "@orrery/core";
import {
  COORDINATOR_ACTIONS_DECIDE_METHOD,
  COORDINATOR_ACTIONS_LIST_MAX,
  COORDINATOR_ACTIONS_LIST_METHOD,
  COORDINATOR_CANCEL_TURN_METHOD,
  COORDINATOR_DAEMONS_LIST_METHOD,
  CoordinatorDaemonsListResultSchema,
  type CoordinatorDaemonView,
  COORDINATOR_SEND_METHOD,
  COORDINATOR_STOP_METHOD,
  COORDINATOR_THREADS_CLOSE_METHOD,
  COORDINATOR_THREADS_GET_METHOD,
  COORDINATOR_THREADS_LIST_METHOD,
  COORDINATOR_THREADS_OPEN_METHOD,
  coordinatorDecisionRefused,
  CoordinatorActionsDecideResultSchema,
  CoordinatorActionsListResultSchema,
  CoordinatorCancelTurnResultSchema,
  CoordinatorSendResultSchema,
  CoordinatorStopResultSchema,
  CoordinatorThreadResultSchema,
  CoordinatorThreadsListResultSchema,
  HELLO_METHOD,
  helloOffer,
  ONE_OFF_WORKFLOWS_FLAG,
  ProtocolFault,
  RUN_ONE_OFF_WORKFLOW_TOOL,
  type CoordinatorActionDetailView,
  type CoordinatorMessageView,
  type CoordinatorThreadResult,
  type CoordinatorThreadSummaryView,
  type CoordinatorThreadView,
  type CoordinatorTurnView,
} from "@orrery/protocol";
import { workspaceOptIns } from "../bootstrap.js";
import { daemonCall } from "../daemon-client.js";
import { incubatingHelp } from "../incubating-help.js";
import { inline, quoted } from "../human-input-cli.js";
import { ORRERY_VERSION, type CommandContext } from "./index.js";
import { oneOffCardLines } from "./one-off-card.js";

export const COORDINATOR_HELP =
  "coordinator <chat|threads|stop|export|daemons> ...  The daemon's coordinator agent (experimental, flag coordinator), from a terminal. Through the running daemon.";

export const COORDINATOR_USAGE = `Experimental: needs experimental: { coordinator: true } in orrery.config.yaml (or
ORRERY_EXPERIMENTAL=coordinator) here and on the daemon.

  coordinator threads [--status open|closed] [--limit n] [--json]
  coordinator chat [<threadId>] [--title text] [--message text]
  coordinator stop
  coordinator export <threadId> [--out file]
  coordinator daemons [--json]

threads lists your coordinator threads on the daemon, most recently updated first.
chat opens a new thread, or resumes the one named, prints what it holds and reads your messages
line by line. With --message it sends that one message, prints the answer and exits. In a chat,
/close closes the thread and /quit (or end of input) leaves it open. Ctrl-C while the coordinator
answers cancels the turn your message started (never another client's); a second Ctrl-C stops
following it.
${incubatingHelp(
  ONE_OFF_WORKFLOWS_FLAG,
  `A chat prints each one-off workflow the coordinator asks to run in full: /approve <id> starts it and
/deny <id> [note] refuses it. /check <id> says where one stands, for when an answer was lost. Other
actions are decided in the app.
`,
)}stop closes your live coordinator sessions, cancels your running turns and ends the mandates you
granted; another person's are untouched. Threads stay readable.
export prints one of your threads as text (or writes it to a new file with --out, readable only by
you): what the daemon's thread read returns to you, nothing more. A purged thread exports with its
content gone. --out is refused on Windows, where Orrery cannot make a file only you can read: print to
standard output and redirect it to a folder you know is private.
daemons lists the daemons its coordinator reaches: whether each answered just now, when it was last
heard, its protocol, when its credential expires and how many tools it offers.
${incubatingHelp(
  "coordinator-remote",
  `Besides this daemon, those are its linked daemons (coordinator.linkedDaemons, each enrolled with
orrery remote enroll <id> --coordinator), incubating: ORRERY_INCUBATING=coordinator-remote on the
daemon too.
`,
)}What the coordinator says is printed inert: control characters show as ?.
--endpoint <url>, --host/--port or ORRERY_DAEMON_URL choose the daemon (default 127.0.0.1:6722).
A remote daemon needs https and a credential holding coordinator.use: ORRERY_DAEMON_TOKEN, or
ORRERY_DAEMON_TOKEN_FILE naming a file that holds it.`;

type Call = ((method: string, params: unknown, options?: { timeoutMs?: number }) => Promise<unknown>) & {
  offers: (method: string) => boolean;
};

/**
 * How long `daemons` waits: the daemon dials each linked one before it answers, and one that is off the
 * network or asleep answers nothing at all, so its dial runs to ssh's own limit (15 s) before the
 * row says unreachable. Longer than that and the calls on a slow link.
 */
const DAEMONS_TIMEOUT_MS = 60_000;

/** Test seams: how often a running turn is read again, where chat lines come from, and Ctrl-C. */
export interface CoordinatorCommandOptions {
  pollMs?: number;
  input?: NodeJS.ReadableStream;
  /** Listen for an interrupt while a turn is followed; returns the unlisten. Default: SIGINT. */
  onInterrupt?: (handler: () => void) => () => void;
}

const onSigint = (handler: () => void) => {
  process.on("SIGINT", handler);
  return () => {
    process.off("SIGINT", handler);
  };
};

/** The daemon at `url`, checked once to offer the coordinator. */
async function connect(ctx: CommandContext, url: string): Promise<Call> {
  const hello = (await daemonCall(ctx, url, HELLO_METHOD, {
    client: `orrery/${ORRERY_VERSION}`,
    ...helloOffer(),
  })) as { methods?: string[] } | undefined;
  if (!hello)
    throw new OrreryError("NOT_SUPPORTED", `no daemon answers at ${url}: start one with 'orrery serve'`, { url });
  // `hello.methods` lists only what this credential may call, so the two causes look alike here.
  if (!hello.methods?.includes(COORDINATOR_THREADS_LIST_METHOD))
    throw new OrreryError(
      "NOT_SUPPORTED",
      `the daemon at ${url} does not offer the coordinator to this credential: the daemon needs the coordinator turned on (experimental: { coordinator: true } in its orrery.config.yaml, or ORRERY_EXPERIMENTAL=coordinator; a release with protocol 2.83 or later), and the credential needs coordinator.use`,
      { url },
    );
  const methods = new Set(hello.methods);
  const call: (...args: Parameters<Call>) => Promise<unknown> = async (method, params, options) => {
    if (!methods.has(method))
      throw new OrreryError("NOT_SUPPORTED", `the daemon at ${url} does not offer '${method}' (is it --read-only?)`, {
        url,
      });
    const result = await daemonCall(ctx, url, method, params, options);
    if (result === undefined) throw new OrreryError("NOT_SUPPORTED", `the daemon at ${url} stopped answering`, { url });
    return result;
  };
  return Object.assign(call, { offers: (method: string) => methods.has(method) });
}

const str = (ctx: CommandContext, flag: string): string | undefined =>
  typeof ctx.flags[flag] === "string" ? ctx.flags[flag] : undefined;

/** One thread on one line: id, status, counts and when, then its title. */
export function threadLine(thread: CoordinatorThreadSummaryView): string {
  const parts = [
    thread.id,
    thread.status,
    `${thread.messageCount} ${thread.messageCount === 1 ? "message" : "messages"}`,
    ...(thread.runningTurn ? ["answering"] : []),
    ...(thread.pendingActions ? [`${thread.pendingActions} waiting on you`] : []),
    `updated ${thread.updatedAt}`,
  ];
  return `${parts.join("  ")}${thread.title ? `  ${inline(thread.title)}` : ""}`;
}

/** One daemon on one line: id, link, whether it answered, freshness, protocol, expiry, tools or why not. */
export function daemonLine(daemon: CoordinatorDaemonView): string {
  const parts = [
    daemon.id,
    daemon.link,
    daemon.reachable ? "reachable" : "unreachable",
    daemon.lastHeardAt ? `last heard ${daemon.lastHeardAt}` : "never heard",
    ...(daemon.protocol ? [`protocol ${daemon.protocol.major}.${daemon.protocol.minor}`] : []),
    ...(daemon.credentialExpiresAt ? [`credential expires ${daemon.credentialExpiresAt}`] : []),
    `${daemon.tools.length} ${daemon.tools.length === 1 ? "tool" : "tools"}`,
  ];
  return `${parts.join("  ")}  ${inline(daemon.name)}${daemon.problem ? `\n  ${inline(daemon.problem.message)}` : ""}`;
}

/** One message: Orrery's label, then the words, quoted and inert. Yours too: they come back from the daemon. */
export function messageLines(message: CoordinatorMessageView): string[] {
  const who = message.role === "agent" ? "coordinator" : "you";
  return [`[orrery] ${who} at ${message.at}:`, quoted(message.text)];
}

const sleep = (ms: number) => new Promise((resolve) => setTimeout(resolve, ms));

export async function coordinatorCommand(
  ctx: CommandContext,
  url: string,
  options: CoordinatorCommandOptions = {},
): Promise<number> {
  // Experimental (#1908): on where this workspace's configuration turns it on, or
  // ORRERY_EXPERIMENTAL names it.
  setProcessOptIns(await workspaceOptIns(ctx.cwd, ctx.configPath));
  if (!featureEnabled("coordinator"))
    throw new OrreryError("NOT_SUPPORTED", `the coordinator is off: it needs ${featureTurnOn("coordinator")}`);
  const [sub, ...args] = ctx.positionals;
  switch (sub) {
    case undefined:
    case "threads":
      return threads(ctx, await connect(ctx, url));
    case "chat":
      return chat(ctx, await connect(ctx, url), args[0], options);
    case "stop": {
      const call = await connect(ctx, url);
      const result = CoordinatorStopResultSchema.parse(await call(COORDINATOR_STOP_METHOD, {}));
      ctx.out(
        `stopped your coordinator work: ${result.sessionsClosed} live ${result.sessionsClosed === 1 ? "session" : "sessions"} closed, ${result.turnsCancelled} ${result.turnsCancelled === 1 ? "turn" : "turns"} cancelled, ${result.mandatesEnded} ${result.mandatesEnded === 1 ? "mandate" : "mandates"} ended. Threads stay readable.`,
      );
      return 0;
    }
    case "export":
      return exportThread(ctx, await connect(ctx, url), args[0]);
    case "daemons": {
      const result = CoordinatorDaemonsListResultSchema.parse(
        await (
          await connect(ctx, url)
        )(COORDINATOR_DAEMONS_LIST_METHOD, {}, { timeoutMs: DAEMONS_TIMEOUT_MS }),
      );
      if (ctx.flags.json) ctx.out(JSON.stringify(result, null, 2));
      else for (const daemon of result.daemons) ctx.out(daemonLine(daemon));
      return 0;
    }
    default:
      throw new OrreryError(
        "CONFIG_INVALID",
        `unknown coordinator command '${inline(sub)}': use chat, threads, stop, export or daemons`,
      );
  }
}

/** Every page of the caller's thread, from the beginning: the thread as `coordinator.threads.get` gives it. */
async function readWhole(call: Call, threadId: string): Promise<{ thread: CoordinatorThreadView; asOf: string }> {
  let page = CoordinatorThreadResultSchema.parse(await call(COORDINATOR_THREADS_GET_METHOD, { threadId }));
  const whole: CoordinatorThreadView = { ...page.thread };
  const byId = <T extends { id: string }>(into: T[], more: readonly T[]) => {
    for (const item of more) {
      const at = into.findIndex((x) => x.id === item.id);
      if (at < 0) into.push(item);
      else into[at] = item;
    }
  };
  whole.messages = [...page.thread.messages];
  whole.turns = [...page.thread.turns];
  whole.toolCalls = [...page.thread.toolCalls];
  whole.actions = [...page.thread.actions];
  while (!page.complete) {
    page = CoordinatorThreadResultSchema.parse(
      await call(COORDINATOR_THREADS_GET_METHOD, { threadId, cursor: page.nextCursor }),
    );
    const { messages, turns, toolCalls, actions, ...summary } = page.thread;
    Object.assign(whole, summary);
    // A message is written once; turns, calls and actions come again when they change.
    const seen = new Set(whole.messages.map((m) => m.seq));
    whole.messages.push(...messages.filter((m) => !seen.has(m.seq)));
    byId(whole.turns, turns);
    byId(whole.toolCalls, toolCalls);
    byId(whole.actions, actions);
  }
  whole.messages.sort((a, b) => a.seq - b.seq);
  return { thread: whole, asOf: page.asOf };
}

/**
 * A thread as plain text: a header, the conversation in journal order, then the tool calls and
 * actions as the journal keeps them (names, outcomes, digests and identifiers, never bodies). Every
 * piece of text that came from a person, the model or a tool is printed inert.
 */
export function threadExportText(thread: CoordinatorThreadView, asOf: string): string {
  const lines: string[] = [
    `Orrery coordinator thread ${thread.id}${thread.title ? `: ${inline(thread.title)}` : ""}`,
    `Owner: ${inline(thread.owner)}`,
    `Status: ${thread.status}; opened ${thread.openedAt}${thread.closedAt ? `; closed ${thread.closedAt}` : ""}${thread.purgedAt ? `; purged ${thread.purgedAt}` : ""}`,
    `Exported ${asOf} from the daemon's thread read. The coordinator's messages are model output, not a record.`,
  ];
  if (thread.purgedAt)
    lines.push("", "This thread's content was purged after retention: only its id, owner and times are left.");
  lines.push("", `Conversation (${thread.messages.length} ${thread.messages.length === 1 ? "message" : "messages"}):`);
  for (const message of thread.messages)
    lines.push(
      "",
      `#${message.seq} ${message.at} ${message.role === "agent" ? "coordinator (model-written)" : "person"}:`,
      quoted(message.text),
    );
  const turns = [...thread.turns].sort((a, b) => a.startedAt.localeCompare(b.startedAt));
  const unusual = turns.filter((t) => t.status !== "completed");
  if (unusual.length) {
    lines.push("", "Turns that did not complete:");
    for (const t of unusual)
      lines.push(`  ${inline(t.id)} ${t.status}${t.code ? ` (${inline(t.code)})` : ""}, started ${t.startedAt}`);
  }
  if (thread.toolCalls.length) {
    lines.push("", "Tool calls (digests and identifiers only):");
    for (const c of [...thread.toolCalls].sort((a, b) => a.calledAt.localeCompare(b.calledAt))) {
      const result = c.result
        ? `${c.result.outcome}${c.result.code ? ` (${inline(c.result.code)})` : ""}`
        : "no result";
      const refs = [...c.refs, ...(c.result?.refs ?? [])];
      lines.push(
        `  ${c.calledAt} ${inline(c.tool)}: ${result}; args ${c.argsDigest}${refs.length ? `; refs ${refs.map(inline).join(", ")}` : ""}`,
      );
    }
  }
  if (thread.actions.length) {
    lines.push("", "Actions:");
    for (const a of [...thread.actions].sort((x, y) => x.proposedAt.localeCompare(y.proposedAt)))
      lines.push(
        `  ${a.proposedAt} ${inline(a.tool)} (${a.effect}): ${a.status}${a.outcome ? `, ${a.outcome}` : ""}${a.decidedBy ? `; decided by ${inline(a.decidedBy)}` : ""}${a.note ? `; note: ${inline(a.note)}` : ""}`,
      );
  }
  return `${lines.join("\n")}\n`;
}

/**
 * Refuses `--out` where a new file cannot be made readable only by the caller. POSIX: mode 0600 on a
 * file created exclusively does that. Windows: the mode sets only the read-only attribute and the file
 * inherits its folder's ACL, which is not verified here, so no destination is trusted.
 */
export function refuseUnsafeExportOut(platform: NodeJS.Platform = process.platform): void {
  if (platform === "win32")
    throw new OrreryError(
      "CONFIG_INVALID",
      "--out is not available on Windows: Orrery cannot make a file there that only you can read. Leave out --out to print the export, and redirect it to a folder you know is private.",
    );
}

async function exportThread(ctx: CommandContext, call: Call, threadId: string | undefined): Promise<number> {
  if (!threadId) throw new OrreryError("CONFIG_INVALID", "name the thread to export: coordinator export <threadId>");
  const out = str(ctx, "out");
  // Before the thread is read: nothing of it is fetched for a destination that would not be private.
  if (out !== undefined) refuseUnsafeExportOut();
  const { thread, asOf } = await readWhole(call, threadId);
  const text = threadExportText(thread, asOf);
  if (out === undefined) {
    ctx.out(text.replace(/\n$/, ""));
    return 0;
  }
  // A new file, readable only by the caller (POSIX; Windows was refused above): an export never
  // replaces a file or widens who reads it.
  await writeFile(out, text, { encoding: "utf8", mode: 0o600, flag: "wx" });
  ctx.out(`exported ${thread.id} to ${inline(out)}`);
  return 0;
}

async function threads(ctx: CommandContext, call: Call): Promise<number> {
  const status = str(ctx, "status");
  if (status !== undefined && status !== "open" && status !== "closed")
    throw new OrreryError("CONFIG_INVALID", "--status is open or closed");
  const limit = str(ctx, "limit");
  const result = CoordinatorThreadsListResultSchema.parse(
    await call(COORDINATOR_THREADS_LIST_METHOD, {
      ...(status ? { status } : {}),
      ...(limit !== undefined ? { limit: Number(limit) } : {}),
    }),
  );
  if (ctx.flags.json === true) {
    ctx.out(JSON.stringify(result, null, 2));
    return 0;
  }
  if (!result.threads.length) {
    ctx.out("no coordinator threads yet: start one with 'orrery coordinator chat'");
    return 0;
  }
  for (const thread of result.threads) ctx.out(threadLine(thread));
  if (result.total > result.threads.length) ctx.out(`(${result.threads.length} of ${result.total}; --limit for more)`);
  return 0;
}

/** How long a decision may take to answer: an approval's answer comes after the workflow's start. */
const DECIDE_TIMEOUT_MS = 60_000;

/** Where a one-off workflow stands, as the daemon has it. */
function decidedLine(action: CoordinatorActionDetailView): string {
  const id = inline(action.id);
  if (action.status === "proposed") return `[orrery] ${id} is still waiting for a decision`;
  if (action.status === "denied") return `[orrery] denied ${id}`;
  if (action.status === "expired" || action.status === "withdrawn")
    return `[orrery] ${id} is ${action.status}; it never ran`;
  if (action.outcome === "ok")
    return `[orrery] approved ${id}, and started${action.receipt ? `: ${inline(action.receipt)}` : ""}`;
  if (action.outcome === "failed")
    return `[orrery] approved ${id}, but ${action.attempted === false ? "the start was refused and nothing ran" : "the start failed"}${action.code ? ` (${inline(action.code)})` : ""}`;
  if (action.outcome === "unknown") return `[orrery] approved ${id}; whether it started is unknown`;
  if (action.lapsedAt !== undefined) return `[orrery] approved ${id}, but it lapsed before it started`;
  return `[orrery] approved ${id}; Orrery has not recorded yet whether it started`;
}

/** The daemon's refusal of a decision, when the failure is certainly one: nothing was recorded. */
function refusalOf(error: unknown): { message: string; reason: unknown } | undefined {
  if (!(error instanceof OrreryError) && !(error instanceof ProtocolFault)) return undefined;
  // `daemonCall` keeps the daemon's own code and reason in the details of the error it throws.
  const code = error.details?.["code"];
  const { details } = error;
  return coordinatorDecisionRefused({ code: typeof code === "string" ? code : error.code, details })
    ? { message: error.message, reason: details?.["reason"] }
    : undefined;
}

async function chat(
  ctx: CommandContext,
  call: Call,
  threadId: string | undefined,
  options: CoordinatorCommandOptions,
): Promise<number> {
  const pollMs = options.pollMs ?? 500;
  const onInterrupt = options.onInterrupt ?? onSigint;
  const title = str(ctx, "title");
  const first = CoordinatorThreadResultSchema.parse(
    threadId
      ? await call(COORDINATOR_THREADS_GET_METHOD, { threadId })
      : await call(COORDINATOR_THREADS_OPEN_METHOD, title ? { title } : {}),
  );
  const opened = first.thread;
  ctx.out(
    `${threadId ? "thread" : "opened"} ${opened.id}${opened.title ? `  ${inline(opened.title)}` : ""}${opened.status === "closed" ? "  (closed)" : ""}`,
  );

  // The read position: moved only past a page this CLI consumed, never to a `lastSeq` it was told.
  let cursor = first.nextCursor;
  /** The seqs of the messages this CLI sent: the only ones not printed, as they are on screen. */
  const echo = new Set<number>();
  const turns = new Map<string, CoordinatorTurnView>();
  let summary: CoordinatorThreadSummaryView = opened;
  const consume = (page: CoordinatorThreadResult) => {
    for (const message of page.thread.messages) {
      if (echo.delete(message.seq)) continue;
      for (const line of messageLines(message)) ctx.out(line);
    }
    for (const turn of page.thread.turns) turns.set(turn.id, turn);
    summary = page.thread;
    cursor = page.nextCursor;
  };
  /** Read every page after the cursor, through to the journal's end as the daemon has it now. */
  const readOn = async () => {
    for (;;) {
      const page = CoordinatorThreadResultSchema.parse(
        await call(COORDINATOR_THREADS_GET_METHOD, { threadId: opened.id, cursor }),
      );
      consume(page);
      if (page.complete) return;
    }
  };
  /** The one-off workflows printed in this chat: the only actions it decides, by what it printed. */
  const cards = new Map<string, { action: CoordinatorActionDetailView; approvable: boolean }>();
  const canDecide = call.offers(COORDINATOR_ACTIONS_DECIDE_METHOD);
  const printCards = async () => {
    if (!call.offers(COORDINATOR_ACTIONS_LIST_METHOD)) return;
    const { actions } = CoordinatorActionsListResultSchema.parse(
      await call(COORDINATOR_ACTIONS_LIST_METHOD, {
        threadId: opened.id,
        status: ["proposed"],
        limit: COORDINATOR_ACTIONS_LIST_MAX,
      }),
    );
    for (const action of [...actions].reverse()) {
      if (action.tool !== RUN_ONE_OFF_WORKFLOW_TOOL || cards.has(action.id)) continue;
      const { lines, approvable } = oneOffCardLines(action);
      cards.set(action.id, { action, approvable });
      for (const line of lines) ctx.out(line);
      const id = inline(action.id);
      ctx.out(
        canDecide
          ? `[orrery] in this chat, ${approvable ? `type /approve ${id} to start it, or ` : "type "}/deny ${id} [note]. It expires ${action.expiresAt}.`
          : `[orrery] this daemon takes no decisions here (read-only). It expires ${action.expiresAt}.`,
      );
    }
  };
  /** Read a printed card's action again. Undefined: it could not be read. */
  const standing = async (id: string): Promise<CoordinatorActionDetailView | undefined> => {
    try {
      const { actions } = CoordinatorActionsListResultSchema.parse(
        await call(COORDINATOR_ACTIONS_LIST_METHOD, { threadId: opened.id, limit: COORDINATOR_ACTIONS_LIST_MAX }),
      );
      return actions.find((action) => action.id === id);
    } catch {
      return undefined;
    }
  };
  const check = async (id: string) => {
    if (!cards.has(id)) return ctx.err(`[orrery] no one-off workflow ${inline(id)} was shown in this chat`);
    const action = await standing(id);
    if (action) ctx.out(decidedLine(action));
    else ctx.err(`[orrery] ${inline(id)} could not be read, so whether it was decided or started is not known`);
  };
  /**
   * Decide a printed card. A refusal is said, and the chat goes on. Any other failure leaves the
   * outcome unknown (the daemon may have recorded the decision and started the workflow before its
   * answer was lost), so the action is read again and what the daemon shows is said.
   */
  const decide = async (decision: "approve" | "deny", id: string, note: string) => {
    const card = cards.get(id);
    if (!card) return ctx.err(`[orrery] no one-off workflow ${inline(id)} was shown in this chat; nothing was decided`);
    if (decision === "approve" && !card.approvable)
      return ctx.err(`[orrery] ${inline(id)} cannot be shown whole, so it cannot be approved`);
    try {
      const { action } = CoordinatorActionsDecideResultSchema.parse(
        await call(
          COORDINATOR_ACTIONS_DECIDE_METHOD,
          {
            threadId: opened.id,
            actionId: id,
            decision,
            ...(decision === "approve" ? { argsDigest: card.action.argsDigest } : {}),
            ...(note ? { note } : {}),
          },
          { timeoutMs: DECIDE_TIMEOUT_MS },
        ),
      );
      ctx.out(decidedLine(action));
    } catch (error) {
      const refusal = refusalOf(error);
      if (refusal && refusal.reason !== "not-pending")
        return ctx.err(`[orrery] not decided: ${inline(refusal.message)}`);
      ctx.err(
        refusal
          ? `[orrery] ${inline(id)} was already decided or has ended; this changed nothing`
          : `[orrery] no readable answer came back, so whether ${inline(id)} was decided or started is not known`,
      );
      const action = await standing(id);
      if (action) ctx.out(decidedLine(action));
      if (!refusal && (!action || action.status === "proposed"))
        ctx.err(`[orrery] type /check ${inline(id)} before you try again or start this work another way`);
    }
  };

  consume(first);
  if (!first.complete) await readOn();
  if (opened.status === "closed") return 0;
  await printCards();

  /** Send one message; follow the turn it started until it ends, printing what is said. False: it went wrong. */
  const send = async (text: string): Promise<boolean> => {
    const sent = CoordinatorSendResultSchema.parse(await call(COORDINATOR_SEND_METHOD, { threadId: opened.id, text }));
    // Our own message is already on screen as typed; anything another client wrote before it is not.
    echo.add(sent.seq);
    const turnId = sent.turnId;
    if (!turnId) {
      await readOn();
      ctx.out("[orrery] recorded. No coordinator agent answers on this daemon yet.");
      return true;
    }
    let interrupts = 0;
    /** Set when following must stop: what to say, and whether that is a failure. */
    let stop: { say: string; failed: boolean } | undefined;
    const cancel = () => {
      interrupts++;
      if (interrupts > 1) {
        stop ??= { say: `[orrery] stopped following turn ${turnId}; it may still be running`, failed: true };
        return;
      }
      ctx.err("[orrery] cancelling the coordinator's turn...");
      // Bound to this turn at the daemon: a turn another client started since is never touched.
      void call(COORDINATOR_CANCEL_TURN_METHOD, { threadId: opened.id, turnId })
        .then((r) => {
          const answer = CoordinatorCancelTurnResultSchema.parse(r);
          if (answer.cancelled) return;
          if (answer.reason === "ended") ctx.err("[orrery] the turn had already ended; nothing was cancelled");
          else stop ??= { say: `[orrery] the daemon has no turn ${turnId}; nothing was cancelled`, failed: true };
        })
        .catch((error: unknown) => {
          const why = error instanceof Error ? error.message : String(error);
          stop ??= { say: `[orrery] could not cancel turn ${turnId}: ${inline(why)}`, failed: true };
        });
    };
    const unlisten = onInterrupt(cancel);
    try {
      for (;;) {
        await readOn();
        const turn = turns.get(turnId);
        if (turn && turn.status !== "running") {
          if (turn.status !== "completed")
            ctx.out(
              `[orrery] the coordinator's turn ended: ${turn.status}${turn.code ? ` (${inline(turn.code)})` : ""}`,
            );
          return true;
        }
        if (stop) {
          ctx.err(stop.say);
          return !stop.failed;
        }
        if (summary.status === "closed") return true;
        await sleep(pollMs);
      }
    } finally {
      unlisten();
    }
  };

  const message = str(ctx, "message");
  if (message !== undefined) {
    const sent = await send(message);
    await printCards();
    return sent ? 0 : 1;
  }

  const input = options.input ?? process.stdin;
  const interactive = (input as { isTTY?: boolean }).isTTY === true;
  const rl = readline.createInterface({
    input,
    ...(interactive ? { output: process.stdout } : {}),
    terminal: interactive,
  });
  if (interactive) ctx.out("Type a message. /close closes the thread; /quit leaves it open.");
  try {
    if (interactive) rl.setPrompt("> ");
    if (interactive) rl.prompt();
    for await (const raw of rl) {
      const line = raw.trim();
      if (line === "/quit") break;
      if (line === "/close") {
        const closed = CoordinatorThreadResultSchema.parse(
          await call(COORDINATOR_THREADS_CLOSE_METHOD, { threadId: opened.id }),
        ).thread;
        ctx.out(`closed ${closed.id}`);
        return 0;
      }
      const [, verb, id, note] = /^\/(approve|deny|check)(?:\s+(\S+)(?:\s+(.*))?)?$/.exec(line) ?? [];
      if (verb === "check") await check(id ?? "");
      else if (verb) await decide(verb as "approve" | "deny", id ?? "", note ?? "");
      else if (line) {
        await send(line);
        await printCards();
      }
      if (interactive) rl.prompt();
    }
  } finally {
    rl.close();
  }
  ctx.out(`left ${opened.id} open: resume it with 'orrery coordinator chat ${opened.id}'`);
  return 0;
}
