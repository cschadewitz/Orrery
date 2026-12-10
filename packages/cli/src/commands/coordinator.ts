/**
 * `orrery coordinator ...` - talk to the daemon's coordinator from a terminal (#1884, C1.7), for a
 * server reached over SSH and for tests. Incubating: behind the `coordinator` flag (ADR 0013).
 *
 *   coordinator threads [--status open|closed] [--limit n] [--json]   your threads, newest first
 *   coordinator chat [<threadId>] [--title text] [--message text]     open or resume a thread and talk
 *   coordinator stop                                                  close every live session, end every mandate
 *
 * Every command goes over the same daemon methods the app uses (protocol 2.83), with the
 * credential this CLI presents: the workspace's local token, `ORRERY_DAEMON_TOKEN`, or the file
 * `ORRERY_DAEMON_TOKEN_FILE` names, which is how a remote daemon is reached
 * (`ORRERY_DAEMON_URL=https://...`). Nothing here reads or writes the store itself.
 *
 * What the coordinator says is printed inert, the way the CLI prints an agent's question: under
 * Orrery's own label, each line indented, every control character shown as `?`, so agent text can
 * only be read and never act on the terminal.
 */
import readline from "node:readline";
import { featureEnabled, OrreryError } from "@orrery/core";
import {
  COORDINATOR_CANCEL_TURN_METHOD,
  COORDINATOR_SEND_METHOD,
  COORDINATOR_STOP_METHOD,
  COORDINATOR_THREADS_CLOSE_METHOD,
  COORDINATOR_THREADS_GET_METHOD,
  COORDINATOR_THREADS_LIST_METHOD,
  COORDINATOR_THREADS_OPEN_METHOD,
  CoordinatorCancelTurnResultSchema,
  CoordinatorSendResultSchema,
  CoordinatorStopResultSchema,
  CoordinatorThreadResultSchema,
  CoordinatorThreadsListResultSchema,
  HELLO_METHOD,
  helloOffer,
  type CoordinatorMessageView,
  type CoordinatorThreadSummaryView,
  type CoordinatorThreadView,
} from "@orrery/protocol";
import { daemonCall } from "../daemon-client.js";
import { inline, quoted } from "../human-input-cli.js";
import { ORRERY_VERSION, type CommandContext } from "./index.js";

export const COORDINATOR_HELP =
  "coordinator <chat|threads|stop> ...  The daemon's coordinator agent (incubating, flag coordinator), from a terminal. Through the running daemon.";

export const COORDINATOR_USAGE = `Incubating: needs ORRERY_INCUBATING=coordinator here and on the daemon.

  coordinator threads [--status open|closed] [--limit n] [--json]
  coordinator chat [<threadId>] [--title text] [--message text]
  coordinator stop

threads lists your coordinator threads on the daemon, most recently updated first.
chat opens a new thread, or resumes the one named, prints what it holds and reads your messages
line by line. With --message it sends that one message, prints the answer and exits. In a chat,
/close closes the thread and /quit (or end of input) leaves it open. Ctrl-C while the coordinator
answers cancels its turn.
stop closes every live coordinator session on the daemon and ends every mandate. Threads stay
readable.
What the coordinator says is printed inert: control characters show as ?.
--endpoint <url>, --host/--port or ORRERY_DAEMON_URL choose the daemon (default 127.0.0.1:6722).
A remote daemon needs https and a credential holding coordinator.use: ORRERY_DAEMON_TOKEN, or
ORRERY_DAEMON_TOKEN_FILE naming a file that holds it.`;

type Call = (method: string, params: unknown) => Promise<unknown>;

/** Test seams: how often a running turn is read again, and where chat lines come from. */
export interface CoordinatorCommandOptions {
  pollMs?: number;
  input?: NodeJS.ReadableStream;
}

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
      `the daemon at ${url} does not offer the coordinator to this credential: the daemon needs ORRERY_INCUBATING=coordinator (a release with protocol 2.83 or later), and the credential needs coordinator.use`,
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
  if (!featureEnabled("coordinator"))
    throw new OrreryError(
      "NOT_SUPPORTED",
      "the coordinator is off: it is incubating; set ORRERY_INCUBATING=coordinator to try it",
    );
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
        `stopped: ${result.sessionsClosed} live ${result.sessionsClosed === 1 ? "session" : "sessions"} closed, ${result.turnsCancelled} ${result.turnsCancelled === 1 ? "turn" : "turns"} cancelled, ${result.mandatesEnded} ${result.mandatesEnded === 1 ? "mandate" : "mandates"} ended. Threads stay readable.`,
      );
      return 0;
    }
    default:
      throw new OrreryError(
        "CONFIG_INVALID",
        `unknown coordinator command '${inline(sub)}': use chat, threads or stop`,
      );
  }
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

async function chat(
  ctx: CommandContext,
  call: Call,
  threadId: string | undefined,
  options: CoordinatorCommandOptions,
): Promise<number> {
  const pollMs = options.pollMs ?? 500;
  const title = str(ctx, "title");
  const opened = CoordinatorThreadResultSchema.parse(
    threadId
      ? await call(COORDINATOR_THREADS_GET_METHOD, { threadId })
      : await call(COORDINATOR_THREADS_OPEN_METHOD, title ? { title } : {}),
  ).thread;
  ctx.out(
    `${threadId ? "thread" : "opened"} ${opened.id}${opened.title ? `  ${inline(opened.title)}` : ""}${opened.status === "closed" ? "  (closed)" : ""}`,
  );
  let seen = -1;
  const show = (thread: CoordinatorThreadView) => {
    for (const message of thread.messages) {
      if (message.seq <= seen) continue;
      for (const line of messageLines(message)) ctx.out(line);
    }
    seen = Math.max(seen, thread.lastSeq);
  };
  show(opened);
  if (opened.status === "closed") return 0;

  const read = async () =>
    CoordinatorThreadResultSchema.parse(
      await call(COORDINATOR_THREADS_GET_METHOD, { threadId: opened.id, afterSeq: seen }),
    ).thread;

  /** Send one message; follow the turn it started until it ends, printing what is said. */
  const send = async (text: string) => {
    const sent = CoordinatorSendResultSchema.parse(await call(COORDINATOR_SEND_METHOD, { threadId: opened.id, text }));
    // Our own message is already on screen as typed.
    seen = Math.max(seen, sent.seq);
    if (!sent.turnId) {
      ctx.out("[orrery] recorded. No coordinator agent answers on this daemon yet.");
      return;
    }
    let cancelled = false;
    const cancel = () => {
      if (cancelled) return;
      cancelled = true;
      ctx.err("[orrery] cancelling the coordinator's turn...");
      void call(COORDINATOR_CANCEL_TURN_METHOD, { threadId: opened.id })
        .then((r) => CoordinatorCancelTurnResultSchema.parse(r))
        .catch(() => undefined);
    };
    process.on("SIGINT", cancel);
    try {
      for (;;) {
        const thread = await read();
        show(thread);
        const turn = thread.turns.find((t) => t.id === sent.turnId);
        if (thread.runningTurn !== sent.turnId && turn && turn.status !== "running") {
          if (turn.status !== "completed")
            ctx.out(
              `[orrery] the coordinator's turn ended: ${turn.status}${turn.code ? ` (${inline(turn.code)})` : ""}`,
            );
          return;
        }
        if (thread.status === "closed") return;
        await sleep(pollMs);
      }
    } finally {
      process.off("SIGINT", cancel);
    }
  };

  const message = str(ctx, "message");
  if (message !== undefined) {
    await send(message);
    return 0;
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
      if (line) await send(line);
      if (interactive) rl.prompt();
    }
  } finally {
    rl.close();
  }
  ctx.out(`left ${opened.id} open: resume it with 'orrery coordinator chat ${opened.id}'`);
  return 0;
}
