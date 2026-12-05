/**
 * What Orrery sees of the files Claude's edit tools change, on a Claude Agent SDK session that keeps
 * Claude Code's file checkpoints (#1139).
 *
 * Claude Code can wind a session's files back to a message, but it says only which files it
 * would put back, not whether they still hold what its edits left. So Orrery reads each file
 * itself: before an edit call runs (`before`, from a `PreToolUse` hook beside Orrery's deciding
 * one, which Claude Code calls together; a call that is then refused leaves the file as the
 * digest says) and once it has run (`after`, from `PostToolUse` or `PostToolUseFailure`). Both
 * wait for the session's listeners, which record them, so the record exists before the edit
 * runs and before Claude sees its result. A restore then compares a file with the last digest
 * seen for it, and leaves alone any file somebody changed since.
 */
import { createHash } from "node:crypto";
import { lstat, readFile } from "node:fs/promises";
import { isAbsolute, resolve } from "node:path";
import type { HookCallbackMatcher, HookEvent, HookInput } from "@anthropic-ai/claude-agent-sdk";
import type { Logger } from "@orrery/core";
import type { FileEditObservation } from "../session.js";

/** Claude Code's tools whose changes its file checkpoints hold, and the input naming the file. */
const EDIT_TOOLS: Readonly<Record<string, "file_path" | "notebook_path">> = {
  Edit: "file_path",
  MultiEdit: "file_path",
  Write: "file_path",
  NotebookEdit: "notebook_path",
};
const MATCHER = Object.keys(EDIT_TOOLS).join("|");

/**
 * A file's content as one string: `sha256:<hex>` of a regular file's bytes, `absent`, `other`
 * (a link, a directory or anything not a regular file: never followed) or `unreadable`.
 */
export async function fileDigest(path: string): Promise<string> {
  try {
    const info = await lstat(path);
    if (!info.isFile()) return "other";
    return `sha256:${createHash("sha256")
      .update(await readFile(path))
      .digest("hex")}`;
  } catch (error) {
    return (error as NodeJS.ErrnoException)?.code === "ENOENT" ? "absent" : "unreadable";
  }
}

/** The file an edit tool call names, absolute against `cwd`; undefined for any other call. */
export function editedFile(toolName: string, toolInput: unknown, cwd: string): string | undefined {
  const key = EDIT_TOOLS[toolName];
  const value = key ? (toolInput as Record<string, unknown> | null | undefined)?.[key] : undefined;
  if (typeof value !== "string" || value.length === 0) return undefined;
  return isAbsolute(value) ? value : resolve(cwd, value);
}

/** The observing hooks, and where their observations go. */
export interface FileEditObserver {
  hooks: Partial<Record<HookEvent, HookCallbackMatcher[]>>;
  observe(listener: (o: FileEditObservation) => Promise<void> | void): () => void;
}

export function fileEditObserver(options: { cwd: string; logger: Logger }): FileEditObserver {
  const listeners = new Set<(o: FileEditObservation) => Promise<void> | void>();
  const tell = async (o: FileEditObservation) => {
    // A listener that fails leaves the file unrecorded, which a restore reads as unknown.
    await Promise.all(
      [...listeners].map(async (l) => {
        try {
          await l(o);
        } catch (error) {
          options.logger.warn("a file edit observer failed", {
            error: error instanceof Error ? error.name : "unknown",
          });
        }
      }),
    );
  };
  const at =
    (phase: FileEditObservation["phase"]) =>
    async (input: HookInput, toolUseId: string | undefined): Promise<Record<string, never>> => {
      const call = input as { tool_name?: unknown; tool_input?: unknown; tool_use_id?: unknown };
      const id = toolUseId ?? (typeof call.tool_use_id === "string" ? call.tool_use_id : undefined);
      const path =
        typeof call.tool_name === "string" ? editedFile(call.tool_name, call.tool_input, options.cwd) : undefined;
      if (id && path) await tell({ toolUseId: id, phase, path, digest: await fileDigest(path) });
      // Observe only: never a decision.
      return {};
    };
  const before = at("before");
  const after = at("after");
  return {
    hooks: {
      PreToolUse: [{ matcher: MATCHER, hooks: [before] }],
      PostToolUse: [{ matcher: MATCHER, hooks: [after] }],
      PostToolUseFailure: [{ matcher: MATCHER, hooks: [after] }],
    },
    observe(listener) {
      listeners.add(listener);
      return () => void listeners.delete(listener);
    },
  };
}
