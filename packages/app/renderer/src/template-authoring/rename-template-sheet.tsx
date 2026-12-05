/**
 * Rename a prompt template (#1606). The person types the new id and asks for a review; the
 * sheet shows the daemon's answer: where the file goes, every step, template and workflow text
 * that is rewritten to the new id, what could not be checked, and the workflows whose
 * unpublished drafts name it (listed, never rewritten). Rename is offered only for that review,
 * for that id, while everything was checked.
 *
 * Renaming sends exactly the reviewed guards and token (`TemplateAdapter.renameReviewed`),
 * named by the opaque, single-use handle this sheet's own review returned, for this sheet's
 * template and new id only. Editing the id drops the review. The daemon activates the renamed
 * catalog itself, putting every file back if activation refuses it; the sheet says so when the
 * activation did not reach launches. Past runs keep the instructions they started with.
 */
import { useEffect, useRef, useState, type JSX } from "react";
import type { TemplateRenameResult } from "@orrery/protocol";
import { useAnnounce } from "../a11y/announce-context.js";
import { useTransientLayer } from "../layers-context.js";
import { Button, ConfigField, Text, textClass } from "../ui/index.js";
import type { TemplateStudio } from "./context.js";
import { templateUseLabel } from "./delete-template-sheet.js";
import { templateIdProblem } from "./new-template-sheet.js";

export interface RenameTemplateSheetProps {
  studio: TemplateStudio;
  template: { key: string; id: string };
  /** Renamed: the new id, for the list to select. */
  onRenamed: (id: string) => void;
  onClose: () => void;
}

/** What the rename rewrites, in words. */
export function templateRenameUpdateLabel(update: string): string {
  if (update.startsWith("text:")) {
    const rest = update.slice("text:".length);
    const at = rest.indexOf(":");
    return at > 0 ? `An include in the text of step ${rest.slice(at + 1)} of ${rest.slice(0, at)}` : rest;
  }
  return templateUseLabel(update);
}

/** What holds the rename back, in words; empty when it may go ahead. */
export function templateRenameBlockers(review: TemplateRenameResult): string[] {
  return review.unchecked.map((entry) => `${entry} could not be read, so it cannot be checked for uses.`);
}

type Review =
  | { phase: "idle" }
  | { phase: "loading" }
  | { phase: "error"; message: string }
  /** `handle` is this sheet's own review in the adapter, single use; undefined once spent. */
  | { phase: "ready"; newId: string; review: TemplateRenameResult; handle: string | undefined };

export function RenameTemplateSheet({ studio, template, onRenamed, onClose }: RenameTemplateSheetProps): JSX.Element {
  const announce = useAnnounce();
  const [newId, setNewId] = useState(template.id);
  const [review, setReview] = useState<Review>({ phase: "idle" });
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | undefined>(undefined);
  /** Renamed, but the activation did not reach launches: what to say before closing. */
  const [unapplied, setUnapplied] = useState<string | undefined>(undefined);
  const live = useRef(true);
  const input = useRef<HTMLInputElement>(null);
  /** The id the latest review was asked for: an answer for any other is dropped. */
  const asked = useRef<string | undefined>(undefined);

  useTransientLayer(true, {
    name: "rename-template",
    close: () => {
      if (!busy) onClose();
    },
    hasUnsentDraft: () => false,
  });
  useEffect(() => {
    live.current = true;
    const previous = document.activeElement;
    input.current?.focus();
    input.current?.select();
    return () => {
      live.current = false;
      if (previous instanceof HTMLElement && previous.isConnected) previous.focus();
    };
  }, []);

  const state = studio.controller.getSnapshot();
  const taken = new Set(state.base.assets.filter((asset) => asset.key !== template.key).map((asset) => asset.id));
  const idProblem = newId === template.id ? "Type the new id." : templateIdProblem(newId, taken);
  // One source is changed at a time: an open draft would be stranded by a catalog it was not read against.
  const held =
    state.edits.length > 0
      ? "Save or discard the open draft first."
      : (state.blocked ?? state.base.writeReason ?? (state.busy ? "An authoring operation is pending." : undefined));

  const load = async () => {
    if (idProblem !== undefined) return;
    const id = newId;
    asked.current = id;
    setReview({ phase: "loading" });
    setError(undefined);
    try {
      const { review: result, handle } = await studio.adapter.reviewRename(template.key, id);
      if (live.current && asked.current === id) setReview({ phase: "ready", newId: id, review: result, handle });
    } catch (failure) {
      if (live.current && asked.current === id)
        setReview({ phase: "error", message: failure instanceof Error ? failure.message : String(failure) });
    }
  };

  const ready = review.phase === "ready" && review.newId === newId ? review : undefined;
  const blocks = ready ? templateRenameBlockers(ready.review) : [];

  const rename = async () => {
    const handle = ready?.handle;
    if (!ready || handle === undefined || blocks.length || held !== undefined || busy) return;
    setBusy(true);
    setError(undefined);
    setReview({ ...ready, handle: undefined });
    let outcome: string | undefined;
    try {
      const { apply } = await studio.adapter.renameReviewed(handle, template.key, ready.newId);
      if (apply && apply.outcome !== "applied" && apply.outcome !== "unchanged")
        outcome =
          apply.outcome === "restart-required"
            ? "It applies to launches once the daemon restarts."
            : `It was not applied (${apply.outcome}). Use Apply all saved templates.`;
    } catch (failure) {
      if (!live.current) return;
      setBusy(false);
      setError(failure instanceof Error ? failure.message : String(failure));
      return;
    }
    announce(`Renamed ${template.id} to ${ready.newId}.`);
    await studio.refresh();
    if (!live.current) return;
    setBusy(false);
    if (outcome === undefined) onRenamed(ready.newId);
    else setUnapplied(outcome);
  };

  const moved = ready !== undefined && ready.review.newPath !== ready.review.path;
  return (
    <div className="orrery-dialog-layer">
      <form
        className="orrery-dialog orrery-wfmanage"
        role="dialog"
        aria-modal="true"
        aria-labelledby="rename-template-title"
        onSubmit={(event) => {
          event.preventDefault();
          if (ready) void rename();
          else void load();
        }}
      >
        <h2 id="rename-template-title" className={`orrery-dialog__title ${textClass("title")}`}>
          {`Rename ${template.id}`}
        </h2>
        {unapplied !== undefined ? (
          <>
            <Text style="body" as="p" role="status">
              {`Renamed ${template.id} to ${newId}. ${unapplied}`}
            </Text>
            <div className="orrery-dialog__actions">
              <Button tone="primary" onClick={() => onRenamed(newId)}>
                Close
              </Button>
            </div>
          </>
        ) : (
          <>
            <ConfigField
              label="New id"
              path="id"
              help="Every step and template that uses it is updated to the new id."
              {...(newId !== template.id && idProblem ? { error: idProblem } : {})}
            >
              {(control) => (
                <input
                  {...control}
                  ref={input}
                  className={`orrery-input ${textClass("mono-id")}`}
                  value={newId}
                  disabled={busy}
                  spellCheck={false}
                  onChange={(event) => {
                    setNewId(event.target.value);
                    // A review is for the id it was asked for; a new id needs its own.
                    asked.current = undefined;
                    setReview({ phase: "idle" });
                    setError(undefined);
                  }}
                />
              )}
            </ConfigField>
            {review.phase === "loading" && <Text style="caption">Reviewing…</Text>}
            {review.phase === "error" && (
              <Text style="caption" as="p" role="alert">
                {review.message}
              </Text>
            )}
            {ready && (
              <div className="orrery-wfmanage__review">
                <Text style="body" as="p">
                  {moved
                    ? `Saves it as ${ready.review.newPath} instead of ${ready.review.path}, then applies the template catalog. Past runs keep the instructions they started with.`
                    : `Keeps it in ${ready.review.path} with the new id, then applies the template catalog. Past runs keep the instructions they started with.`}
                </Text>
                {ready.review.updates.length > 0 ? (
                  <>
                    <Text style="caption" as="p">
                      {`Also updated to ${ready.newId}; each workflow changed is published at its next version:`}
                    </Text>
                    <ul className="orrery-wfmanage__list">
                      {ready.review.updates.map((update) => (
                        <li key={update}>{templateRenameUpdateLabel(update)}</li>
                      ))}
                    </ul>
                  </>
                ) : (
                  blocks.length === 0 && (
                    <Text style="caption" as="p">
                      Nothing else uses it.
                    </Text>
                  )
                )}
                {ready.review.drafts.length > 0 && (
                  <>
                    <Text style="caption" as="p">
                      These unpublished workflow drafts are not updated. Change them to the new id before you publish:
                    </Text>
                    <ul className="orrery-wfmanage__list">
                      {ready.review.drafts.map((draft) => (
                        <li key={draft}>{draft}</li>
                      ))}
                    </ul>
                  </>
                )}
                {blocks.length > 0 && (
                  <div role="alert">
                    <Text style="caption" as="p">
                      It cannot be renamed yet:
                    </Text>
                    <ul className="orrery-wfmanage__list">
                      {blocks.map((block) => (
                        <li key={block}>{block}</li>
                      ))}
                    </ul>
                  </div>
                )}
              </div>
            )}
            {held !== undefined && (
              <Text style="caption" as="p">
                {held}
              </Text>
            )}
            {error !== undefined && (
              <Text style="caption" as="p" role="alert">
                {`${error} Choose Review again.`}
              </Text>
            )}
            <div className="orrery-dialog__actions">
              <Button onClick={onClose} disabled={busy} disabledReason="Renaming the template">
                Cancel
              </Button>
              <Button
                {...(ready ? { onClick: () => void load() } : { type: "submit" as const })}
                disabled={busy || idProblem !== undefined || review.phase === "loading"}
                disabledReason={busy ? "Renaming the template" : (idProblem ?? "Reviewing")}
              >
                {ready || review.phase === "error" ? "Review again" : "Review"}
              </Button>
              {ready && (
                <Button
                  type="submit"
                  tone="primary"
                  disabled={busy || ready.handle === undefined || blocks.length > 0 || held !== undefined}
                  disabledReason={
                    busy
                      ? "Renaming the template"
                      : blocks.length
                        ? "Resolve what holds it back first"
                        : (held ?? "Choose Review again")
                  }
                >
                  {busy ? "Renaming…" : "Rename template"}
                </Button>
              )}
            </div>
          </>
        )}
      </form>
    </div>
  );
}
