/**
 * The New workflow sheet (#1373): a name, the id derived from it, and what to start from -
 * blank or a copy of a registered workflow. It says where the file will be saved, and when
 * no configured `workflows` pattern takes that folder it offers to add one, so the workflow
 * can be published and launched without editing the configuration by hand.
 *
 * Creating writes a draft only (`workflowDrafts.create`); nothing reaches a workflow file
 * until the editor's reviewed publish. On success the sheet hands the id up and the list
 * opens the editor on the new draft.
 *
 * **Starters (#1377).** Where the app ships them and the daemon takes them (protocol 2.75 on main; 2.31 on the held branch),
 * "Start from" also offers the standard workflows, each sent with the prompt templates it uses.
 * The sheet says which agent roles a starter asks for, and after creating it says which of its
 * templates were already in the workspace and are kept rather than replaced.
 *
 * **Save as workflow (#2446).** Given `run`, a one-off run, the sheet starts from the graph that run
 * recorded and nothing else, so it says so instead of offering a choice. Its `destination` is the
 * connection `target` was offered on: both writes name it, and the main process refuses them on any
 * other. While that is not the connection now, Create is held back and the sheet says why.
 */
import { useEffect, useRef, useState, type JSX } from "react";
import type { WorkflowCreateSource, WorkflowCreateTarget } from "@orrery/protocol";
import type { WorkflowStarter } from "../../../src/workflow-starters.js";
import { useAnnounce } from "../a11y/announce-context.js";
import { useTransientLayer } from "../layers-context.js";
import { useUpdateDraft } from "../update-drafts.js";
import { Button, ConfigField, Text, textClass } from "../ui/index.js";
import { deriveWorkflowId, nameFromTask, registerWorkflowFolder, workflowIdProblem } from "./new-workflow.js";

/** A registered workflow that can be copied. */
export interface CopyableWorkflow {
  id: string;
  name: string;
}

export interface NewWorkflowSheetProps {
  target: WorkflowCreateTarget;
  /** Every id already in use: registered workflows and never-published drafts. */
  taken: ReadonlySet<string>;
  copyable: readonly CopyableWorkflow[];
  /** Duplicate: start as a copy of this workflow. */
  from?: string | undefined;
  /** Save as workflow: start from this one-off run's graph, named for its task until changed. */
  run?: { id: string; task: string } | undefined;
  /** The connection the offer in `target` was read on, and why nothing can be created there now. */
  destination?: { expected: string; blocked?: string | undefined } | undefined;
  /** The standard workflows (#1377), when this app ships them and the daemon takes them. */
  starters?: readonly WorkflowStarter[] | undefined;
  onCreated: (workflowId: string) => void;
  onClose: () => void;
}

const BLANK = "";

export function NewWorkflowSheet({
  target,
  taken,
  copyable,
  from,
  run,
  destination,
  starters = [],
  onCreated,
  onClose,
}: NewWorkflowSheetProps): JSX.Element {
  const announce = useAnnounce();
  const original = copyable.find((workflow) => workflow.id === from);
  const [name, setName] = useState(original ? `${original.name} copy` : run ? nameFromTask(run.task) : "");
  const [id, setId] = useState(
    original ? deriveWorkflowId(`${original.id} copy`) : run ? deriveWorkflowId(nameFromTask(run.task)) : "",
  );
  const [idEdited, setIdEdited] = useState(false);
  const [source, setSource] = useState(original ? `workflow:${original.id}` : BLANK);
  /** A starter's templates that were already in the workspace, once created: said before the editor opens. */
  const [kept, setKept] = useState<readonly string[] | undefined>(undefined);
  const [addFolder, setAddFolder] = useState(true);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | undefined>(undefined);
  const [touched, setTouched] = useState(false);
  const input = useRef<HTMLInputElement>(null);
  const live = useRef(true);

  /* While Create is writing (the configuration's folder, then the draft) the sheet cannot be
     dismissed, by Cancel or by Escape: closing would not stop those writes, and their outcome -
     a folder added with no draft, or a draft whose editor never opens - would go unsaid. */
  useTransientLayer(true, {
    name: "new-workflow",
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

  const idProblem = workflowIdProblem(id, taken);
  const nameProblem = name.trim() === "" ? "Give the workflow a name." : undefined;
  const folder = target.folder === "." ? "" : `${target.folder}/`;
  const path = `${folder}${id || "<id>"}.yaml`;
  const registering = !target.covered && target.pattern !== undefined && addFolder;

  const blocked = destination?.blocked;
  const create = async () => {
    setTouched(true);
    if (blocked !== undefined) return;
    // Both writes go to the connection of this press, whatever the app is on by the second.
    const expected: [connection?: string] = destination ? [destination.expected] : [];
    if (busy || idProblem !== undefined || nameProblem !== undefined) return;
    const bridge = window.orrery.workflowDrafts;
    if (!bridge) return;
    setBusy(true);
    setError(undefined);
    if (registering) {
      const registered = await registerWorkflowFolder(target.pattern!, "workflows", ...expected);
      if (!live.current) return;
      if (!registered.ok) {
        setBusy(false);
        setError(registered.message);
        return;
      }
      announce(registered.message);
    }
    const starter = starters.find((candidate) => `starter:${candidate.id}` === source);
    const start: WorkflowCreateSource = run
      ? { kind: "run", runId: run.id }
      : starter
        ? { kind: "starter", starterId: starter.id, text: starter.text, templates: [...starter.templates] }
        : source.startsWith("workflow:")
          ? { kind: "workflow", workflowId: source.slice("workflow:".length) }
          : { kind: "blank" };
    const result = await bridge.call(
      "workflowDrafts.create",
      { workflowId: id, name: name.trim(), from: start },
      ...expected,
    );
    if (!live.current) return;
    setBusy(false);
    if (!result.ok) {
      const why = result.error.message || result.error.code;
      setError(registering ? `The folder was added to the configuration, but no draft was created: ${why}` : why);
      return;
    }
    announce(`Created a draft of ${name.trim()}.`);
    const keptIds = (result.result.created?.templates ?? []).filter((t) => t.kept).map((t) => t.id);
    if (keptIds.length) setKept(keptIds);
    else onCreated(id);
  };
  const chosenStarter = starters.find((candidate) => `starter:${candidate.id}` === source);

  if (kept !== undefined)
    return (
      <div className="orrery-dialog-layer">
        <div
          className="orrery-dialog orrery-newwf"
          role="dialog"
          aria-modal="true"
          aria-labelledby="new-workflow-title"
        >
          <h2 id="new-workflow-title" className={`orrery-dialog__title ${textClass("title")}`}>
            New workflow
          </h2>
          <Text style="body" as="p">
            {`Created a draft of ${name.trim()}. These prompt templates were already in the workspace and are kept as they are:`}
          </Text>
          <ul className="orrery-newwf__kept">
            {kept.map((template) => (
              <li key={template} className={textClass("mono-id")}>
                {template}
              </li>
            ))}
          </ul>
          <div className="orrery-dialog__actions">
            <Button tone="primary" onClick={() => onCreated(id)}>
              Open the editor
            </Button>
          </div>
        </div>
      </div>
    );

  const title = run ? "Save as workflow" : "New workflow";
  return (
    <div className="orrery-dialog-layer">
      <form
        className="orrery-dialog orrery-newwf"
        role="dialog"
        aria-modal="true"
        aria-labelledby="new-workflow-title"
        onSubmit={(event) => {
          event.preventDefault();
          void create();
        }}
      >
        <h2 id="new-workflow-title" className={`orrery-dialog__title ${textClass("title")}`}>
          {title}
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
                if (!idEdited) setId(deriveWorkflowId(event.target.value));
              }}
            />
          )}
        </ConfigField>
        <ConfigField
          label="Id"
          path="id"
          help="How runs, links and other workflows name it. It cannot be changed in the editor."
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
        {run ? (
          <Text style="caption" as="p">
            Starts from the graph this one-off run recorded. The run itself does not change.
          </Text>
        ) : (
          <ConfigField label="Start from" path="from">
            {(control) => (
              <select
                {...control}
                className={`orrery-input ${textClass("body")}`}
                value={source}
                disabled={busy}
                onChange={(event) => setSource(event.target.value)}
              >
                <option value={BLANK}>Blank: start, one agent step, end</option>
                {starters.map((starter) => (
                  <option key={`starter:${starter.id}`} value={`starter:${starter.id}`}>
                    {`Starter: ${starter.name} (${starter.id})`}
                  </option>
                ))}
                {copyable.map((workflow) => (
                  <option key={`workflow:${workflow.id}`} value={`workflow:${workflow.id}`}>
                    {`A copy of ${workflow.name} (${workflow.id})`}
                  </option>
                ))}
              </select>
            )}
          </ConfigField>
        )}
        {chosenStarter && (
          <div className="orrery-newwf__starter">
            <Text style="caption" as="p">
              {chosenStarter.roles.length
                ? `Its steps ask for these agent roles, and each needs an agent in the configuration: ${chosenStarter.roles.join(", ")}.`
                : "Its steps ask for no agent roles."}
            </Text>
            {chosenStarter.templates.length > 0 && (
              <Text style="caption" as="p">
                {`It brings ${chosenStarter.templates.length} prompt templates. Any already in the workspace are kept, not replaced.`}
              </Text>
            )}
          </div>
        )}
        <Text style="caption" as="p">
          Saved as <span className={textClass("mono-id")}>{path}</span> when you publish it. Until then it is a draft
          only you can edit.
        </Text>
        {!target.covered && target.pattern !== undefined && (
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
                workflows
              </span>
            </label>
            <Text style="caption" as="p">
              No configured workflows path covers this folder, so without it the draft can be edited but not published
              or launched.
            </Text>
          </div>
        )}
        {error !== undefined && (
          <Text style="caption" as="p" role="alert">
            {error}
          </Text>
        )}
        {blocked !== undefined && !busy && (
          <Text style="caption" as="p" role="status">
            {blocked}
          </Text>
        )}
        <div className="orrery-dialog__actions">
          <Button onClick={onClose} disabled={busy} disabledReason="Creating the draft">
            Cancel
          </Button>
          <Button
            type="submit"
            tone="primary"
            disabled={busy || blocked !== undefined}
            disabledReason={busy ? "Creating the draft" : (blocked ?? "")}
          >
            {busy ? "Creating…" : "Create draft"}
          </Button>
        </div>
      </form>
    </div>
  );
}
