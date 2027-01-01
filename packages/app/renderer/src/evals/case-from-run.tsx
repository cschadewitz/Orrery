/**
 * A finished run as an eval case (#2476): which suite it goes in. Choosing one opens that suite's
 * editor with the case in the draft, where nothing is saved until the person saves it.
 *
 * Only suites that test the run's own workflow are offered, since a case is that workflow's inputs.
 */
import { useState, type JSX } from "react";
import type { EvalSuiteDocument, ProtocolError } from "@orrery/protocol";
import { useAnnounce } from "../a11y/announce-context.js";
import { evalsEditUrl, runUrl } from "../route-table.js";
import { Button, MachineText, ObjectId, StateView, textClass } from "../ui/index.js";
import { refusalWords } from "./evals-model.js";
import type { EvalAccess } from "./evals-surface.js";
import { draftKey, isDirty, useSuiteDrafts, type SuiteDraft } from "./suite-drafts.js";
import { useFocusOnOpen } from "./suite-fields.js";
import { entryOf, newSuite, withCase } from "./suite-model.js";
import { useRunCase, useSuiteActs, useSuites } from "./use-evals.js";

/** A draft that is being saved is not added to: what is saved has to be what the person saw. */
const SAVING: ProtocolError = {
  code: "EVAL_INVALID",
  message: "a save of that suite has not been settled. Open the suite and look at it first",
};

export interface CaseFromRunProps {
  runId: string;
  access: EvalAccess;
  onOpen: (url: string) => void;
}

export function CaseFromRun({ runId, access, onOpen }: CaseFromRunProps): JSX.Element {
  const drafts = useSuiteDrafts();
  const made = useRunCase(runId, access.live);
  const suites = useSuites(access.live);
  const acts = useSuiteActs();
  const announce = useAnnounce();
  const [busy, setBusy] = useState(false);
  const [refused, setRefused] = useState<ProtocolError | undefined>(undefined);
  const title = useFocusOnOpen<HTMLHeadingElement>();
  const failed =
    made.state.phase === "error" ? made.state.error : suites.state.phase === "error" ? suites.state.error : undefined;

  if (failed !== undefined) {
    return (
      <div className="orrery-evals__missing">
        <StateView
          kind="error"
          title="This run cannot become a case"
          body={failed.message}
          action={{ label: "Open the run", onClick: () => onOpen(runUrl(runId)) }}
        />
      </div>
    );
  }
  if (made.state.phase !== "ready" || suites.state.phase !== "ready") {
    return (
      <div className="orrery-evals__missing">
        {access.live ? (
          <StateView kind="loading" title="Reading the run" />
        ) : (
          <StateView kind="disconnected" title="No daemon is answering" body="The run is read when it answers." />
        )}
      </div>
    );
  }

  const { workflow } = made.state.value;
  const fitting = suites.state.value.suites.flatMap(({ file, suite }) =>
    suite !== undefined && "workflow" in suite.target && suite.target.workflow === workflow.id
      ? [{ file, name: suite.name ?? suite.id }]
      : [],
  );
  const unsaved = drafts.get(draftKey(undefined));
  const adding = isDirty(unsaved);
  const other = adding && entryOf(unsaved?.doc["target"])["workflow"] !== workflow.id;

  /** Put the case in a draft, made for that draft so its id and graders are not there already. */
  const put = async (file: string | undefined, start: () => Promise<SuiteDraft | undefined>): Promise<void> => {
    setBusy(true);
    setRefused(undefined);
    const draft = await start();
    if (draft?.sent !== undefined) {
      setBusy(false);
      setRefused(SAVING);
      announce(refusalWords("No case was made", SAVING));
      return;
    }
    const answer = draft && (await acts.caseFor(runId, draft.doc));
    setBusy(false);
    if (draft === undefined || answer === undefined) return;
    if (!answer.ok) {
      setRefused(answer.error);
      announce(refusalWords("No case was made", answer.error));
      return;
    }
    const { case: item, missing, notes } = answer.result;
    const added = withCase(draft.doc, item);
    const caseId = String(entryOf((added.doc["cases"] as unknown[])[added.at])["id"]);
    drafts.update(draftKey(file), () => ({ ...draft, doc: added.doc, arrived: { caseId, runId, missing, notes } }));
    announce(`Added the case ${caseId}. It is not saved yet.`);
    onOpen(evalsEditUrl(file === undefined ? { create: true } : { file }));
  };
  const existing = (file: string) => async (): Promise<SuiteDraft | undefined> => {
    const held = drafts.get(draftKey(file));
    if (held !== undefined && isDirty(held)) return held;
    const answer = await acts.read(file);
    if (answer === undefined) return undefined;
    if (!answer.ok) {
      setRefused(answer.error);
      announce(refusalWords("No case was made", answer.error));
      return undefined;
    }
    const { document, revision } = answer.result;
    return { base: document, revision, doc: document };
  };
  const fresh = (): Promise<SuiteDraft> => {
    if (adding && unsaved !== undefined) return Promise.resolve(unsaved);
    const base = newSuite();
    const doc: EvalSuiteDocument = { ...base, target: { workflow: workflow.id } };
    return Promise.resolve({ base, revision: null, doc });
  };
  const disabled = busy || access.blocked !== undefined;
  const why = access.blocked === undefined ? {} : { disabledReason: access.blocked };

  return (
    <section className="orrery-evals__page orrery-evals__form" aria-label="Make an eval case">
      <h1 ref={title} tabIndex={-1} className={textClass("title")}>
        Make an eval case
      </h1>
      <p className={`orrery-evals__prose ${textClass("body")}`}>
        {"The case is given what the run "}
        <ObjectId id={runId} kind="run" />
        {" of "}
        <MachineText text={workflow.id} />
        {" was given. Choose the suite it goes in. Nothing is saved until you save the suite."}
      </p>
      {refused !== undefined && (
        <p className={`orrery-evals__refusal ${textClass("label")}`}>{refusalWords("No case was made", refused)}</p>
      )}
      <ul className="orrery-evals__choices" aria-label="Suites that test this workflow">
        {fitting.map(({ file, name }) => (
          <li key={file}>
            <Button disabled={disabled} {...why} onClick={() => void put(file, existing(file))}>
              {`Add it to ${name}`}
            </Button>
          </li>
        ))}
        <li>
          <Button
            disabled={disabled || other}
            {...(other ? { disabledReason: "The new suite you have not saved tests something else" } : why)}
            onClick={() => void put(undefined, fresh)}
          >
            {adding ? "Add it to the new suite you have not saved" : "Start a new suite with it"}
          </Button>
        </li>
      </ul>
      {other && (
        <p className={textClass("caption")}>
          You have a new suite that is not saved and tests something else. Save or discard it to start another.
        </p>
      )}
      <div className="orrery-evals__actions">
        <Button tone="ghost" onClick={() => onOpen(runUrl(runId))}>
          Back to the run
        </Button>
      </div>
    </section>
  );
}
