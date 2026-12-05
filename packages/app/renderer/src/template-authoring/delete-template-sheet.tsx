/**
 * Delete a prompt template (#1378). The sheet shows the daemon's review first: the file it
 * deletes and every step and template that uses it, and what could not be checked for uses.
 * Delete is offered only while nothing uses it and everything was checked; the daemon refuses
 * a delete that would leave a use dangling, and nothing rewrites those uses for the person.
 *
 * Deleting sends exactly the reviewed guards (`TemplateAdapter.deleteReviewed`): the target,
 * the catalog and source revisions and the generation the review read, named by the opaque,
 * single-use handle this sheet's own review returned, and for this sheet's template only. Like a save, a delete
 * reaches launches once the catalog is applied, so the sheet applies the catalog the delete
 * acknowledged in the same press, and says so when it could not. Past runs keep the
 * instructions they captured when they were admitted.
 */
import { useEffect, useRef, useState, type JSX } from "react";
import type { TemplateDeleteResult } from "@orrery/protocol";
import { useAnnounce } from "../a11y/announce-context.js";
import { useTransientLayer } from "../layers-context.js";
import { Button, Text, textClass } from "../ui/index.js";
import type { TemplateStudio } from "./context.js";

export interface DeleteTemplateSheetProps {
  studio: TemplateStudio;
  template: { key: string; id: string };
  /** Deleted (applied or not): the list goes back to its first template. */
  onDeleted: () => void;
  onClose: () => void;
}

/** A use as the daemon names it, in words. */
export function templateUseLabel(use: string): string {
  if (use.startsWith("template:")) return `The template ${use.slice("template:".length)}`;
  const at = use.indexOf(":");
  return at > 0 ? `Step ${use.slice(at + 1)} of ${use.slice(0, at)}` : use;
}

/** What holds the delete back, in words; empty when it may go ahead. */
export function templateDeleteBlockers(review: TemplateDeleteResult): string[] {
  return [
    ...review.usedBy.map((use) => `${templateUseLabel(use)} uses it. Point it at another template first.`),
    ...review.unchecked.map((entry) => `${entry} could not be read, so it cannot be checked for uses.`),
  ];
}

type Review =
  | { phase: "loading" }
  | { phase: "error"; message: string }
  /** `handle` is this sheet's own review in the adapter, single use; undefined once spent. */
  | { phase: "ready"; review: TemplateDeleteResult; handle: string | undefined };

export function DeleteTemplateSheet({ studio, template, onDeleted, onClose }: DeleteTemplateSheetProps): JSX.Element {
  const announce = useAnnounce();
  const [review, setReview] = useState<Review>({ phase: "loading" });
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | undefined>(undefined);
  /** Deleted, but the catalog could not be applied: what to say before closing. */
  const [unapplied, setUnapplied] = useState<string | undefined>(undefined);
  const live = useRef(true);
  const heading = useRef<HTMLHeadingElement>(null);

  useTransientLayer(true, {
    name: "delete-template",
    close: () => {
      if (!busy) onClose();
    },
    hasUnsentDraft: () => false,
  });
  useEffect(() => {
    live.current = true;
    const previous = document.activeElement;
    heading.current?.focus();
    return () => {
      live.current = false;
      if (previous instanceof HTMLElement && previous.isConnected) previous.focus();
    };
  }, []);

  const load = async () => {
    setReview({ phase: "loading" });
    setError(undefined);
    try {
      const { review: result, handle } = await studio.adapter.reviewDelete(template.key);
      if (live.current) setReview({ phase: "ready", review: result, handle });
    } catch (failure) {
      if (live.current)
        setReview({ phase: "error", message: failure instanceof Error ? failure.message : String(failure) });
    }
  };
  const opened = useRef(false);
  useEffect(() => {
    if (opened.current) return;
    opened.current = true;
    void load();
  });

  const ready = review.phase === "ready" ? review : undefined;
  const blocks = ready ? templateDeleteBlockers(ready.review) : [];
  // One source is saved at a time: an open draft would be stranded by a catalog it was not read against.
  const state = studio.controller.getSnapshot();
  const held =
    state.edits.length > 0
      ? "Save or discard the open draft first."
      : (state.blocked ?? state.base.writeReason ?? (state.busy ? "An authoring operation is pending." : undefined));

  const remove = async () => {
    const handle = ready?.handle;
    if (!ready || handle === undefined || blocks.length || held !== undefined || busy) return;
    setBusy(true);
    setError(undefined);
    setReview({ ...ready, handle: undefined });
    let receipt;
    try {
      receipt = await studio.adapter.deleteReviewed(handle, template.key);
    } catch (failure) {
      if (!live.current) return;
      setBusy(false);
      setError(failure instanceof Error ? failure.message : String(failure));
      return;
    }
    announce(`Deleted ${template.id}.`);
    let outcome: string | undefined;
    try {
      await studio.adapter.reviewPublication(receipt);
      const applied = await studio.adapter.applyPublication();
      if (applied.outcome !== "applied" && applied.outcome !== "unchanged")
        outcome =
          applied.outcome === "restart-required"
            ? "It applies to launches once the daemon restarts."
            : `It was not applied (${applied.outcome}). Use Apply all saved templates.`;
    } catch (failure) {
      outcome = `It was not applied: ${failure instanceof Error ? failure.message : String(failure)} Use Apply all saved templates.`;
    }
    await studio.refresh();
    if (!live.current) return;
    setBusy(false);
    if (outcome === undefined) onDeleted();
    else setUnapplied(outcome);
  };

  return (
    <div className="orrery-dialog-layer">
      <form
        className="orrery-dialog orrery-wfmanage"
        role="dialog"
        aria-modal="true"
        aria-labelledby="delete-template-title"
        onSubmit={(event) => {
          event.preventDefault();
          void remove();
        }}
      >
        <h2
          id="delete-template-title"
          ref={heading}
          tabIndex={-1}
          className={`orrery-dialog__title ${textClass("title")}`}
        >
          {`Delete ${template.id}`}
        </h2>
        {unapplied !== undefined ? (
          <>
            <Text style="body" as="p" role="status">
              {`Deleted ${template.id}. ${unapplied}`}
            </Text>
            <div className="orrery-dialog__actions">
              <Button tone="primary" onClick={onDeleted}>
                Close
              </Button>
            </div>
          </>
        ) : (
          <>
            {review.phase === "loading" && <Text style="caption">Reviewing…</Text>}
            {review.phase === "error" && (
              <Text style="caption" as="p" role="alert">
                {review.message}
              </Text>
            )}
            {ready && (
              <div className="orrery-wfmanage__review">
                <Text style="body" as="p">
                  {`Deletes ${ready.review.path}, then applies the template catalog, so future launches no longer have it. Past runs keep the instructions they started with.`}
                </Text>
                {blocks.length > 0 && (
                  <div role="alert">
                    <Text style="caption" as="p">
                      It cannot be deleted yet:
                    </Text>
                    <ul className="orrery-wfmanage__list">
                      {blocks.map((block) => (
                        <li key={block}>{block}</li>
                      ))}
                    </ul>
                  </div>
                )}
                {held !== undefined && (
                  <Text style="caption" as="p">
                    {held}
                  </Text>
                )}
              </div>
            )}
            {error !== undefined && (
              <Text style="caption" as="p" role="alert">
                {`${error} Choose Review again.`}
              </Text>
            )}
            <div className="orrery-dialog__actions">
              <Button onClick={onClose} disabled={busy} disabledReason="Deleting the template">
                Cancel
              </Button>
              {(review.phase === "error" || ready) && (
                <Button onClick={() => void load()} disabled={busy} disabledReason="Deleting the template">
                  Review again
                </Button>
              )}
              {ready && (
                <Button
                  type="submit"
                  tone="danger"
                  disabled={busy || ready.handle === undefined || blocks.length > 0 || held !== undefined}
                  disabledReason={
                    busy
                      ? "Deleting the template"
                      : blocks.length
                        ? "Resolve what holds it back first"
                        : (held ?? "Choose Review again")
                  }
                >
                  {busy ? "Deleting…" : "Delete template"}
                </Button>
              )}
            </div>
          </>
        )}
      </form>
    </div>
  );
}
