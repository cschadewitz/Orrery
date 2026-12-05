/**
 * "Save as prompt template…" on an agent step (#1379): the dialog that names the template the step's
 * inline prompt becomes. It shows where the file will be saved and that saving also applies the
 * saved prompt templates, then runs `saveAsTemplate` and hands the id back so the inspector
 * switches the step to it, dropping the prompt in the same operation (one undo restores it). The
 * switch is reported only when the draft accepted it.
 *
 * Offered only where the template studio can create one here: the daemon serves
 * `templates.create`, a configured templates path covers the folder, and no other template
 * source is unsaved. Otherwise the button says why.
 */
import { useEffect, useRef, useState, type JSX } from "react";
import { useAnnounce } from "../../a11y/announce-context.js";
import { useTransientLayer } from "../../layers-context.js";
import { Button, ConfigField, Text, textClass } from "../../ui/index.js";
import { useTemplateStudio } from "../../template-authoring/context.js";
import { deriveTemplateId, templateIdProblem } from "../../template-authoring/new-template-sheet.js";
import { saveAsTemplate } from "../../template-authoring/save-as-template.js";

/** Why Save as template is unavailable now, or undefined when it can run. */
export function useSaveAsTemplateReason(): string | undefined | null {
  const { studio } = useTemplateStudio();
  if (!studio || !studio.controller.ports.create) return null;
  const state = studio.controller.getSnapshot();
  const target = state.base.createTarget;
  if (target === undefined) return state.base.createRefused ?? null;
  if (!target.covered)
    return `No configured templates path covers ${target.folder}/. Add one from the Prompts tab's New prompt template first.`;
  if (!window.orrery.connection.read().methods?.includes("templates.publish"))
    return "This daemon cannot apply prompt templates from the app.";
  return (
    state.blocked ??
    state.base.writeReason ??
    (state.edits.length > 0
      ? "A prompt template has unsaved changes on the Prompts tab. Save or discard them first."
      : undefined)
  );
}

export function SaveAsTemplateDialog({
  stepName,
  prompt,
  onSaved,
  onClose,
}: {
  stepName: string;
  prompt: string;
  /** Switches the step; `true` only when the draft accepted it, otherwise why not. */
  onSaved: (templateId: string) => Promise<true | string>;
  onClose: () => void;
}): JSX.Element | null {
  const { studio } = useTemplateStudio();
  const announce = useAnnounce();
  const [name, setName] = useState(stepName);
  const [id, setId] = useState(deriveTemplateId(stepName));
  const [idEdited, setIdEdited] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | undefined>(undefined);
  const input = useRef<HTMLInputElement>(null);
  const live = useRef(true);
  useTransientLayer(true, {
    name: "save-as-template",
    close: () => {
      if (!busy) onClose();
    },
    hasUnsentDraft: () => false,
  });
  useEffect(() => {
    live.current = true;
    const previous = document.activeElement;
    input.current?.focus();
    return () => {
      live.current = false;
      if (previous instanceof HTMLElement && previous.isConnected) previous.focus();
    };
  }, []);
  if (!studio) return null;
  const state = studio.controller.getSnapshot();
  const taken = new Set(state.base.assets.map((asset) => asset.id));
  const idProblem = templateIdProblem(id, taken);
  const nameProblem = name.trim() === "" ? "Give the template a name." : undefined;
  const folder = state.base.createTarget?.folder ?? "templates";
  const path = `${folder === "." ? "" : `${folder}/`}${id || "<id>"}.md`;

  const save = async () => {
    if (busy || idProblem !== undefined || nameProblem !== undefined) return;
    setBusy(true);
    setError(undefined);
    const outcome = await saveAsTemplate(studio, id, name.trim(), prompt, () => onSaved(id));
    // A switch is announced only once the draft accepted it. If the dialog is gone by now (the
    // editor moved on), the outcome is still announced, since nothing else would show it.
    if (outcome.ok) announce(`Saved the prompt as ${id}; the step now uses it.`);
    else if (!live.current) announce(outcome.message);
    if (!live.current) return;
    setBusy(false);
    if (!outcome.ok) setError(outcome.message);
  };

  return (
    <div className="orrery-dialog-layer">
      <form
        className="orrery-dialog orrery-newwf"
        role="dialog"
        aria-modal="true"
        aria-labelledby="save-as-template-title"
        onSubmit={(event) => {
          event.preventDefault();
          void save();
        }}
      >
        <h2 id="save-as-template-title" className={`orrery-dialog__title ${textClass("title")}`}>
          Save as prompt template
        </h2>
        <ConfigField label="Name" path="name" {...(nameProblem ? { error: nameProblem } : {})}>
          {(control) => (
            <input
              {...control}
              ref={input}
              className={`orrery-input ${textClass("body")}`}
              value={name}
              disabled={busy}
              onChange={(event) => {
                setName(event.target.value);
                if (!idEdited) setId(deriveTemplateId(event.target.value));
              }}
            />
          )}
        </ConfigField>
        <ConfigField label="Id" path="id" {...(idProblem ? { error: idProblem } : {})}>
          {(control) => (
            <input
              {...control}
              className={`orrery-input ${textClass("mono-id")}`}
              value={id}
              disabled={busy}
              spellCheck={false}
              onChange={(event) => {
                setIdEdited(true);
                setId(event.target.value);
              }}
            />
          )}
        </ConfigField>
        <Text style="caption" as="p">
          Saved as <span className={textClass("mono-id")}>{path}</span> with this step&rsquo;s prompt as its body.
          Saving also applies the saved prompt templates, so this step and later runs can use it; the step then names
          the template instead of its inline prompt.
        </Text>
        {error !== undefined && (
          <Text style="caption" as="p" role="alert">
            {error}
          </Text>
        )}
        <div className="orrery-dialog__actions">
          <Button onClick={onClose} disabled={busy} disabledReason="Saving the template">
            Cancel
          </Button>
          <Button type="submit" tone="primary" disabled={busy} disabledReason="Saving the template">
            {busy ? "Saving…" : "Save as prompt template"}
          </Button>
        </div>
      </form>
    </div>
  );
}
