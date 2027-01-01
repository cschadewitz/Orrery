/**
 * Making an eval suite, or changing one (#2476), in the place of the suites and their experiments.
 *
 * The form is a view of a file somebody may also write by hand, so each field says its key, what is
 * wrong is said beside the field it is about, and a save changes only what the person changed. The
 * draft is checked as it is typed (`evals.suites.check`), so there is no Validate: how many trials
 * it comes to, and whether they could tell the versions apart, stand at the top the whole time.
 *
 * **A draft may be saved before it can run**, as a file may be: the suites list says what is still
 * wrong. Only what is not a suite at all cannot be saved. **A refused save keeps the draft**, and
 * when the file was changed by somebody else, Reload puts the person's changes on what it says now.
 * **A save whose answer was lost is not a refused one**: the file is read again, and what is said is
 * what it holds.
 */
import { useCallback, useEffect, useRef, useState, type JSX, type ReactNode } from "react";
import type { EvalProblemView, ProtocolError } from "@orrery/protocol";
import { useAnnounce } from "../a11y/announce-context.js";
import { DraftBar } from "../config/draft-bar.js";
import { evalsEditUrl, evalsUrl, runUrl } from "../route-table.js";
import { Button, MachineText, StateView, Text, counted, textClass } from "../ui/index.js";
import { deriveWorkflowId } from "../workflow/new-workflow.js";
import { refusalIssues, refusalWords, settlesAct, trialsWords } from "./evals-model.js";
import type { EvalAccess } from "./evals-surface.js";
import { Sentence } from "./problem-list.js";
import {
  draftKey,
  isDirty,
  savedDraft,
  settled,
  useSuiteDrafts,
  type ArrivedCase,
  type SentSave,
  type SuiteDraft,
} from "./suite-drafts.js";
import { Leftover, TypedField, useFocusOnOpen } from "./suite-fields.js";
import {
  changesBetween,
  comparisonNote,
  entryOf,
  inOrder,
  listOf,
  mergeDraft,
  newSuite,
  problemsOf,
  questionsOf,
  same,
  setIn,
  stillAbout,
  textOf,
  trialsOf,
  type Doc,
} from "./suite-model.js";
import {
  AnswerFields,
  CasesPart,
  GradersPart,
  RunPart,
  TargetPart,
  VersionsPart,
  type PartProps,
} from "./suite-parts.js";
import { useSuiteActs, useSuiteCheck, useSuiteChoices, useSuiteFile } from "./use-evals.js";

export interface SuiteEditorProps {
  /** The file in `evals/`, or nothing for a new suite. */
  file: string | undefined;
  access: EvalAccess;
  onOpen: (url: string) => void;
}

const RELOAD = "Reload puts your changes on what it says now.";
const UNKNOWN = "It is not known whether this was saved.";
const isGone = (error: ProtocolError): boolean =>
  (error.details as { reason?: unknown } | undefined)?.reason === "missing";
const stemOf = (file: string): string => file.replace(/\.[^.]+$/, "");
const emptyDraft = (): SuiteDraft => {
  const doc = newSuite();
  return { base: doc, revision: null, doc };
};

/** What the last save or reload came to, about the draft it was. */
interface Outcome {
  doc: Doc;
  conflict?: string;
  refusal?: string;
  issues?: readonly EvalProblemView[];
}

export function SuiteEditor({ file, access, onOpen }: SuiteEditorProps): JSX.Element {
  const drafts = useSuiteDrafts();
  const key = draftKey(file);
  const draft = drafts.get(key);
  const { update } = drafts;
  const read = useSuiteFile(file, access.live);
  const choices = useSuiteChoices(access.live);

  /* The file as it was read is the draft, until the person changes something: from then on only a
     reload they ask for may touch it. */
  const answer = read.state.phase === "ready" ? read.state.value : undefined;
  useEffect(() => {
    if (file === undefined) update(key, (before) => before ?? emptyDraft());
    else if (answer !== undefined) {
      update(key, (before) =>
        before !== undefined && (isDirty(before) || before.revision === answer.revision)
          ? before
          : { base: answer.document, revision: answer.revision, doc: answer.document },
      );
    }
  }, [answer, file, key, update]);

  if (draft !== undefined && choices.state.phase === "ready") {
    return (
      <SuiteForm
        key={key}
        file={file}
        draft={draft}
        change={(next) => update(key, (before) => (before === undefined ? before : next(before)))}
        moveTo={(to, next) => drafts.move(key, to, next)}
        reread={read.reload}
        choices={choices.state.value}
        binding={choices.state.binding}
        access={access}
        onOpen={onOpen}
      />
    );
  }
  const failed: ProtocolError | undefined =
    read.state.phase === "error" ? read.state.error : choices.state.phase === "error" ? choices.state.error : undefined;
  return (
    <div className="orrery-evals__missing">
      {failed !== undefined ? (
        <StateView
          kind="error"
          title={file === undefined ? "A suite cannot be made here" : `Could not open ${file}`}
          body={failed.message}
          action={{ label: "Back to the suites", onClick: () => onOpen(evalsUrl()) }}
        />
      ) : access.live ? (
        <StateView kind="loading" title="Reading the suite" />
      ) : (
        <StateView kind="disconnected" title="No daemon is answering" body="The suite is read when it answers." />
      )}
    </div>
  );
}

function SuiteForm({
  file,
  draft,
  change,
  moveTo,
  reread,
  choices,
  binding,
  access,
  onOpen,
}: {
  file: string | undefined;
  draft: SuiteDraft;
  change: (next: (before: SuiteDraft) => SuiteDraft) => void;
  moveTo: (key: string, next: (before: SuiteDraft) => SuiteDraft) => void;
  reread: () => void;
  choices: PartProps["choices"];
  binding: string;
  access: EvalAccess;
  onOpen: (url: string) => void;
}): JSX.Element {
  const { doc } = draft;
  const announce = useAnnounce();
  const acts = useSuiteActs();
  /* A file that has gone is saved as a new one, under the name it had. */
  const check = useSuiteCheck(doc, file, access.live);
  const [reading, setReading] = useState(false);
  const sent = draft.sent;
  const lost = sent !== undefined && !sent.sending;
  const busy = reading || sent?.sending === true;
  /* An answer may find the person elsewhere: the draft takes it, and nothing is said or opened. */
  const mounted = useRef(true);
  useEffect(() => {
    mounted.current = true;
    return () => {
      mounted.current = false;
    };
  }, []);
  const [outcome, setOutcome] = useState<Outcome | undefined>(undefined);
  const [note, setNote] = useState<string | undefined>(undefined);
  const [openCase, setOpenCase] = useState<number | undefined>(() => {
    const cases = listOf(doc["cases"]);
    const arrived = cases.findIndex((item) => entryOf(item)["id"] === draft.arrived?.caseId);
    return arrived !== -1 ? arrived : file === undefined ? 0 : undefined;
  });
  const title = useFocusOnOpen<HTMLHeadingElement>();

  const edit = useCallback<PartProps["edit"]>(
    (next) => change((before) => ({ ...before, doc: next(before.doc) })),
    [change],
  );

  const result = check.answer?.result;
  const problems = [
    ...(outcome?.issues === undefined ? [] : stillAbout(outcome.issues, outcome.doc, doc)),
    ...(check.answer === undefined ? [] : stillAbout(check.answer.result.problems, check.answer.document, doc)),
  ].filter((one, at, all) => all.findIndex((other) => other.path === one.path && other.message === one.message) === at);
  const offers = result?.workflows ?? [];
  const parts = problemsOf(problems);
  const shared = { doc, edit, choices, offers };
  const trials = trialsOf(doc);
  const cannot = comparisonNote(doc, result?.canCompare);
  const changes = changesBetween(draft.base, doc);
  /* A check is a moment behind the typing. One that has not answered for this draft decides nothing. */
  const whole = check.answer?.document === doc ? check.answer.result.savable : true;
  const name = textOf(doc["name"]);
  const id = textOf(doc["id"]);
  const problemCount = problems.length + (result?.omittedProblems ?? 0);

  /** `document` is in the file, and it is what `was` sent. */
  const saved = (was: SentSave, key: string, document: Doc, revision: string, words: string): void => {
    const next = (before: SuiteDraft): SuiteDraft => savedDraft(before, was.doc, document, revision);
    if (file === undefined) moveTo(key, next);
    else change(next);
    if (!mounted.current) return;
    setOutcome(undefined);
    setNote(words);
    announce(words);
    if (file === undefined) onOpen(evalsEditUrl({ file: was.file }));
  };

  const save = async (): Promise<void> => {
    const target = file ?? `${id}.yaml`;
    const document = draft.revision === null ? inOrder(doc) : doc;
    const sending: SentSave = { file: target, doc: document, sending: true };
    const key = draftKey(target);
    setNote(undefined);
    setOutcome(undefined);
    change((before) => ({ ...before, sent: sending }));
    const answer = await acts.save({ file: target, expectedRevision: draft.revision, document }, binding);
    if (answer.ok) {
      saved(sending, key, answer.result.document, answer.result.revision, `Saved to evals/${target}.`);
      return;
    }
    const { error } = answer;
    if (!settlesAct(error)) {
      /* The file is looked at below, now or when the daemon answers again. */
      change((before) => ({ ...before, sent: { ...sending, sending: false, lost: error } }));
      return;
    }
    change(settled);
    if (!mounted.current) return;
    if (error.code === "REVISION_STALE" && file !== undefined) {
      setOutcome({ doc, conflict: RELOAD });
      announce(`${refusalWords("Nothing was saved", error)}. Your changes are still here.`);
      return;
    }
    const refusal = refusalWords("Nothing was saved", error);
    setOutcome({ doc, refusal, issues: refusalIssues(error).filter(({ path }) => path !== "") });
    announce(refusal);
  };

  /** What became of a save whose answer was lost: only the file can say. */
  const look = async (was: SentSave): Promise<void> => {
    const key = draftKey(was.file);
    const where = `evals/${was.file}`;
    setReading(true);
    const answer = await acts.read(was.file);
    if (!mounted.current) return;
    setReading(false);
    if (answer === undefined) return;
    const because = `The answer to the save was lost (${(was.lost?.message ?? "no answer came").replace(/\.$/, "")}), so the file was read again.`;
    if (answer.ok && same(answer.result.document, was.doc)) {
      const { document, revision } = answer.result;
      saved(was, key, document, revision, `${because} Your changes are in ${where}: it was saved.`);
      return;
    }
    if (!answer.ok && !isGone(answer.error)) {
      announce(UNKNOWN);
      return;
    }
    let words: string;
    if (!answer.ok) {
      change((before) => ({ ...settled(before), ...(file === undefined ? {} : { base: {}, revision: null }) }));
      words = `${because} ${where} is not there. Saving makes it from what is here.`;
    } else if (answer.result.revision === draft.revision) {
      change(settled);
      words = `${because} ${where} is as it was before, without your changes. What you typed is still here: save again.`;
    } else if (file === undefined) {
      change(settled);
      words = `${because} There is a ${where}, and it is not what you have here. Look at it in the suites, or choose another id.`;
    } else {
      change(settled);
      setOutcome({ doc, conflict: RELOAD });
      words = `${because} ${where} is neither what it was nor what you sent, so someone else changed it. Your changes are still here.`;
    }
    setNote(words);
    announce(words);
  };
  /* Once when an answer is lost, and once more each time the daemon answers again. */
  const looking = useRef(look);
  looking.current = look;
  const lostSave = useRef(sent);
  lostSave.current = sent;
  useEffect(() => {
    if (lost && access.live && lostSave.current !== undefined) void looking.current(lostSave.current);
  }, [lost, access.live]);

  const reload = async (): Promise<void> => {
    if (file === undefined) return;
    setReading(true);
    const answer = await acts.read(file);
    setReading(false);
    if (answer === undefined) return;
    if (!answer.ok) {
      const gone = isGone(answer.error);
      if (gone) change((before) => ({ ...before, base: {}, revision: null }));
      const words = gone
        ? `evals/${file} is no longer there. Saving makes it again from what is here.`
        : refusalWords("The file could not be read", answer.error);
      setOutcome(gone ? undefined : { doc, refusal: words });
      setNote(gone ? words : undefined);
      announce(words);
      return;
    }
    const { document, revision } = answer.result;
    const merged = mergeDraft(draft.base, doc, document);
    change((before) => ({
      ...before,
      base: document,
      revision,
      doc: mergeDraft(before.base, before.doc, document).doc,
    }));
    const words = same(merged.doc, document)
      ? "The file already says what you have here. There is nothing to save."
      : merged.clashes.length === 0
        ? "This is the file as it is now, with your changes on it. Nothing is saved yet."
        : `This is the file as it is now, with your changes on it. You and someone else both changed ${merged.clashes.join(", ")}: yours is what is here. Nothing is saved yet.`;
    setOutcome(undefined);
    setNote(words);
    announce(words);
  };

  const discard = (): void => {
    setOutcome(undefined);
    setNote(undefined);
    if (file === undefined) change(emptyDraft);
    else {
      change(({ base, revision }) => ({ base, revision, doc: base }));
      /* The file may have moved on since, and there is nothing here to keep it from being shown. */
      reread();
    }
    announce("Your changes were discarded.");
  };

  const target = <TargetPart {...shared} problems={parts.within(["target"])} />;
  const versions = <VersionsPart {...shared} problems={parts.within(["variants"])} />;
  const cases = <CasesPart {...shared} problems={parts.within(["cases"])} open={openCase} onOpen={setOpenCase} />;
  const graders = <GradersPart {...shared} problems={parts.within(["graders"])} />;
  const answerProblems = parts.within(["answers"]);
  const questions = questionsOf(offers);
  const answers = (questions.length > 0 || doc["answers"] !== undefined || answerProblems.length > 0) && (
    <Part
      title="Answers"
      about="What to answer when a trial reaches one of the workflow's own questions. Without an answer, the trial stops there."
    >
      <AnswerFields
        questions={questions}
        answers={entryOf(doc["answers"])}
        path={["answers"]}
        problems={answerProblems}
        none="No answer"
        edit={edit}
      />
    </Part>
  );
  const run = (
    <RunPart
      doc={doc}
      edit={edit}
      problems={[...parts.within(["repeats"]), ...parts.within(["workspace"]), ...parts.within(["limits"])]}
    />
  );
  /* An id that is not the file's name is the one that has to change, and only then can it. */
  const idError = parts.take(["id"]);
  const idOpen = draft.revision === null ? file === undefined : id !== stemOf(file ?? "");
  const nameError = parts.take(["name"]);
  const aboutError = parts.take(["description"]);
  const warnings =
    check.answer === undefined ? [] : stillAbout(check.answer.result.warnings, check.answer.document, doc);

  return (
    <section className="orrery-evals__editor" aria-label={file === undefined ? "New suite" : "Edit a suite"}>
      <div className="orrery-evals__page orrery-evals__form">
        <div className="orrery-evals__title">
          <h1 ref={title} tabIndex={-1} className={textClass("title")}>
            {file === undefined ? "New suite" : `Edit ${name || id || file}`}
          </h1>
          <span className="orrery-spacer" />
          <Button
            onClick={() =>
              onOpen(file === undefined || id === "" ? evalsUrl() : evalsUrl(textOf(draft.base["id"]) || id))
            }
          >
            {file === undefined ? "Back to the suites" : "Open the suite"}
          </Button>
        </div>
        {file !== undefined && (
          <p className={`orrery-evals__facts ${textClass("caption")}`}>
            <MachineText text={`evals/${file}`} />
          </p>
        )}
        <p className={textClass("body-strong")}>
          {trials === undefined
            ? "How many trials this comes to is not known until its repeats are a number."
            : trialsWords(trials)}
        </p>
        {cannot !== undefined && <p className={`orrery-evals__notice ${textClass("label")}`}>{cannot}</p>}
        {check.error !== undefined && (
          <p className={`orrery-evals__refusal ${textClass("label")}`}>
            {refusalWords("This could not be checked", check.error)}
          </p>
        )}
        {outcome?.refusal !== undefined && (
          <p className={`orrery-evals__refusal ${textClass("label")}`}>
            {`${outcome.refusal.replace(/\.$/, "")}. What you typed is still here.`}
          </p>
        )}
        {lost && (
          <div className="orrery-evals__notice orrery-evals__arrived">
            <p className={textClass("label")}>
              {`${UNKNOWN} What you typed is still here, and the file is read again before anything else is saved.`}
            </p>
            {sent.lost !== undefined && <p className={textClass("caption")}>{sent.lost.message}</p>}
            <div className="orrery-evals__actions">
              <Button
                size="sm"
                disabled={reading || !access.live}
                {...(access.live ? {} : { disabledReason: "No daemon is answering" })}
                onClick={() => void look(sent)}
              >
                {reading ? "Looking…" : "Look again"}
              </Button>
            </div>
          </div>
        )}
        {note !== undefined && <p className={`orrery-evals__notice ${textClass("label")}`}>{note}</p>}
        {draft.arrived !== undefined && (
          <Arrived
            arrived={draft.arrived}
            onOpen={onOpen}
            onDone={() => {
              change(({ arrived: _arrived, ...rest }) => rest);
              queueMicrotask(() => title.current?.focus());
            }}
          />
        )}
        <Leftover problems={parts.rest()} />

        <Part title="About">
          <TypedField
            label="Name"
            path={["name"]}
            error={nameError}
            value={doc["name"]}
            onChange={(value) =>
              change((before) => {
                const next = setIn(before.doc, ["name"], value);
                const follows = file === undefined && before.idTyped !== true;
                return {
                  ...before,
                  doc: follows
                    ? { ...next, id: deriveWorkflowId(textOf(value)).slice(0, 64).replace(/-+$/, "") }
                    : next,
                };
              })
            }
          />
          <TypedField
            label="Id"
            path={["id"]}
            error={idError}
            help={idOpen ? "The file is named after it." : "The file is named after it, so it stays."}
            value={doc["id"]}
            keep
            readOnly={!idOpen}
            onChange={(value) => change((before) => ({ ...before, idTyped: true, doc: { ...before.doc, id: value } }))}
          />
          <TypedField
            label="Description"
            path={["description"]}
            error={aboutError}
            value={doc["description"]}
            rows={2}
            onChange={(value) => edit((before) => setIn(before, ["description"], value))}
          />
        </Part>
        <Part title="What is tested">{target}</Part>
        <Part
          title="Versions"
          about="Each case runs with every version. The first is the one the others are compared with."
        >
          {versions}
        </Part>
        <Part title="Cases" about="What each trial is given, and what should come of it.">
          {cases}
        </Part>
        <Part title="Graders" about="How each finished trial of every case is marked.">
          {graders}
        </Part>
        {answers}
        <Part title="How it runs">{run}</Part>
        {warnings.length > 0 && (
          <Part title="Worth a look">
            <ul className="orrery-evals__problems" aria-label="Warnings">
              {warnings.map((warning, at) => (
                <li key={at} className={textClass("label")}>
                  <span className={`orrery-evals__path ${textClass("mono-id")}`}>{warning.path}</span>
                  <span>
                    <Sentence text={warning.message} />
                  </span>
                </li>
              ))}
            </ul>
          </Part>
        )}
      </div>
      {(changes > 0 || outcome?.conflict !== undefined) && (
        <DraftBar
          label="Unsaved changes to the suite"
          changes={changes}
          busy={busy}
          {...(outcome?.conflict === undefined ? {} : { conflict: outcome.conflict })}
          {...(problemCount === 0
            ? trials === undefined
              ? {}
              : { message: trialsWords(trials) }
            : {
                message: whole
                  ? `${counted(problemCount, "problem")} to put right before it can run.`
                  : `${counted(problemCount, "problem")} to put right before it can be saved.`,
              })}
          {...(access.blocked !== undefined
            ? { disabledReason: access.blocked }
            : lost
              ? { disabledReason: UNKNOWN }
              : whole
                ? {}
                : { disabledReason: "This is not a whole suite yet" })}
          returnFocus={() => title.current}
          onSave={() => void save()}
          onDiscard={discard}
          onReload={() => void reload()}
        />
      )}
    </section>
  );
}

function Part({ title, about, children }: { title: string; about?: string; children: ReactNode }): JSX.Element {
  return (
    <section className="orrery-evals__part" aria-label={title}>
      <Text style="heading" as="h2">
        {title}
      </Text>
      {about !== undefined && <p className={`orrery-evals__prose ${textClass("caption")}`}>{about}</p>}
      {children}
    </section>
  );
}

/** Where a case came from, and what the run was given that it does not hold. */
function Arrived({
  arrived,
  onOpen,
  onDone,
}: {
  arrived: ArrivedCase;
  onOpen: (url: string) => void;
  onDone: () => void;
}): JSX.Element {
  const { caseId, runId, missing, notes } = arrived;
  return (
    <div className="orrery-evals__notice orrery-evals__arrived">
      <p className={textClass("label")}>
        {"The case "}
        <MachineText text={caseId} />
        {" was made from a run. Look it over, then save."}
      </p>
      {missing.length > 0 && (
        <>
          <p className={textClass("label-strong")}>The run was given these, and the case does not have them:</p>
          <ul className="orrery-evals__problems" aria-label="Not in the case">
            {missing.map((one) => (
              <li key={one.name}>
                <MachineText text={one.name} />
                <span className={textClass("label")}>
                  <Sentence text={one.message} />
                </span>
              </li>
            ))}
          </ul>
        </>
      )}
      {notes.map((note) => (
        <p key={note} className={textClass("label")}>
          <Sentence text={note} />
        </p>
      ))}
      <div className="orrery-evals__actions">
        <Button size="sm" onClick={() => onOpen(runUrl(runId))}>
          Open the run
        </Button>
        <Button size="sm" tone="ghost" onClick={onDone}>
          Hide this
        </Button>
      </div>
    </div>
  );
}
