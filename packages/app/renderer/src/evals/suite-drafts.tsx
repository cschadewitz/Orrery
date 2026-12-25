/**
 * The suites being edited (#2476), held above the surface switch as the configuration's drafts are
 * (`config/config-context.tsx`): going to look at a run and coming back finds what was typed.
 *
 * A draft belongs to one daemon, by the identity it gave for itself, and to one file there or to the
 * one new suite. It does not belong to a grant: what a person typed is theirs, and a save is still
 * refused unless the app may write (`main/evals-binding.ts`) and the file is the one that was read.
 */
import { createContext, useCallback, useContext, useMemo, useState, type JSX, type ReactNode } from "react";
import { useUpdateDraft } from "../update-drafts.js";
import { same, type Doc } from "./suite-model.js";

/** A case that came from a run, and what the person should know before keeping it. */
export interface ArrivedCase {
  caseId: string;
  runId: string;
  missing: readonly { name: string; message: string }[];
  notes: readonly string[];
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
}

export const isDirty = (draft: SuiteDraft | undefined): boolean => draft !== undefined && !same(draft.base, draft.doc);

type Change = (before: SuiteDraft | undefined) => SuiteDraft | undefined;

export interface SuiteDrafts {
  get: (key: string) => SuiteDraft | undefined;
  update: (key: string, change: Change) => void;
}

/** The key of one file's draft on the daemon in focus, or of the new suite's. */
export function draftKey(file: string | undefined): string {
  const target = window.orrery.daemonConnection?.read();
  return JSON.stringify([
    target?.epoch ?? 0,
    target?.identity?.workspaceId ?? null,
    target?.identity?.instanceId ?? null,
    file ?? null,
  ]);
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
  const value = useMemo<SuiteDrafts>(() => ({ get: (key) => drafts.get(key), update }), [drafts, update]);
  return <DraftsContext.Provider value={value}>{children}</DraftsContext.Provider>;
}

export function useSuiteDrafts(): SuiteDrafts {
  const drafts = useContext(DraftsContext);
  if (drafts === null) throw new Error("useSuiteDrafts needs a <SuiteDraftsProvider> above it");
  return drafts;
}
