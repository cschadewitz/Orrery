/**
 * Takes the pictures and recordings out of an agent's update (#2536), so that what is logged says
 * one was there and never holds its encoded bytes. One place for every route: each session turns
 * what its agent sent into an ACP update, and this reads that update.
 *
 * What counts is a block that says it holds encoded bytes, in the shapes agents send:
 * - ACP and MCP: `{ type: "image" | "audio", data, mimeType }`, and an embedded resource's `blob`;
 * - Claude's messages: `{ type: "base64", media_type, data }`;
 * - Codex: a `data:image/…;base64,…` or `data:audio/…` URL as a whole value.
 *
 * Each is replaced by a short note whatever its type, and handed on when it is a picture or audio.
 * Encoded bytes inside other text (a command that printed them) are text and stay as they are.
 * Nothing is fetched or read: a link to a picture, or a path, stays what the agent wrote.
 */
import type * as acp from "@agentclientprotocol/sdk";
import type { AgentMediaOmitted } from "@orrery/core";

/** One picture or recording as the agent sent it: nothing about it has been checked. */
export interface AgentMediaItem {
  /** Said to be base64. */
  readonly data: string;
  /** The type the agent declared; `image/*` where its route sends none. */
  readonly mediaType: string;
  /** The last part of the name the agent gave it, without folders. */
  readonly name?: string;
}

/**
 * One picture or recording that is somewhere else, for a session whose agent ran on another daemon
 * (#2543). `fetch` is called when its turn comes to be kept, so that one is held at a time; it answers
 * the bytes or why there are none, within a bound of its own.
 */
export interface RemoteMediaItem extends Omit<AgentMediaItem, "data"> {
  fetch(): Promise<Uint8Array | AgentMediaOmitted>;
}

type Take = (item: AgentMediaItem) => void;

const NAME_MAX_CHARS = 200;

/** The file name at the end of a URI or path; undefined when it has none. */
export function mediaFileName(uri: unknown): string | undefined {
  if (typeof uri !== "string" || uri.startsWith("data:")) return undefined;
  const path = uri
    .slice(0, 4096)
    .split(/[?#]/)[0]!
    .replace(/^[a-z][a-z0-9+.-]*:\/\/[^/]*/i, "");
  let last = path.split(/[\\/]/).pop()!;
  try {
    last = decodeURIComponent(last).split(/[\\/]/).pop()!;
  } catch {
    // Not percent-encoded: a plain path.
  }
  const name = last.replace(/\p{C}/gu, "").trim().slice(0, NAME_MAX_CHARS);
  return name === "" || name === "." || name === ".." ? undefined : name;
}

/** The note left in place of the bytes. */
function note(mediaType: string): string {
  return /^image\//i.test(mediaType) ? "[image]" : /^audio\//i.test(mediaType) ? "[audio]" : "[file]";
}

function replaced(item: AgentMediaItem, take: Take | undefined): string {
  const said = note(item.mediaType);
  if (said !== "[file]") take?.(item);
  return said;
}

/** `data:image/png;base64,…` as a whole value; undefined for any other string. */
function dataUrl(value: string): AgentMediaItem | undefined {
  if (!/^data:/i.test(value)) return undefined;
  const head = /^data:((?:image|audio)\/[a-z0-9.+-]+)(?:;[a-z0-9=.+-]+)*;base64,/i.exec(value.slice(0, 256));
  return head ? { data: value.slice(head[0].length), mediaType: head[1]! } : undefined;
}

/** The field of `block` that holds encoded bytes, and what the block says of them. */
function encoded(block: Record<string, unknown>): { field: string; item: AgentMediaItem } | undefined {
  const { type, data, blob, mimeType, media_type: sourceType, uri } = block;
  const name = mediaFileName(uri);
  const named = name === undefined ? {} : { name };
  if ((type === "image" || type === "audio") && typeof data === "string" && typeof mimeType === "string") {
    // The block's own kind decides what it is; a type that contradicts it is only what was declared.
    const mediaType = note(mimeType) === `[${type}]` ? mimeType : `${type}/*`;
    return { field: "data", item: { data, mediaType, ...named } };
  }
  if (type === "base64" && typeof data === "string" && typeof sourceType === "string")
    return { field: "data", item: { data, mediaType: sourceType } };
  if (typeof blob === "string" && typeof uri === "string")
    return { field: "blob", item: { data: blob, mediaType: typeof mimeType === "string" ? mimeType : "", ...named } };
  return undefined;
}

/** `value` with each encoded block's bytes replaced by a note; `value` itself when there are none. */
function withoutMedia(value: unknown, take?: Take, parents: Set<object> = new Set()): unknown {
  if (typeof value === "string") {
    const item = dataUrl(value);
    return item ? replaced(item, take) : value;
  }
  if (typeof value !== "object" || value === null || parents.has(value)) return value;
  parents.add(value);
  try {
    if (Array.isArray(value)) {
      const items = value.map((item) => withoutMedia(item, take, parents));
      return items.some((item, i) => item !== value[i]) ? items : value;
    }
    const block = value as Record<string, unknown>;
    const found = encoded(block);
    let changed = found !== undefined;
    const fields = Object.entries(block).map(([key, field]): [string, unknown] => {
      const next = key === found?.field ? replaced(found.item, take) : withoutMedia(field, take, parents);
      changed ||= next !== field;
      return [key, next];
    });
    return changed ? Object.fromEntries(fields) : value;
  } finally {
    parents.delete(value);
  }
}

/** As `withoutMedia`; a value nested too deeply to walk is dropped, as JSON could not encode it either. */
function strip(value: unknown, take?: Take): unknown {
  try {
    return withoutMedia(value, take);
  } catch (error) {
    if (error instanceof RangeError) return undefined;
    throw error;
  }
}

/**
 * `update` as it may be summarized for the log, and the pictures and recordings that were in it, in
 * order, each once: an agent often sends one both as a tool's raw output and as content. Only what
 * the agent returned is handed on (its messages, thoughts and tool results). What a tool was called
 * with, or a person's message played back, has its bytes replaced all the same.
 */
export function takeUpdateMedia(update: acp.SessionUpdate): { update: acp.SessionUpdate; media: AgentMediaItem[] } {
  const found = new Map<string, AgentMediaItem>();
  const take: Take = (item) => {
    const known = found.get(item.data);
    if (!known || (known.name === undefined && item.name !== undefined)) found.set(item.data, item);
  };
  switch (update.sessionUpdate) {
    case "agent_message_chunk":
    case "agent_thought_chunk":
      // A text chunk is text whatever it says; any other is logged by its kind alone.
      if (update.content.type !== "text") strip(update.content, take);
      return { update, media: [...found.values()] };
    case "tool_call":
    case "tool_call_update": {
      const { rawInput, rawOutput, content } = update;
      const stripped = {
        ...update,
        ...(rawInput === undefined ? {} : { rawInput: strip(rawInput) }),
        ...(rawOutput === undefined ? {} : { rawOutput: strip(rawOutput, take) }),
        ...(content ? { content: strip(content, take) as acp.ToolCallContent[] } : {}),
      };
      return { update: stripped, media: [...found.values()] };
    }
    default:
      return { update, media: [] };
  }
}
