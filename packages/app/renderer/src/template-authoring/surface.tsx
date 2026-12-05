/**
 * The prompt template workbench: the editor with deliberate source reconciliation and generation
 * Apply. It lives on the Prompts tab of Workflows (#1380); a step chooses its template in the
 * workflow editor's inspector (#1374), so there is no separate assignment form that writes a
 * workflow file around the draft system.
 */
import { useRef, useState, useSyncExternalStore, type JSX } from "react";
import { Button, ConfigField, StateView, Text, textClass } from "../ui/index.js";
import { useAnnounce } from "../a11y/announce-context.js";
import { useUpdateDraft } from "../update-drafts.js";
import { useTemplateStudio, type TemplateStudio } from "./context.js";
import { TemplateAuthoringEditor, type TemplateAuthoringEditorProps } from "./editor.js";
import type { AuthoringSnapshot } from "./model.js";
export interface TemplateSelection {
  /** The asset key on screen; the Prompts list owns it. */
  selection?: string | undefined;
  onSelect?: ((key: string) => void) | undefined;
  /** The step the editor was opened from, with its own context (#1380). */
  fromStep?: TemplateAuthoringEditorProps["fromStep"];
}
export function TemplateStudioSurface(props: TemplateSelection = {}): JSX.Element {
  const { studio, error } = useTemplateStudio();
  if (!studio)
    return (
      <StateView
        kind="empty"
        title="Prompt template editing unavailable"
        body={error ?? "This daemon or app bridge does not offer authorized prompt template editing."}
      />
    );
  return <ConnectedTemplates studio={studio} {...props} />;
}
function ConnectedTemplates({
  studio,
  selection,
  onSelect,
  fromStep,
}: { studio: TemplateStudio } & TemplateSelection): JSX.Element {
  const state = useSyncExternalStore(studio.controller.subscribe, studio.controller.getSnapshot);
  const [exported, setExported] = useState<{ key: string; text: string }>();
  const [message, setMessage] = useState<string>();
  const [busy, setBusy] = useState(false);
  useUpdateDraft(busy);
  const announce = useAnnounce();
  const current = studio.adapter.current;
  const live = window.orrery.connection.read();
  const available = !state.edits.length && !state.busy && !state.blocked && live.state === "live";
  const publicationAvailable = available && live.methods?.includes("templates.publish");
  const run = async (action: () => Promise<void>) => {
    if (busy) return;
    setBusy(true);
    try {
      await action();
    } catch {
      setMessage("Operation refused or not acknowledged. Retain drafts, read current state and review again.");
      announce("Prompt template operation refused. Retained drafts require reconciliation.");
    } finally {
      setBusy(false);
    }
  };
  /**
   * Apply the saved catalog to future launches: its validation and its activation as one act
   * (#1380). It follows a save in the same press, and stands alone for a catalog saved earlier.
   */
  const apply = async (after: string, receipt?: AuthoringSnapshot): Promise<void> => {
    if (busy) return;
    setBusy(true);
    try {
      // After a save, only the catalog that save acknowledged may be applied by the same press.
      await studio.adapter.reviewPublication(receipt);
      const result = await studio.adapter.applyPublication();
      const outcome =
        result.outcome === "applied" || result.outcome === "unchanged"
          ? "Applied: future launches use it. Admitted runs keep their captured instructions."
          : result.outcome === "restart-required"
            ? "Saved. It applies once the daemon restarts."
            : `Not applied (${result.outcome}).`;
      setMessage(`${after}${outcome}`);
      announce(`Prompt template ${outcome}`);
      await studio.refresh();
    } catch (error) {
      const reason = error instanceof Error && error.message ? error.message : "Apply was refused.";
      setMessage(`${after}Not applied: ${reason} Review the saved templates, then Apply all saved templates.`);
      announce("Prompt template not applied.");
    } finally {
      setBusy(false);
    }
  };
  return (
    <div className="orrery-template-editor" aria-label="Edit prompt template">
      <Text style="caption">
        Review a prompt template's changes, then Save and apply: the source is saved and future launches use it. Keep
        other edits until the current source is saved or explicitly discarded.
      </Text>
      <TemplateAuthoringEditor
        controller={studio.controller}
        saveLabel="Save and apply"
        onSaved={(receipt) => void apply("Saved. ", receipt)}
        onExport={(key, text) => setExported({ key, text })}
        embedded
        {...(selection !== undefined ? { selection } : {})}
        {...(fromStep ? { fromStep } : {})}
        {...(onSelect !== undefined ? { onSelect } : {})}
      />
      {exported && studio.controller.exportSource(exported.key) !== undefined && (
        <ConfigField
          label="Exported prompt template"
          path="template.export"
          help="Copy these exact bytes to export the source. This does not publish externally."
        >
          {(control) => (
            <textarea {...control} className={`orrery-yaml ${textClass("mono-log")}`} readOnly value={exported.text} />
          )}
        </ConfigField>
      )}
      {state.blocked && (
        <section aria-label="Reconcile prompt templates">
          <Text style="body">
            Review current sources and the retained replacement before saving again. Applying retained text replaces the
            entire selected source.
          </Text>
          <Button
            disabled={busy}
            onClick={() => {
              void run(() => studio.refresh());
            }}
          >
            Read current prompt templates
          </Button>
          {studio.current.assets.map(
            (asset) =>
              asset.source.state === "available" && (
                <details key={asset.key}>
                  <summary>{asset.id}: current saved source</summary>
                  <pre className={`orrery-yaml ${textClass("mono-log")}`}>{asset.source.text}</pre>
                  {studio.controller.exportSource(asset.key) !== undefined && (
                    <pre aria-label="Retained prompt template text" className={`orrery-yaml ${textClass("mono-log")}`}>
                      {studio.controller.exportSource(asset.key)}
                    </pre>
                  )}
                </details>
              ),
          )}
          <Button
            disabled={busy || state.busy}
            onClick={() => {
              if (studio.controller.reconcile(studio.current, true)) setExported(undefined);
            }}
          >
            Retain replacement text on current sources
          </Button>
          <Button
            disabled={busy || state.busy}
            onClick={() => {
              studio.controller.reconcile(studio.current, false);
              setExported(undefined);
            }}
          >
            Discard edits and load current sources
          </Button>
        </section>
      )}
      <section aria-label="Prompt template publication">
        <Text style="body">
          Apply all saved templates activates the whole saved template catalog, every template and partial, not only the
          one selected: use it for saves that were not applied, here or elsewhere. Future launches use it; admitted runs
          keep their captured instructions.
        </Text>
        <Button
          disabled={!publicationAvailable || busy}
          onClick={() => {
            void apply("");
          }}
        >
          Apply all saved templates
        </Button>
        {message && (
          <Text style="caption" role="status">
            {message}
          </Text>
        )}
      </section>
      {current && live.methods?.includes("templates.history") && (
        <TemplateRevisionHistory
          key={`${current.catalogRevision}:${current.generation}`}
          studio={studio}
          available={available}
        />
      )}
    </div>
  );
}
function TemplateRevisionHistory({ studio, available }: { studio: TemplateStudio; available: boolean }): JSX.Element {
  const [key, setKey] = useState("");
  const [history, setHistory] = useState<Awaited<ReturnType<TemplateStudio["adapter"]["history"]>>>();
  const [failed, setFailed] = useState(false);
  const operation = useRef(0);
  const catalog = studio.adapter.current!;
  return (
    <section aria-label="Prompt template revision history">
      <Text style="heading" as="h3">
        Revision history
      </Text>
      <Text style="caption">
        Acknowledged local source saves and activations contain content digests only. Historical source lookup is
        unavailable.
      </Text>
      <ConfigField label="History of prompt template" path="history.template">
        {(control) => (
          <select
            {...control}
            value={key}
            onChange={(event) => {
              operation.current++;
              setKey(event.target.value);
              setHistory(undefined);
              setFailed(false);
            }}
          >
            <option value="">Choose a prompt template</option>
            {catalog.assets.map((asset) => (
              <option key={asset.key} value={asset.key}>
                {asset.id}
              </option>
            ))}
          </select>
        )}
      </ConfigField>
      <Button
        disabled={!available || !key}
        onClick={() => {
          setHistory(undefined);
          setFailed(false);
          const ticket = ++operation.current;
          void studio.adapter
            .history(key)
            .then((result) => {
              if (ticket === operation.current) setHistory(result);
            })
            .catch(() => {
              if (ticket === operation.current) setFailed(true);
            });
        }}
      >
        Read revision history
      </Button>
      {available &&
        history?.entries.map((entry, index) => (
          <Text style="mono-id" key={index}>
            {entry.at}: {entry.revision}
            {entry.generation ? `; active generation ${entry.generation}` : "; source saved"}
          </Text>
        ))}
      {history && !history.entries.length && <Text style="caption">No acknowledged local revisions recorded.</Text>}
      {failed && <Text style="caption">Revision history unavailable. Read current state before trying again.</Text>}
    </section>
  );
}
