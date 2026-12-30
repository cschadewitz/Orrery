/**
 * The suites being edited (#2476), held above the surface switch as the configuration's drafts are
 * (`config/config-context.tsx`): going to look at a run and coming back finds what was typed.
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
import { createContext, useCallback, useContext, useMemo, useState, type JSX, type ReactNode } from "react";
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

const DraftsContext = createContext<SuiteDrafts | null>(null);

export function SuiteDraftsProvider({ children }: { children: ReactNode }): JSX.Element {
  const [drafts, setDrafts] = useState<ReadonlyMap<string, SuiteDraft>>(new Map());
  useUpdateDraft([...drafts.values()].some(isDirty));
  const update = useCallback((key: string, change: Change) => {
    setDrafts((held) => {
      const before = held.get(key);
      const after = change(before);
      if (after === before) return held;
      const next = new Map(held);
      if (after === undefined) next.delete(key);
      else next.set(key, after);
      return next;
    });
  }, []);
  const move = useCallback((from: string, to: string, change: (draft: SuiteDraft) => SuiteDraft) => {
    setDrafts((held) => {
      const draft = held.get(from);
      if (draft === undefined) return held;
      const next = new Map(held).set(to, change(draft));
      next.delete(from);
      return next;
    });
  }, []);
  const value = useMemo<SuiteDrafts>(() => ({ get: (key) => drafts.get(key), update, move }), [drafts, update, move]);
  return <DraftsContext.Provider value={value}>{children}</DraftsContext.Provider>;
}

export function useSuiteDrafts(): SuiteDrafts {
  const drafts = useContext(DraftsContext);
  if (drafts === null) throw new Error("useSuiteDrafts needs a <SuiteDraftsProvider> above it");
  return drafts;
}
