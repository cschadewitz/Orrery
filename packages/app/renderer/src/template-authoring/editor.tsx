/** Independent template catalog/editor composed from the app's existing primitives. */
import { useEffect, useRef, useState, useSyncExternalStore, type JSX } from "react";
import { useKeyboard } from "../keyboard-context.js";
import { scopeProps } from "../keyboard-map.js";
import { Button, ConfigField, Menu, Text, counted, textClass } from "../ui/index.js";
import { TemplateAuthoringController } from "./controller.js";
import { catalogErrors, resolveTemplate, type AuthoringSnapshot } from "./model.js";
import { key as previewKey, previewBodies, previewFields, previewFixtures } from "./preview-form.js";
import { insertAt, templateVariables, type TemplateVariable } from "./variables.js";
import "./editor.css";

export interface TemplateAuthoringEditorProps {
  controller: TemplateAuthoringController;
  /** File-picker/clipboard integrations belong to the host; no automatic external export. */
  onExport?: (key: string, source: string) => void;
  /** Production integration saves source first; explicit catalog Apply is rendered by its host. */
  saveLabel?: string;
  /** Config owns scrolling when embedding this editor in its bounded body. */
  embedded?: boolean;
  /**
   * The selected asset key, when a list outside the editor chooses it (the Prompts tab, #1380).
   * Controlled, the editor draws no template picker of its own.
   */
  selection?: string;
  onSelect?: (key: string) => void;
  /**
   * Called once a save is acknowledged as the draft on screen, so a host can carry the same press
   * on to Apply (the Prompts tab's Save and apply, #1380).
   */
  onSaved?: (receipt: AuthoringSnapshot) => void;
  /**
   * The step the editor was opened from and its own context (#1380): Insert variable offers that
   * step's inputs, variables and outputs after the required artifacts.
   */
  fromStep?: { workflowId: string; nodeId: string; variables: readonly TemplateVariable[] } | undefined;
}

/** Independent surface; the integrator supplies discovery, target feeds and draft retention. */
export function TemplateAuthoringEditor({
  controller,
  onExport,
  saveLabel = "Publish revision",
  embedded = false,
  selection: controlled,
  onSelect,
  onSaved,
  fromStep,
}: TemplateAuthoringEditorProps): JSX.Element {
  const save = (): void => {
    void controller.publish().then((receipt) => {
      if (receipt) onSaved?.(receipt);
    });
  };
  const state = useSyncExternalStore(controller.subscribe, controller.getSnapshot);
  const [own, setOwn] = useState(state.base.assets[0]?.key ?? "");
  const selection = controlled ?? own;
  const setSelected = (key: string): void => {
    setOwn(key);
    if (key !== selection) onSelect?.(key);
  };
  const [pack, setPack] = useState("");
  // Answers by field, kept across templates: the same path means the same thing in each.
  const [answers, setAnswers] = useState<Readonly<Record<string, string>>>({});
  const [importText, setImportText] = useState("");
  const created = state.edits.filter((edit) => !state.base.assets.some((entry) => entry.key === edit.key));
  const selected =
    state.base.assets.some((entry) => entry.key === selection) || created.some((entry) => entry.key === selection)
      ? selection
      : (state.base.assets[0]?.key ?? created[0]?.key ?? "");
  // A selection that names nothing falls back to the first asset; a list that owns the
  // selection (#1380) passes only keys it has, so the fallback never moves its route.
  useEffect(() => {
    if (own !== selected) setOwn(selected);
  }, [own, selected]);
  // Whatever moves the selection, a click here or the list outside, invalidates the preview.
  const shown = useRef(selected);
  useEffect(() => {
    if (shown.current === selected) return;
    shown.current = selected;
    controller.invalidatePreview();
  }, [controller, selected]);
  const asset = state.base.assets.find((entry) => entry.key === selected);
  const previewId = asset?.id ?? state.variants?.find((entry) => entry.key === selected)?.id;
  const source = controller.exportSource(selected);
  const sourceRef = useRef<HTMLTextAreaElement>(null);
  const resolved = asset ? resolveTemplate(state.base.assets, asset.id, pack || undefined) : undefined;
  // The form asks for what the previewed template and its partials read, drafts included.
  const previewed = resolved ?? asset;
  const previewedSource = previewed && previewed.key !== selected ? controller.exportSource(previewed.key) : source;
  const fields = previewFields(
    previewBodies(previewedSource ?? "", (id) => {
      const partial = state.base.assets.find((entry) => entry.id === id);
      return partial ? controller.exportSource(partial.key) : undefined;
    }),
    previewed?.requires ?? [],
  );
  const fixtures = previewFixtures(fields, answers);
  const errors = [
    ...(state.review?.errors ?? state.base.errors ?? catalogErrors(state.base.assets)),
    ...(state.errors ?? []),
  ];
  // A daemon's message names the file; its key is a digest that says nothing to a person.
  const errorName = (key: string | undefined) => state.base.assets.find((entry) => entry.key === key)?.id;
  const writeReason = state.blocked ?? state.base.writeReason;
  const editable = source !== undefined && writeReason === undefined;
  const variables = templateVariables(asset, state.base.assets, fromStep?.variables);
  const publicationReason = controller.publicationReason();
  const keyboard = useKeyboard();
  useEffect(() => {
    const unregister = [
      keyboard.register({
        scope: "config",
        label: "Validate prompt template draft",
        action: () => {
          void controller.validate();
        },
        ...(writeReason === undefined ? {} : { unavailable: writeReason }),
      }),
      keyboard.register({
        scope: "config",
        label: "Cancel prompt template edits",
        action: () => controller.discard(),
        ...(state.busy ? { unavailable: "An authoring operation is pending." } : {}),
      }),
    ];
    if (controller.ports.publish)
      unregister.push(
        keyboard.register({
          scope: "config",
          label:
            saveLabel === "Save and apply"
              ? "Save and apply reviewed prompt template"
              : saveLabel === "Save reviewed source"
                ? "Save reviewed prompt template"
                : "Publish reviewed prompt template revision",
          action: save,
          ...(publicationReason === undefined ? {} : { unavailable: publicationReason }),
        }),
      );
    return () => {
      for (const remove of unregister) remove();
    };
  }, [controller, keyboard, publicationReason, state.busy, writeReason, saveLabel, onSaved]);

  return (
    <section
      className={embedded ? "orrery-template-editor" : "orrery-template-authoring"}
      aria-label="Prompt template editor"
      {...scopeProps("config")}
    >
      <Text style="heading" as="h2">
        Prompt template
      </Text>
      <Text style="caption">
        A prompt template is the reusable prompt an agent step sends, written in Markdown with front matter. It is
        separate from the agent's role. Version metadata alone does not provide immutable lookup.
      </Text>
      {controlled === undefined && (
        <ConfigField label="Prompt template" path="template.id">
          {(control) => (
            <select {...control} value={selected} onChange={(event) => setSelected(event.target.value)}>
              {state.base.assets.map((entry) => (
                <option key={entry.key} value={entry.key}>
                  {entry.id}
                </option>
              ))}
              {created.map((entry) => (
                <option key={entry.key} value={entry.key}>
                  {entry.key} (draft variant)
                </option>
              ))}
            </select>
          )}
        </ConfigField>
      )}
      {asset && (
        <Text style="caption">
          Version: {asset.version}. Run context it reads: {asset.requires.join(", ") || "None declared"}. Used by:{" "}
          {asset.usedBy.join(", ") || "No known uses"}.
        </Text>
      )}
      <ConfigField
        label="Pack"
        path="templatePack"
        help="A pack is a named set of variants a run can select. A variant pack/id replaces id for that run, and a template the pack leaves out falls back to the base id. Partials always use exact ids."
      >
        {(control) => (
          <input
            {...control}
            value={pack}
            onChange={(event) => {
              controller.invalidatePreview();
              setPack(event.target.value);
            }}
          />
        )}
      </ConfigField>
      {resolved && (
        <Text style="caption">
          Selection resolves to {resolved.id}
          {pack && resolved.id === asset?.id ? " (base fallback)" : ""} in the saved catalog. Preview checks the draft.
        </Text>
      )}
      <Button
        onClick={() => {
          void controller.createVariant(selected, pack);
        }}
        disabled={
          !controller.ports.variant ||
          !asset ||
          !/^[A-Za-z0-9_-]+$/.test(pack) ||
          state.edits.length > 0 ||
          state.busy ||
          writeReason !== undefined
        }
        disabledReason={
          writeReason ?? "Variant derivation requires an authorized adapter, a pack name, and a saved source."
        }
      >
        Create pack variant
      </Button>
      <ConfigField
        label="Prompt template text"
        path="template.markdown"
        help="Markdown body and declared metadata. Untouched comments, order and unknown metadata stay in the original source."
      >
        {(control) => (
          <textarea
            {...control}
            ref={sourceRef}
            className={`orrery-yaml ${textClass("mono-log")}`}
            value={source ?? ""}
            readOnly={!editable}
            spellCheck={false}
            onChange={(event) => controller.edit(selected, event.target.value)}
          />
        )}
      </ConfigField>
      {editable && (
        <Menu
          label="Insert variable"
          items={variables.map((variable, index) => ({
            id: String(index),
            label: variable.label,
            hint: variable.group,
          }))}
          note={
            fromStep
              ? `Inserted at the cursor in the prompt template text. Includes what step ${fromStep.nodeId} of ${fromStep.workflowId} reads.`
              : "Inserted at the cursor in the prompt template text."
          }
          onChoose={(item) => {
            const variable = variables[Number(item.id)];
            const area = sourceRef.current;
            if (!variable || source === undefined) return;
            // The caret is in the textarea's own offsets, which may count CRLF as one character.
            const next = area
              ? insertAt(source, variable.snippet, area.selectionStart, area.selectionEnd, area.value)
              : insertAt(source, variable.snippet, source.length);
            controller.edit(selected, next.text);
            // Back to the source, the cursor after what went in, once the edit has rendered.
            requestAnimationFrame(() => {
              sourceRef.current?.focus();
              sourceRef.current?.setSelectionRange(next.cursor, next.cursor);
            });
          }}
          triggerClassName="orrery-btn orrery-btn--sm orrery-btn--ghost"
        >
          Insert variable
        </Menu>
      )}
      {source === undefined && (
        <Text style="caption">Source is unavailable or protected. Editing and export are unavailable.</Text>
      )}
      <ConfigField
        label="Import source"
        path="template.import"
        help="Paste a file's complete source to replace the selected draft, then validate and review."
      >
        {(control) => (
          <textarea {...control} value={importText} onChange={(event) => setImportText(event.target.value)} />
        )}
      </ConfigField>
      <Button
        disabled={source === undefined || state.busy || writeReason !== undefined}
        onClick={() => controller.importSource(selected, importText)}
      >
        Import into draft
      </Button>
      {onExport && (
        <Button
          disabled={source === undefined}
          onClick={() => {
            const currentSource = controller.exportSource(selected);
            if (currentSource !== undefined) onExport(selected, currentSource);
          }}
        >
          Export source
        </Button>
      )}
      <fieldset className="orrery-template-preview-form" aria-label="Preview inputs">
        <legend className={textClass("label-strong")}>Preview inputs</legend>
        <Text style="caption">
          {fields.length
            ? "Sample values for what this prompt template reads. Nothing real is read: no agent, file or secret."
            : "This prompt template reads no context, so it previews as written."}
        </Text>
        {fields.map((field) => {
          const id = previewKey(field);
          const label =
            field.kind === "artifact"
              ? `${field.path} artifact`
              : field.kind === "list"
                ? `${field.path} (one per line)`
                : field.path;
          const set = (value: string) => {
            controller.invalidatePreview();
            setAnswers((held) => ({ ...held, [id]: value }));
          };
          return (
            <ConfigField key={id} label={label} path={`preview.${field.kind}.${field.path}`}>
              {(control) =>
                field.kind === "value" ? (
                  <input {...control} value={answers[id] ?? ""} onChange={(event) => set(event.target.value)} />
                ) : (
                  <textarea {...control} value={answers[id] ?? ""} onChange={(event) => set(event.target.value)} />
                )
              }
            </ConfigField>
          );
        })}
      </fieldset>
      <Button
        disabled={!previewId || source === undefined || state.busy || state.blocked !== undefined}
        onClick={() => {
          if (previewId) void controller.preview(previewId, asset ? pack || undefined : undefined, fixtures);
        }}
      >
        Preview prompt
      </Button>
      {state.preview && (
        <div>
          <Text style="caption">
            Rendered {state.preview.resolvedId}
            {state.preview.fallback ? " (base fallback)" : ""}. Exact-ID partials:{" "}
            {state.preview.partialIds.join(", ") || "None"}. This is the prompt template alone: what a step sends, with
            the instructions and deliverables the engine adds, is under that step in the workflow editor.
          </Text>
          <pre className={`orrery-yaml ${textClass("mono-log")}`} aria-label="Rendered prompt">
            {state.preview.text}
          </pre>
        </div>
      )}
      {errors.length > 0 && (
        <div aria-label="Prompt template validation errors">
          {errors.map((error, index) => (
            <Text key={index} style="caption">
              {errorName(error.key) ? `${errorName(error.key)}: ` : ""}
              {error.message}
            </Text>
          ))}
        </div>
      )}
      {state.review && (
        <div aria-label="Prompt template change review">
          <Text style="caption">Compatibility: {state.review.compatibility}</Text>
          {state.review.changes.map((change, index) => (
            <Text key={index} style="caption">
              {change}
            </Text>
          ))}
        </div>
      )}
      <div
        className={`orrery-draftbar ${textClass("caption")}`}
        role="group"
        aria-label="Unsaved prompt template changes"
      >
        <Text style="caption">{counted(state.edits.length, "changed source")}</Text>
        <Button
          disabled={state.busy || writeReason !== undefined}
          {...(writeReason === undefined ? {} : { disabledReason: writeReason })}
          onClick={() => {
            void controller.validate();
          }}
        >
          Validate and review
        </Button>
        <Button
          tone="primary"
          disabled={publicationReason !== undefined}
          {...(publicationReason === undefined ? {} : { disabledReason: publicationReason })}
          onClick={save}
        >
          {saveLabel}
        </Button>
        <Button disabled={state.busy} onClick={() => controller.discard()}>
          Cancel edits
        </Button>
        <Button
          disabled={state.busy}
          onClick={() => {
            void controller.refresh();
          }}
        >
          Refresh saved state
        </Button>
      </div>
      {(state.blocked ?? state.message ?? publicationReason) && (
        <Text style="caption">{state.blocked ?? state.message ?? publicationReason}</Text>
      )}
    </section>
  );
}
