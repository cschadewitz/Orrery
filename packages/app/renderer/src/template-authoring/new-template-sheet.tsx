/**
 * The New template sheet (#1379): an id, a name, and what to start from - a skeleton with front
 * matter, or a copy of a template in the catalog. It says where the file will be saved, and
 * when no configured `templates` pattern takes that folder it offers to add one, so the first
 * template of a workspace can be made without editing the configuration by hand.
 *
 * Creating writes nothing (`templates.create` derives the source): the new template opens as
 * this session's draft, listed with the prompt templates, and its file is created by the
 * editor's reviewed Save. The daemon's refusal (an id or file already there, a pattern to add)
 * is shown as it says it.
 *
 * The sheet belongs to the daemon whose catalog it was opened on (`studio.adapter.target`). The
 * folder is added on that daemon only, and once another is in front, or it restarted, the sheet
 * can only be closed.
 */
import { useEffect, useRef, useState, type JSX } from "react";
import { useAnnounce } from "../a11y/announce-context.js";
import { useTransientLayer } from "../layers-context.js";
import { Button, ConfigField, Text, textClass } from "../ui/index.js";
import { useAuthority, useConnection } from "../chrome/use-connection.js";
import { useTarget } from "../coordinator/use-coordinator.js";
import { useUpdateDraft } from "../update-drafts.js";
import { sameDaemon, writeConnection } from "../workflow/create-offer.js";
import { registerWorkflowFolder } from "../workflow/new-workflow.js";
import type { TemplateStudio } from "./context.js";
import { NEW_TEMPLATE_ID, NEW_TEMPLATE_ID_MAX } from "./model.js";

const SKELETON = "";
const ELSEWHERE =
  "The daemon changed or restarted since this was opened, so nothing can be created from here. Close this and start again.";

/** A template id from a name: lower case, words joined by hyphens, slashes kept for folders. */
export function deriveTemplateId(name: string): string {
  return name
    .normalize("NFKD")
    .replace(/\p{M}/gu, "")
    .toLowerCase()
    .split("/")
    .map((part) => part.replace(/[^a-z0-9_]+/g, "-").replace(/^[-_]+|-+$/g, ""))
    .filter((part) => part !== "")
    .join("/")
    .slice(0, NEW_TEMPLATE_ID_MAX)
    .replace(/[-/]+$/, "");
}

/** Why `id` cannot be used, in a sentence that names it, or undefined when it can. */
export function templateIdProblem(id: string, taken: ReadonlySet<string>): string | undefined {
  if (id === "") return "Give the template an id.";
  if (id.length > NEW_TEMPLATE_ID_MAX) return `An id is at most ${NEW_TEMPLATE_ID_MAX} characters.`;
  if (!NEW_TEMPLATE_ID.test(id))
    return "Use letters, digits, hyphens and underscores, with a slash between folder names.";
  if (taken.has(id)) return `A template with the id ${id} already exists.`;
  return undefined;
}

export interface NewTemplateSheetProps {
  studio: TemplateStudio;
  /** Start as a copy of this asset key. */
  from?: string | undefined;
  /** The new draft's id, once created, so the list can select it. */
  onCreated: (id: string) => void;
  onClose: () => void;
}

export function NewTemplateSheet({ studio, from, onCreated, onClose }: NewTemplateSheetProps): JSX.Element {
  const announce = useAnnounce();
  const state = studio.controller.getSnapshot();
  const copyable = state.base.assets.filter((asset) => asset.source.state === "available" && asset.id !== "");
  const original = copyable.find((asset) => asset.key === from);
  const [name, setName] = useState(original ? `${original.id} copy` : "");
  const [id, setId] = useState(original ? deriveTemplateId(`${original.id}-copy`) : "");
  const [idEdited, setIdEdited] = useState(false);
  const [source, setSource] = useState(original?.key ?? SKELETON);
  const [addFolder, setAddFolder] = useState(true);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | undefined>(undefined);
  const [touched, setTouched] = useState(false);
  const input = useRef<HTMLInputElement>(null);
  const live = useRef(true);

  /* While Create runs (the configuration's folder, then the derivation) the sheet stays: closing
     would not stop a configuration write, and its outcome would go unsaid. */
  useTransientLayer(true, {
    name: "new-template",
    close: () => {
      if (!busy) onClose();
    },
    hasUnsentDraft: () => name.trim() !== "",
  });
  // Another daemon in front asks before this sheet and what was typed go away (`ConnectionBoundary`).
  useUpdateDraft(busy || name.trim() !== "");
  useEffect(() => {
    live.current = true;
    const previous = document.activeElement;
    input.current?.focus();
    return () => {
      live.current = false;
      if (previous instanceof HTMLElement && previous.isConnected) previous.focus();
    };
  }, []);

  const target = state.base.createTarget;
  const taken = new Set([...state.base.assets.map((asset) => asset.id), ...(state.variants ?? []).map((v) => v.id)]);
  const idProblem = templateIdProblem(id, taken);
  const nameProblem = name.trim() === "" ? "Give the template a name." : undefined;
  const folder = target === undefined || target.folder === "." ? "" : `${target.folder}/`;
  const path = `${folder}${id || "<id>"}.md`;
  const registering = target !== undefined && !target.covered && target.pattern !== undefined && addFolder;

  /* The daemon this sheet was opened on, for as long as it is open. */
  const [opened] = useState(() => studio.adapter.target);
  const { epoch, identity } = useTarget();
  const online = useConnection().state === "live";
  const granted = useAuthority() !== undefined;
  const blocked = !sameDaemon({ epoch: opened.epoch, identity: opened }, { epoch, identity })
    ? ELSEWHERE
    : !online
      ? "Not connected to the daemon."
      : !granted
        ? "This app has no current access to this daemon."
        : undefined;

  const create = async () => {
    setTouched(true);
    if (blocked !== undefined) return;
    if (busy || idProblem !== undefined || nameProblem !== undefined || target === undefined) return;
    const from = { epoch: opened.epoch, identity: opened };
    const expected = writeConnection(from);
    if (expected === undefined) return setError(ELSEWHERE);
    setBusy(true);
    setError(undefined);
    const failed = (why: string): void => {
      setBusy(false);
      setError(registering ? `The folder was added to the configuration, but no template was created: ${why}` : why);
    };
    if (registering) {
      const registered = await registerWorkflowFolder(target.pattern, "templates", expected);
      if (!live.current) return;
      if (!registered.ok) {
        setBusy(false);
        setError(registered.message);
        return;
      }
      announce(registered.message);
      // The catalog moved with the configuration; create against the one just read.
      await studio.refresh();
      if (!live.current) return;
      if (writeConnection(from) === undefined) return failed(ELSEWHERE);
    }
    const outcome = await studio.controller.createTemplate(id, name.trim(), source === SKELETON ? undefined : source);
    if (!live.current) return;
    if (!outcome.ok) return failed(outcome.message);
    setBusy(false);
    announce(`Created ${id}. Review and save it to write the file.`);
    onCreated(id);
  };

  return (
    <div className="orrery-dialog-layer">
      <form
        className="orrery-dialog orrery-newwf"
        role="dialog"
        aria-modal="true"
        aria-labelledby="new-template-title"
        onSubmit={(event) => {
          event.preventDefault();
          void create();
        }}
      >
        <h2 id="new-template-title" className={`orrery-dialog__title ${textClass("title")}`}>
          New prompt template
        </h2>
        <ConfigField label="Name" path="name" {...(touched && nameProblem ? { error: nameProblem } : {})}>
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
        <ConfigField
          label="Id"
          path="id"
          help="How a workflow step names it. A slash puts it in a folder, as in review/security."
          {...((touched || idEdited) && idProblem ? { error: idProblem } : {})}
        >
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
        <ConfigField label="Start from" path="from">
          {(control) => (
            <select
              {...control}
              className={`orrery-input ${textClass("body")}`}
              value={source}
              disabled={busy}
              onChange={(event) => setSource(event.target.value)}
            >
              <option value={SKELETON}>Blank: front matter and a body to fill in</option>
              {copyable.map((asset) => (
                <option key={asset.key} value={asset.key}>
                  {`A copy of ${asset.id}`}
                </option>
              ))}
            </select>
          )}
        </ConfigField>
        <Text style="caption" as="p">
          Saved as <span className={textClass("mono-id")}>{path}</span> when you save it. Until then it is a draft in
          this window.
        </Text>
        {target !== undefined && !target.covered && target.pattern !== undefined && (
          <div className="orrery-newwf__register">
            <label className={`orrery-newwf__check ${textClass("body")}`}>
              <input
                type="checkbox"
                checked={addFolder}
                disabled={busy}
                onChange={(event) => setAddFolder(event.target.checked)}
              />
              <span>
                Add <span className={textClass("mono-id")}>{target.pattern}</span> to the configuration&rsquo;s
                templates
              </span>
            </label>
            <Text style="caption" as="p">
              No configured templates path covers this folder, so without it the template cannot be saved.
            </Text>
          </div>
        )}
        {blocked !== undefined && !busy && (
          <Text style="caption" as="p" role="status">
            {blocked}
          </Text>
        )}
        {error !== undefined && error !== blocked && (
          <Text style="caption" as="p" role="alert">
            {error}
          </Text>
        )}
        <div className="orrery-dialog__actions">
          <Button onClick={onClose} disabled={busy} disabledReason="Creating the template">
            Cancel
          </Button>
          <Button
            type="submit"
            tone="primary"
            disabled={busy || blocked !== undefined}
            disabledReason={busy ? "Creating the template" : (blocked ?? "")}
          >
            {busy ? "Creating…" : "Create prompt template"}
          </Button>
        </div>
      </form>
    </div>
  );
}
