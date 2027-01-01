/**
 * `orrery peers ...` - inspect peer collaboration in a run (#377). Experimental: behind the
 * `peer-collaboration` flag (ADR 0013), which the workspace's configuration turns on
 * (`experimental: { peer-collaboration: true }`), or `ORRERY_EXPERIMENTAL`.
 *
 *   peers list <runId> [--json]                         participants: presence, delivery mode, queue
 *   peers messages <runId> [--participant id] [--state s] [--limit n] [--cursor c] [--json]
 *                                                       messages and each recipient's delivery state
 *   peers show <messageId> --run <runId> [--json]       one message with its body
 *   peers cancel <messageId> --run <runId> [--json]     cancel its deliveries not yet received
 *
 * Every command reads through the running daemon (`orrery serve`), the mailbox's one home, as the
 * credential this CLI presents. `runId` names any run of the tree; the daemon answers for its root
 * run's scope, under `runs.read` (`cancel`: `runs.control`, audited, protocol 2.101). A run, participant or message the credential may not see answers
 * exactly as one that does not exist. Nothing here reads the store itself.
 *
 * A figure the daemon cannot know (a run another process drives) prints as `unknown`, never `0`.
 * Delivery states say what Orrery observed: `received` is receipt and `acknowledged` is the agent's
 * `inbox_ack`, neither is agreement.
 */
import {
  featureEnabled,
  OrreryError,
  PEER_COLLABORATION_FLAG,
  PeerDeliveryStateSchema,
  setProcessOptIns,
} from "@orrery/core";
import {
  HELLO_METHOD,
  helloOffer,
  PEERS_MESSAGES_CANCEL_METHOD,
  PEERS_MESSAGES_GET_METHOD,
  PEERS_MESSAGES_LIST_METHOD,
  PEERS_PARTICIPANTS_LIST_METHOD,
  PeersMessagesCancelResultSchema,
  PeersMessagesGetResultSchema,
  PeersMessagesListResultSchema,
  PeersParticipantsListResultSchema,
  type PeerDeliveryView,
  type PeerMessageSummaryView,
  type PeerMessageView,
  type PeerParticipantView,
} from "@orrery/protocol";
import { workspaceOptIns } from "../bootstrap.js";
import { daemonCall } from "../daemon-client.js";
import { ORRERY_VERSION, type CommandContext } from "./index.js";

/** The most messages one page may hold (`peers.messages.list`'s own bound). */
const MAX_LIMIT = 200;

export const PEERS_HELP =
  "peers <list|messages|show|cancel> ...  Peer collaboration (experimental, flag peer-collaboration): who collaborates in a run, and where each message went. Through the running daemon.";

export const PEERS_USAGE = `Experimental: needs "experimental: { peer-collaboration: true }" in orrery.config.yaml (or
ORRERY_EXPERIMENTAL=peer-collaboration) here and on the daemon.

  peers list <runId> [--json]
  peers messages <runId> [--participant <participantId>] [--state <state>] [--limit n] [--cursor c] [--json]
  peers show <messageId> --run <runId> [--json]
  peers cancel <messageId> --run <runId> [--json]

cancel stops every delivery of the message not yet received, as an operator (runs.control on the
run; audited). A delivery already received stays received: cancel never takes a message back.
<runId> may be any run of the tree: the daemon answers for its root run.
--limit is 1 to ${MAX_LIMIT} messages a page (default 50); --cursor continues where "more:" says.
States: ${PeerDeliveryStateSchema.options.join(", ")}.
received means the message reached the agent; acknowledged means the agent called inbox_ack.
Neither means it agreed. A queue the daemon cannot see (a run driven elsewhere) shows "unknown".
A run or message your credential may not read answers as not found.
--host/--port or ORRERY_DAEMON_URL choose the daemon (default 127.0.0.1:6722).`;

type Call = (method: string, params: unknown) => Promise<unknown>;

/** The daemon at `url`, checked once to offer peer collaboration. */
async function connect(ctx: CommandContext, url: string): Promise<Call> {
  const hello = (await daemonCall(ctx, url, HELLO_METHOD, {
    client: `orrery/${ORRERY_VERSION}`,
    ...helloOffer(),
  })) as { methods?: string[] } | undefined;
  if (!hello)
    throw new OrreryError("NOT_SUPPORTED", `no daemon answers at ${url}: start one with 'orrery serve'`, { url });
  if (!hello.methods?.includes(PEERS_PARTICIPANTS_LIST_METHOD))
    throw new OrreryError(
      "NOT_SUPPORTED",
      `the daemon at ${url} serves no peer collaboration: turn on "experimental: { peer-collaboration: true }" in its configuration and restart it (needs protocol 2.100), or your credential cannot read runs`,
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
  if (!value) throw new OrreryError("CONFIG_INVALID", `peers needs ${what}`);
  return value;
}

/** `--limit`: a whole number from 1 to 200, checked here rather than refused by the daemon. */
function pageLimit(value: string): number {
  const limit = /^\d+$/.test(value) ? Number(value) : Number.NaN;
  if (!(limit >= 1 && limit <= MAX_LIMIT))
    throw new OrreryError("CONFIG_INVALID", `--limit must be a whole number from 1 to ${MAX_LIMIT}, not '${value}'`);
  return limit;
}

function deliveryState(value: string) {
  const parsed = PeerDeliveryStateSchema.safeParse(value);
  if (!parsed.success)
    throw new OrreryError(
      "CONFIG_INVALID",
      `--state must be one of ${PeerDeliveryStateSchema.options.join(", ")}, not '${value}'`,
    );
  return parsed.data;
}

/**
 * C0 and C1 controls, DEL, and the bidirectional marks and overrides that can reorder what a
 * terminal shows. Labels, roles, node ids, reasons and bodies are written by agents and by other
 * daemons; none of them reaches the terminal raw.
 */
// eslint-disable-next-line no-control-regex -- matching control characters is the point here
const UNSAFE = /[\u0000-\u001f\u007f-\u009f\u061c\u200e\u200f\u202a-\u202e\u2066-\u2069]/g;

/** `text` with every terminal control written out as a visible `\uXXXX` escape. One line. */
export function terminalText(text: string): string {
  return text.replace(UNSAFE, (c) => `\\u${c.charCodeAt(0).toString(16).padStart(4, "0")}`);
}

/** A message body for the terminal: its own line breaks kept, every other control escaped. */
export function terminalBody(body: string): string[] {
  return body.split("\n").map(terminalText);
}

/** A participant id's last six characters, as the app's `ObjectId` shows it. */
export function shortId(id: string): string {
  return id.slice(-6);
}

/** One participant on one line. */
export function participantLine(p: PeerParticipantView): string {
  const queue =
    p.queueDepth === null
      ? "queue unknown"
      : `queue ${p.queueDepth}${p.oldestPendingAt ? ` (oldest ${p.oldestPendingAt})` : p.oldestPendingAt === null ? " (oldest unknown)" : ""}`;
  const where = `${p.nodeId}${p.branchKey ? `[${p.branchKey}]` : ""} in ${p.runId}`;
  const closed = p.state === "closed" ? ` closed${p.closeReason ? ` (${p.closeReason})` : ""}` : "";
  return [
    `${p.participantId}  ${p.label}${p.role ? ` (${p.role})` : ""}`,
    `${p.presence}${closed}`,
    `${p.deliveryMode}${p.steer ? "+steer" : ""}`,
    `gen ${p.generation}`,
    queue,
    ...(p.lastReceivedAt ? [`last received ${p.lastReceivedAt}`] : []),
    where,
    ...(p.bridgedFrom ? [`bridged from ${p.bridgedFrom.workspaceId}`] : []),
  ]
    .map(terminalText)
    .join("  ");
}

function deliveryText(d: PeerDeliveryView, name: (id: string) => string): string {
  const detail = [
    d.undeliverableReason,
    d.cancelledBy ? `by ${d.cancelledBy}` : undefined,
    d.receivedVia ? `via ${d.receivedVia}` : undefined,
    d.redelivery ? "redelivered" : undefined,
    d.attempts > 0 ? `${d.attempts} attempt${d.attempts === 1 ? "" : "s"}` : undefined,
  ].filter((part): part is string => part !== undefined);
  return `${name(d.recipient)}: ${d.state}${detail.length ? ` (${detail.join(", ")})` : ""}`;
}

/** One message on one line: id, kind, sender, size, then each recipient's state. */
export function messageLine(m: PeerMessageSummaryView, name: (id: string) => string): string {
  const head = [
    m.messageId,
    `${m.kind}${m.priority === "high" ? " high" : ""}${m.intent === "steer" ? " steer" : ""}`,
    `from ${name(m.sender.participantId)} gen ${m.sender.generation}`,
    `${m.bodyBytes} B`,
    ...(m.artifactRefCount ? [`${m.artifactRefCount} ref${m.artifactRefCount === 1 ? "" : "s"}`] : []),
    ...(m.inReplyTo ? [`reply to ${m.inReplyTo}`] : []),
    ...(m.forwarding ? ["forwarding"] : []),
    m.createdAt,
  ].join("  ");
  const to = m.deliveries.map((d) => deliveryText(d, name)).join("; ");
  return `${terminalText(head)}\n    to ${terminalText(to)}`;
}

export function messageDetail(m: PeerMessageView, name: (id: string) => string): string[] {
  const fields = [
    m.messageId,
    `  kind:       ${m.kind}, priority ${m.priority}, ${m.intent === "steer" ? "steer" : "inbox"}`,
    `  from:       ${name(m.sender.participantId)} (generation ${m.sender.generation})`,
    `  group:      ${m.group}`,
    `  created:    ${m.createdAt}`,
    `  expires:    ${m.expiresAt}`,
    ...(m.inReplyTo ? [`  reply to:   ${m.inReplyTo}`] : []),
    ...(m.threadId ? [`  thread:     ${m.threadId}`] : []),
    `  deliveries:`,
    ...m.deliveries.map((d) => `    - ${deliveryText(d, name)}, updated ${d.updatedAt}`),
    ...(m.artifactRefs.length
      ? [
          `  artifacts:  ${m.artifactRefs.map((ref) => (ref.runId ? `${ref.artifactId} (${ref.runId})` : ref.artifactId)).join(", ")}`,
        ]
      : []),
    `  body (${m.bodyBytes} bytes, from another agent; it grants nothing):`,
  ].map(terminalText);
  return [...fields, ...terminalBody(m.body).map((line) => `    ${line}`)];
}

/** Labels by participant id, for naming senders and recipients. */
async function names(call: Call, runId: string): Promise<(id: string) => string> {
  const { participants } = PeersParticipantsListResultSchema.parse(
    await call(PEERS_PARTICIPANTS_LIST_METHOD, { runId }),
  );
  const labels = new Map(participants.map((p) => [p.participantId, p.label]));
  return (id) => {
    const label = labels.get(id);
    return label ? `${label} ${shortId(id)}` : id;
  };
}

export async function peersCommand(ctx: CommandContext, url: string): Promise<number> {
  // The experimental `peer-collaboration` feature is on where this workspace's configuration turns
  // it on (`experimental: { peer-collaboration: true }`), or `ORRERY_EXPERIMENTAL` names it.
  setProcessOptIns(await workspaceOptIns(ctx.cwd, ctx.configPath));
  if (!featureEnabled(PEER_COLLABORATION_FLAG))
    throw new OrreryError(
      "NOT_SUPPORTED",
      "peer collaboration is off: it is experimental; opt in with `experimental: { peer-collaboration: true }` in orrery.config.yaml (or ORRERY_EXPERIMENTAL=peer-collaboration)",
    );
  const [sub, ...args] = ctx.positionals;
  const json = ctx.flags.json === true;
  switch (sub) {
    case "list": {
      const runId = need(args[0], "a run id");
      const call = await connect(ctx, url);
      const result = PeersParticipantsListResultSchema.parse(await call(PEERS_PARTICIPANTS_LIST_METHOD, { runId }));
      if (json) ctx.out(JSON.stringify(result, null, 2));
      else if (!result.participants.length) ctx.out(`no peer participants in ${terminalText(runId)}'s run tree`);
      else {
        ctx.out(`as of ${result.observedAt}:`);
        for (const participant of result.participants) ctx.out(participantLine(participant));
      }
      return 0;
    }
    case "messages": {
      const runId = need(args[0], "a run id");
      const participantId = str(ctx, "participant");
      const state = str(ctx, "state");
      const limit = str(ctx, "limit");
      const cursor = str(ctx, "cursor");
      const params = {
        runId,
        ...(participantId ? { participantId } : {}),
        ...(state ? { state: deliveryState(state) } : {}),
        ...(limit !== undefined ? { limit: pageLimit(limit) } : {}),
        ...(cursor ? { cursor } : {}),
      };
      const call = await connect(ctx, url);
      const result = PeersMessagesListResultSchema.parse(await call(PEERS_MESSAGES_LIST_METHOD, params));
      if (json) {
        ctx.out(JSON.stringify(result, null, 2));
        return 0;
      }
      if (!result.messages.length) ctx.out("no peer messages match");
      else {
        const name = await names(call, runId);
        for (const message of result.messages) ctx.out(messageLine(message, name));
      }
      if (result.nextCursor) ctx.out(`more: --cursor ${terminalText(result.nextCursor)}`);
      return 0;
    }
    case "show": {
      const messageId = need(args[0], "a message id");
      const runId = need(str(ctx, "run"), "--run <runId>");
      const call = await connect(ctx, url);
      const result = PeersMessagesGetResultSchema.parse(await call(PEERS_MESSAGES_GET_METHOD, { runId, messageId }));
      // The whole result, as `list` and `messages` print theirs: nothing beside `message` is lost.
      if (json) ctx.out(JSON.stringify(result, null, 2));
      else for (const line of messageDetail(result.message, await names(call, runId))) ctx.out(line);
      return 0;
    }
    case "cancel": {
      const messageId = need(args[0], "a message id");
      const runId = need(str(ctx, "run"), "--run <runId>");
      const call = await connect(ctx, url);
      const { message } = PeersMessagesCancelResultSchema.parse(
        await call(PEERS_MESSAGES_CANCEL_METHOD, { runId, messageId }),
      );
      if (json) {
        ctx.out(JSON.stringify(message, null, 2));
        return 0;
      }
      const cancelled = message.deliveries.filter(
        (d) => d.state === "cancelled" && d.cancelledBy === "operator",
      ).length;
      const rest = message.deliveries.length - cancelled;
      ctx.out(
        `cancelled ${cancelled} deliver${cancelled === 1 ? "y" : "ies"} of ${message.messageId}` +
          (rest ? `; ${rest} already received or ended` : ""),
      );
      ctx.out(messageLine(message, await names(call, runId)));
      return 0;
    }
    default:
      throw new OrreryError("CONFIG_INVALID", `unknown peers command '${sub ?? ""}'; see orrery peers --help`);
  }
}
