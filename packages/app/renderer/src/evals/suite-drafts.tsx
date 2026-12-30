/**
 * The suites being edited (#2476): going to look at a run and coming back finds what was typed.
 *
 * A draft belongs to one workspace, and to one file there or to the one new suite. It does not
 * belong to a grant, nor to one run of the daemon: what a person typed is theirs after a restart
 * too, and a save is still refused unless the app may write (`main/evals-binding.ts`) and the file is
 * the one that was read.
 *
 * A save is written down in its draft before it is sent (`sent`), and crossed out only by an answer
 * that settles it or by a look at the file. An answer can be lost after the file was written, so
 * without one nobody may say that nothing was saved.
 */
import { useMemo, useSyncExternalStore } from "react";
import type { ProtocolError } from "@orrery/protocol";
import { useUpdateDraft } from "../update-drafts.js";
import { mergeDraft, same, type Doc } from "./suite-model.js";

/** A case that came from a run, and what the person should know before keeping it. */
export interface ArrivedCase {
  caseId: string;
  runId: string;
  missing: readonly { name: string; message: string }[];
  notes: readonly string[];
}

/** A save that is on its way, or whose answer was lost. */
export interface SentSave {
  file: string;
  /** What was sent, which the file says if the save was made. */
  doc: Doc;
  sending: boolean;
  /** Why there is no answer. */
  lost?: ProtocolError;
}

export interface SuiteDraft {
  /** What the file said when it was read; what a new suite began as. */
  base: Doc;
  /** `null` while there is no file: a save makes one, and never replaces one. */
  revision: string | null;
  doc: Doc;
  /** The id of a new suite was typed, so it no longer follows the name. */
  idTyped?: boolean;
  arrived?: ArrivedCase;
  sent?: SentSave;
}

/** The draft once `sent` is known to be in the file: what was typed since is a change to that. */
export function savedDraft(before: SuiteDraft, sent: Doc, document: Doc, revision: string): SuiteDraft {
  return {
    base: document,
    revision,
    doc: mergeDraft(sent, before.doc, document).doc,
    ...(before.arrived === undefined ? {} : { arrived: before.arrived }),
  };
}

export const settled = ({ sent: _sent, ...draft }: SuiteDraft): SuiteDraft => draft;

export const isDirty = (draft: SuiteDraft | undefined): boolean => draft !== undefined && !same(draft.base, draft.doc);

type Change = (before: SuiteDraft | undefined) => SuiteDraft | undefined;

export interface SuiteDrafts {
  get: (key: string) => SuiteDraft | undefined;
  update: (key: string, change: Change) => void;
  /** A new suite's draft is its file's from then on. */
  move: (from: string, to: string, change: (draft: SuiteDraft) => SuiteDraft) => void;
}

/**
 * The key of one file's draft in the workspace in focus, or of the new suite's. The workspace's id
 * outlives a daemon's restart, which its `instanceId` does not.
 */
export function draftKey(file: string | undefined): string {
  const target = window.orrery.daemonConnection?.read();
  return JSON.stringify([target?.identity?.workspaceId ?? target?.epoch ?? 0, file ?? null]);
}

/* Outside React, because a restart of the daemon takes the whole screen down (`ConnectionBoundary`). */
let drafts: ReadonlyMap<string, SuiteDraft> = new Map();
const listeners = new Set<() => void>();
const subscribe = (onChange: () => void): (() => void) => {
  listeners.add(onChange);
  return () => void listeners.delete(onChange);
};
function put(next: ReadonlyMap<string, SuiteDraft>): void {
  drafts = next;
  for (const listener of [...listeners]) listener();
}

function update(key: string, change: Change): void {
  const before = drafts.get(key);
  const after = change(before);
  if (after === before) return;
  const next = new Map(drafts);
  if (after === undefined) next.delete(key);
  else next.set(key, after);
  put(next);
}

function move(from: string, to: string, change: (draft: SuiteDraft) => SuiteDraft): void {
  const draft = drafts.get(from);
  if (draft === undefined) return;
  const next = new Map(drafts).set(to, change(draft));
  next.delete(from);
  put(next);
}

const useDrafts = (): ReadonlyMap<string, SuiteDraft> => useSyncExternalStore(subscribe, () => drafts);

export function useSuiteDrafts(): SuiteDrafts {
  const held = useDrafts();
  return useMemo(() => ({ get: (key) => held.get(key), update, move }), [held]);
}

/**
 * Tells the app that there are unsaved suites, wherever the person is in it. One of a daemon that
 * gave no workspace is not kept past it, since nothing would say whose it is.
 */
export function SuiteDraftsGuard(): null {
  const unsaved = [...useDrafts()].filter(([, draft]) => isDirty(draft));
  useUpdateDraft(
    unsaved.length > 0,
    unsaved.every(([key]) => typeof (JSON.parse(key) as unknown[])[0] === "string"),
  );
  return null;
}

/** For a test: what one leaves must not reach the next. */
export const forgetSuiteDrafts = (): void => put(new Map());
