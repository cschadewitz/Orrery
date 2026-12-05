/**
 * The Prompts tab of Workflows (#1380): every prompt template in the catalog, grouped as
 * prompt templates, partials and pack variants with what uses each, beside the editor for the
 * one selected. It replaces the Templates view that sat in Config's header, so prompts live next
 * to the workflows whose steps use them, and has its own route, `orrery://prompts/<id>`.
 *
 * The list owns the selection: a row is a link through the route table, so a row, a pasted URL
 * and the palette land on the same template. The bare route selects the first template; a route
 * naming an id the catalog does not have (a stale or mistyped link) selects nothing and says so,
 * with a way back to the list, so no other template's source is open for editing under it.
 *
 * Its own split layout: the list column and the editor column each scroll (AGENTS.md, "Say
 * where your screen scrolls").
 *
 * **Delete (#1378)** is offered for the saved template selected, where the daemon serves
 * `templates.delete` and `templates.publish`: a reviewed sheet (`delete-template-sheet.tsx`).
 * **Rename (#1606)** sits beside it where the daemon serves `templates.rename`: a reviewed sheet
 * (`rename-template-sheet.tsx`) that updates every step and template using it.
 */
import { useEffect, useState, useSyncExternalStore, type JSX } from "react";
import { Button, StateView, Text, textClass } from "../ui/index.js";
import { promptsUrl, type PromptStep } from "../route-table.js";
import { useTemplateStudio, type TemplateStudio } from "./context.js";
import { promptGroups, type PromptRow } from "./prompt-groups.js";
import { TemplateStudioSurface } from "./surface.js";
import { useStepVariables } from "./use-step-variables.js";
import { NewTemplateSheet } from "./new-template-sheet.js";
import { DeleteTemplateSheet } from "./delete-template-sheet.js";
import { RenameTemplateSheet } from "./rename-template-sheet.js";
import "./prompts.css";

export interface PromptsSurfaceProps {
  /** The template the route names, if any. */
  templateId?: string | undefined;
  /** The route table's opener. */
  onOpen: (url: string) => void;
  /** A new identity each time the route asks for the New template sheet (#1379). */
  createRequest?: object | undefined;
  /** The step the route says the template was opened from (#1380). */
  fromStep?: PromptStep | undefined;
}

export function PromptsSurface({ templateId, onOpen, createRequest, fromStep }: PromptsSurfaceProps): JSX.Element {
  const { studio, error } = useTemplateStudio();
  if (!studio)
    return (
      <StateView
        kind="empty"
        title="Prompt templates unavailable"
        body={error ?? "This daemon does not offer prompt template editing, or its catalog has not been read yet."}
      />
    );
  return (
    <Prompts
      studio={studio}
      templateId={templateId}
      onOpen={onOpen}
      createRequest={createRequest}
      fromStep={fromStep}
    />
  );
}

function Prompts({
  studio,
  templateId,
  onOpen,
  createRequest,
  fromStep,
}: { studio: TemplateStudio } & PromptsSurfaceProps): JSX.Element {
  const stepVariables = useStepVariables(fromStep);
  const state = useSyncExternalStore(studio.controller.subscribe, studio.controller.getSnapshot);
  const groups = promptGroups(state.base.assets, state.variants ?? []);
  const rows = [...groups.templates, ...groups.partials, ...groups.variants];
  /** The New template sheet (#1379): open, and from which asset it copies. */
  const [sheet, setSheet] = useState<{ from?: string } | undefined>(undefined);
  /** The Delete sheet (#1378), for the saved template it was opened on. */
  const [removing, setRemoving] = useState<{ key: string; id: string } | undefined>(undefined);
  /** The Rename sheet (#1606), for the saved template it was opened on. */
  const [renaming, setRenaming] = useState<{ key: string; id: string } | undefined>(undefined);
  const live = window.orrery.connection.read();
  const deletable =
    live.state === "live" &&
    live.methods?.includes("templates.delete") === true &&
    live.methods.includes("templates.publish");
  const renamable = live.state === "live" && live.methods?.includes("templates.rename") === true;
  // Why New template is unavailable here, or undefined when it can be offered.
  const createReason =
    studio.controller.ports.create === undefined || state.base.createTarget === undefined
      ? (state.base.createRefused ?? "This daemon does not offer new prompt templates.")
      : (state.blocked ??
        state.base.writeReason ??
        (state.edits.length > 0
          ? "Save or discard the open draft first; one prompt template is saved at a time."
          : undefined));
  const creatable = studio.controller.ports.create !== undefined && state.base.createTarget !== undefined;
  useEffect(() => {
    if (createRequest !== undefined && creatable) setSheet({});
  }, [createRequest, creatable]);
  const sheetView =
    sheet !== undefined ? (
      <NewTemplateSheet
        studio={studio}
        from={sheet.from}
        onClose={() => {
          setSheet(undefined);
          if (createRequest !== undefined) onOpen(promptsUrl());
        }}
        onCreated={(id) => {
          setSheet(undefined);
          onOpen(promptsUrl(id));
        }}
      />
    ) : null;
  const newButton = creatable ? (
    <Button
      size="sm"
      onClick={() => setSheet({})}
      disabled={createReason !== undefined}
      {...(createReason !== undefined ? { disabledReason: createReason } : {})}
    >
      New prompt template
    </Button>
  ) : null;
  // The sheet keeps its place whichever body shows, so creating the first template, which
  // swaps the empty state for the list, does not remount it mid-create.
  if (rows.length === 0)
    return (
      <>
        <StateView
          kind="empty"
          title="No prompt templates yet"
          body={
            creatable
              ? "A prompt template is the instruction an agent step sends, written once and used by any step that names it. Create the first one here; it is saved as a Markdown file with front matter in this workspace."
              : "A prompt template is a Markdown file with front matter, under the paths the configuration's templates setting names (templates/ by default). Add one there, then restart the daemon."
          }
          {...(creatable && createReason === undefined
            ? { action: { label: "New prompt template", onClick: () => setSheet({}) } }
            : {})}
        />
        {sheetView}
      </>
    );
  const selected = templateId === undefined ? rows[0] : rows.find((row) => row.id === templateId);
  // A saved template only: a draft has no file to delete, and is discarded in the editor.
  const deleteReason =
    state.edits.length > 0
      ? "Save or discard the open draft first."
      : (state.blocked ?? state.base.writeReason ?? undefined);
  const deleteButton =
    deletable && selected !== undefined && !selected.draft ? (
      <Button
        size="sm"
        tone="ghost"
        onClick={() => setRemoving({ key: selected.key, id: selected.id })}
        disabled={deleteReason !== undefined}
        {...(deleteReason !== undefined ? { disabledReason: deleteReason } : {})}
      >
        {`Delete ${selected.id}`}
      </Button>
    ) : null;
  // Beside Delete, under the same conditions: a saved template, no open draft.
  const renameButton =
    renamable && selected !== undefined && !selected.draft ? (
      <Button
        size="sm"
        tone="ghost"
        onClick={() => setRenaming({ key: selected.key, id: selected.id })}
        disabled={deleteReason !== undefined}
        {...(deleteReason !== undefined ? { disabledReason: deleteReason } : {})}
      >
        {`Rename ${selected.id}`}
      </Button>
    ) : null;
  const renameView =
    renaming !== undefined ? (
      <RenameTemplateSheet
        studio={studio}
        template={renaming}
        onClose={() => setRenaming(undefined)}
        onRenamed={(id) => {
          setRenaming(undefined);
          onOpen(promptsUrl(id));
        }}
      />
    ) : null;
  const deleteView =
    removing !== undefined ? (
      <DeleteTemplateSheet
        studio={studio}
        template={removing}
        onClose={() => setRemoving(undefined)}
        onDeleted={() => {
          setRemoving(undefined);
          onOpen(promptsUrl());
        }}
      />
    ) : null;
  const choose = (row: PromptRow) => {
    // A draft variant has no saved id to route to yet; it is selected through the editor.
    if (row.key !== selected?.key) onOpen(promptsUrl(row.id));
  };
  return (
    <>
      <div className="orrery-prompts">
        <nav className="orrery-prompts__list" aria-label="Prompt templates">
          {(newButton !== null || renameButton !== null || deleteButton !== null) && (
            <div className="orrery-prompts__actions">
              {newButton}
              {renameButton}
              {deleteButton}
            </div>
          )}
          <Group title="Prompt templates" rows={groups.templates} selected={selected?.key} onChoose={choose} />
          <Group
            title="Partials"
            note="Included by exact id inside other templates."
            rows={groups.partials}
            selected={selected?.key}
            onChoose={choose}
          />
          <Group
            title="Pack variants"
            note="pack/id replaces id for a run that names the pack."
            rows={groups.variants}
            selected={selected?.key}
            onChoose={choose}
          />
        </nav>
        <div className="orrery-prompts__editor">
          {selected === undefined ? (
            <StateView
              kind="empty"
              title={`No prompt template ${templateId ?? ""}`}
              body="This link names a prompt template the catalog does not have. It may have been renamed or removed. Choose one from the list."
              action={{ label: "Show all prompt templates", onClick: () => onOpen(promptsUrl()) }}
            />
          ) : (
            <TemplateStudioSurface
              selection={selected.key}
              {...(fromStep && stepVariables ? { fromStep: { ...fromStep, variables: stepVariables } } : {})}
              onSelect={(key) => {
                const row = rows.find((entry) => entry.key === key);
                if (row) choose(row);
              }}
            />
          )}
        </div>
      </div>
      {sheetView}
      {renameView}
      {deleteView}
    </>
  );
}

function Group({
  title,
  note,
  rows,
  selected,
  onChoose,
}: {
  title: string;
  note?: string;
  rows: readonly PromptRow[];
  selected: string | undefined;
  onChoose: (row: PromptRow) => void;
}): JSX.Element | null {
  if (rows.length === 0) return null;
  return (
    <section className="orrery-prompts__group" aria-label={title}>
      <Text style="label-strong" as="h2" className="orrery-prompts__group-title">
        {title}
      </Text>
      {note !== undefined && <Text style="caption">{note}</Text>}
      <ul className="orrery-tree orrery-prompts__rows">
        {rows.map((row) => (
          <li key={row.key}>
            <button
              type="button"
              className={`orrery-tree-row orrery-prompts__row${row.key === selected ? " orrery-tree-row--selected" : ""}`}
              aria-current={row.key === selected ? "page" : undefined}
              title={row.usedBy.length ? `Used by ${row.usedBy.join(", ")}` : "Not used by any step"}
              onClick={() => onChoose(row)}
            >
              <span className={`orrery-tree-row__name ${textClass("mono-body")}`}>{row.id}</span>
              <span className={`orrery-tree-row__meta ${textClass("caption")}`}>
                {row.draft ? "draft" : row.usedBy.length ? `used by ${row.usedBy.length}` : "unused"}
              </span>
            </button>
          </li>
        ))}
      </ul>
    </section>
  );
}
