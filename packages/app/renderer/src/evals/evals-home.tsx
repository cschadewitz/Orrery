/**
 * The suites, and the experiments run from them (#2475).
 *
 * The list on the left is "All experiments" and then each suite file. It is a `map` and not a
 * `VirtualList`: suites are files somebody wrote, a handful. The experiments are the daemon's whole
 * history, so they are one, newest first, a page at a time. A suite that cannot run is still
 * listed, with what is wrong and where in the file, because a file that quietly went missing from
 * a list is how a typo is not found. Starting one is asked about in place (`start-review.tsx`).
 */
import { useCallback, useEffect, useMemo, useRef, useState, type JSX } from "react";
import type { EvalExperimentSummaryView, EvalSuiteView } from "@orrery/protocol";
import { PaneSplitter } from "../chrome/pane-splitter.js";
import { useKeyboard } from "../keyboard-context.js";
import { VirtualList } from "../list/index.js";
import { evalUrl, evalsEditUrl, evalsUrl } from "../route-table.js";
import {
  Button,
  MachineText,
  ObjectId,
  StateView,
  Text,
  Time,
  counted,
  textClass,
  useIdTails,
  unit,
} from "../ui/index.js";
import { EVAL_EXPERIMENT_PRESENTATION } from "@orrery/design";
import { ExperimentMark } from "./eval-mark.js";
import {
  canStart,
  experimentMark,
  otherCounts,
  passedWords,
  progressWords,
  suiteTitle,
  targetWords,
  trialsWords,
} from "./evals-model.js";
import type { EvalAccess } from "./evals-surface.js";
import { ProblemList } from "./problem-list.js";
import { StartReview } from "./start-review.js";
import { draftKey, isDirty, useSuiteDrafts } from "./suite-drafts.js";
import { textOf } from "./suite-model.js";
import { useExperiments, useSuites } from "./use-evals.js";

export interface EvalsHomeProps {
  /** The suite a link named. */
  suiteId: string | undefined;
  access: EvalAccess;
  onOpen: (url: string) => void;
}

export function EvalsHome({ suiteId, access, onOpen }: EvalsHomeProps): JSX.Element {
  const { live } = access;
  const feed = useSuites(live);
  const suites = useMemo(() => (feed.state.phase === "ready" ? feed.state.value.suites : []), [feed.state]);
  /* A file that does not read as a suite has no id, so no link can name it: choosing one is local. */
  const [file, setFile] = useState<string | undefined>(undefined);
  useEffect(() => setFile(undefined), [suiteId]);
  const all = suiteId === undefined && file === undefined;
  const chosen = all
    ? undefined
    : suites.find((view) => (file === undefined ? view.suite?.id === suiteId : view.file === file));
  const selectedSuite = file === undefined ? suiteId : undefined;
  /* A daemon's restart puts the person back on the first surface, so what they had not saved is said here. */
  const drafts = useSuiteDrafts();
  const unsaved = (of: string | undefined): boolean => access.edit && isDirty(drafts.get(draftKey(of)));
  const fresh = unsaved(undefined) ? drafts.get(draftKey(undefined)) : undefined;
  const [starting, setStarting] = useState(false);
  useEffect(() => setStarting(false), [suiteId, file]);
  const startRef = useRef<HTMLButtonElement>(null);
  const closeReview = useCallback(() => {
    setStarting(false);
    queueMicrotask(() => startRef.current?.focus());
  }, []);

  return (
    <div className="orrery-evals">
      <nav className="orrery-evals__list" aria-label="Eval suites">
        <div className="orrery-evals__list-head">
          <Text style="heading" as="h2">
            Suites
          </Text>
          <div className="orrery-evals__actions">
            {/* No push says a file changed, so this is how an edit is seen. */}
            <Button
              tone="ghost"
              size="sm"
              onClick={feed.reload}
              disabled={!live}
              {...(access.blocked === undefined ? {} : { disabledReason: access.blocked })}
            >
              Read again
            </Button>
            {access.edit && (
              <Button size="sm" onClick={() => onOpen(evalsEditUrl({ create: true }))}>
                New suite…
              </Button>
            )}
          </div>
        </div>
        <ul className="orrery-evals__rows">
          <li>
            <SuiteRow
              label="All experiments"
              selected={all}
              onSelect={() => {
                setFile(undefined);
                onOpen(evalsUrl());
              }}
            />
          </li>
          {fresh !== undefined && (
            <li>
              <SuiteRow
                label={textOf(fresh.doc["name"]) || "New suite"}
                note="Not saved"
                selected={false}
                onSelect={() => onOpen(evalsEditUrl({ create: true }))}
              />
            </li>
          )}
          {suites.map((view) => (
            <li key={view.file}>
              <SuiteRow
                label={view.suite?.name ?? view.suite?.id ?? view.file}
                {...(unsaved(view.file) ? { note: "Not saved" } : canStart(view) ? {} : { note: "Cannot run" })}
                selected={view === chosen}
                onSelect={() => {
                  if (view.suite === undefined) setFile(view.file);
                  else {
                    setFile(undefined);
                    onOpen(evalsUrl(view.suite.id));
                  }
                }}
              />
            </li>
          ))}
        </ul>
        {feed.state.phase === "loading" && live && (
          <p className={`orrery-evals__aside ${textClass("caption")}`}>Reading the suites…</p>
        )}
        {feed.state.phase === "error" && (
          <p className={`orrery-evals__aside orrery-evals__refusal ${textClass("caption")}`}>
            {`Could not read the suites: ${feed.state.error.message}`}
          </p>
        )}
        {feed.state.phase === "ready" && suites.length === 0 && (
          <p className={`orrery-evals__aside ${textClass("caption")}`}>
            No suites here. A suite is a YAML file in this workspace's <MachineText text="evals/" /> folder.
          </p>
        )}
      </nav>
      <PaneSplitter boundary="evals-list" label="Resize the suites list" />
      <div className="orrery-evals__detail">
        {starting && chosen?.suite !== undefined ? (
          <StartReview
            key={chosen.suite.id}
            suiteId={chosen.suite.id}
            access={access}
            onCancel={closeReview}
            onStarted={(experimentId) => onOpen(evalUrl(experimentId))}
          />
        ) : (
          <>
            {chosen !== undefined ? (
              <SuiteHead
                view={chosen}
                unsaved={unsaved(chosen.file)}
                access={access}
                startRef={startRef}
                onStart={() => setStarting(true)}
                onEdit={() => onOpen(evalsEditUrl({ file: chosen.file }))}
              />
            ) : (
              suiteId !== undefined &&
              feed.state.phase === "ready" && (
                <header className="orrery-evals__head">
                  <Text style="title" as="h1">
                    {suiteId}
                  </Text>
                  <p className={textClass("label")}>
                    No suite here has this id now. The experiments run from it are still listed.
                  </p>
                </header>
              )
            )}
            {(chosen === undefined || chosen.suite !== undefined) && (
              <Experiments suiteId={selectedSuite} live={live} onOpen={onOpen} />
            )}
          </>
        )}
      </div>
    </div>
  );
}

function SuiteRow({
  label,
  note,
  selected,
  onSelect,
}: {
  label: string;
  note?: string;
  selected: boolean;
  onSelect: () => void;
}): JSX.Element {
  return (
    <button
      type="button"
      className={`orrery-bare orrery-evals__row ${textClass("label")}${selected ? " orrery-evals__row--selected" : ""}`}
      title={label}
      aria-current={selected ? "true" : undefined}
      onClick={onSelect}
    >
      <span className="orrery-evals__row-name">{label}</span>
      {note !== undefined && <span className={`orrery-evals__row-note ${textClass("caption")}`}>{note}</span>}
    </button>
  );
}

/** What a suite is, what a start of it would be, and what stops it. */
function SuiteHead({
  view,
  unsaved,
  access,
  startRef,
  onStart,
  onEdit,
}: {
  view: EvalSuiteView;
  unsaved: boolean;
  access: EvalAccess;
  startRef: React.Ref<HTMLButtonElement>;
  onStart: () => void;
  onEdit: () => void;
}): JSX.Element {
  const { suite } = view;
  return (
    <header className="orrery-evals__head">
      <div className="orrery-evals__title">
        <Text style="title" as="h1">
          {suite?.name ?? suite?.id ?? view.file}
        </Text>
        <span className="orrery-spacer" />
        {access.edit && <Button onClick={onEdit}>Edit</Button>}
        {access.start && canStart(view) && (
          <Button
            ref={startRef}
            tone="primary"
            onClick={onStart}
            disabled={access.blocked !== undefined}
            {...(access.blocked === undefined ? {} : { disabledReason: access.blocked })}
          >
            Start an experiment…
          </Button>
        )}
      </div>
      {unsaved && (
        <p className={`orrery-evals__notice ${textClass("label")}`}>
          You have changes to this suite that are not saved. Edit shows them.
        </p>
      )}
      {suite?.description !== undefined && (
        <p className={`orrery-evals__prose ${textClass("body")}`}>{suite.description}</p>
      )}
      {suite !== undefined && (
        <p className={`orrery-evals__facts ${textClass("caption")}`}>
          {[targetWords(suite.target), trialsWords({ ...suite, variants: suite.variants.length })].join(" · ")}
        </p>
      )}
      <p className={`orrery-evals__facts ${textClass("caption")}`}>
        <MachineText text={`evals/${view.file}`} />
      </p>
      {view.problems.length > 0 && (
        <>
          <p className={textClass("label-strong")}>This suite cannot run until these are put right:</p>
          <ProblemList label="Problems" problems={view.problems} />
        </>
      )}
      {view.warnings.length > 0 && (
        <>
          <p className={textClass("label-strong")}>Worth a look:</p>
          <ProblemList label="Warnings" problems={view.warnings} />
        </>
      )}
      {view.omittedProblems > 0 && (
        <p className={textClass("caption")}>{`${unit(view.omittedProblems, "more")} not listed here.`}</p>
      )}
    </header>
  );
}

/** Every experiment of a suite, or of all of them. `Enter` or a click opens one. */
function Experiments({
  suiteId,
  live,
  onOpen,
}: {
  suiteId: string | undefined;
  live: boolean;
  onOpen: (url: string) => void;
}): JSX.Element {
  const feed = useExperiments(suiteId, live);
  const { state } = feed;
  const experiments = useMemo(() => (state.phase === "ready" ? state.value.experiments : []), [state]);
  const tailOf = useIdTails(useMemo(() => experiments.map((experiment) => experiment.experimentId), [experiments]));
  const [selected, setSelected] = useState<string | undefined>(undefined);
  const index = experiments.findIndex((experiment) => experiment.experimentId === selected);

  const keyboard = useKeyboard();
  const enter = useRef<() => void>(() => undefined);
  enter.current = () => {
    if (index !== -1) onOpen(evalUrl(experiments[index]!.experimentId));
  };
  const any = experiments.length > 0;
  useEffect(() => {
    if (!any) return;
    return keyboard.register({
      scope: "list",
      key: "Enter",
      label: "Open the selected experiment",
      action: () => enter.current(),
    });
  }, [keyboard, any]);

  if (state.phase === "loading") {
    return live ? (
      <StateView kind="loading" title="Loading the experiments" />
    ) : (
      <StateView
        kind="disconnected"
        title="No daemon is answering"
        body="Experiments are kept by the daemon. They are read when it answers."
      />
    );
  }
  if (state.phase === "error") {
    return (
      <StateView
        kind="error"
        title="Could not read the experiments"
        body={state.error.message}
        action={{ label: "Try again", onClick: feed.reload }}
      />
    );
  }
  const { unreadable, more } = state.value;
  if (!any && !more && unreadable.length === 0) {
    return (
      <StateView
        kind="empty"
        title="No experiments yet"
        body="An experiment runs every case of a suite with each version of a workflow or prompt, several times, and says which did better."
      />
    );
  }
  return (
    <section className="orrery-evals__experiments" aria-label="Experiments">
      {any && (
        <VirtualList
          className="orrery-evals__experiment-list"
          items={experiments}
          label="Experiments, newest first"
          noun="experiment"
          variant="two-line"
          rowId={(experiment) => `eval-${experiment.experimentId}`}
          rowClassName={(_, __, isSelected) =>
            `orrery-evals__experiment${isSelected ? " orrery-evals__experiment--selected" : ""}`
          }
          selectedIndex={index === -1 ? undefined : index}
          onSelect={(at) => setSelected(experiments[at]?.experimentId)}
          renderRow={(experiment) => (
            /* A click opens, as a link does; the arrows only move, and `Enter` opens. */
            <div className="orrery-evals__experiment-body" onClick={() => onOpen(evalUrl(experiment.experimentId))}>
              <ExperimentRow experiment={experiment} tail={tailOf(experiment.experimentId)} live={live} />
            </div>
          )}
        />
      )}
      {(more || unreadable.length > 0 || feed.olderError !== undefined) && (
        <footer className="orrery-evals__foot">
          {more && (
            <Button size="sm" onClick={feed.showOlder} disabled={!live || feed.readingOlder}>
              {feed.readingOlder ? "Reading older ones…" : "Show older"}
            </Button>
          )}
          {feed.olderError !== undefined && (
            <span className={`orrery-evals__refusal ${textClass("caption")}`}>
              {`Could not read older ones: ${feed.olderError.message}`}
            </span>
          )}
          {unreadable.length > 0 && (
            <span className={textClass("caption")}>
              {`${counted(unreadable.length, "experiment")} could not be read: `}
              {unreadable.map((id) => (
                <ObjectId key={id} id={id} />
              ))}
            </span>
          )}
        </footer>
      )}
    </section>
  );
}

function ExperimentRow({
  experiment,
  tail,
  live,
}: {
  experiment: EvalExperimentSummaryView;
  tail: string;
  live: boolean;
}): JSX.Element {
  const mark = experimentMark(experiment);
  const { counts } = experiment;
  return (
    <>
      <div className={`orrery-evals__line ${textClass("label")}`}>
        <ObjectId id={experiment.experimentId} name={suiteTitle(experiment)} tail={tail} />
        <span className="orrery-spacer" />
        <Time at={new Date(experiment.createdAt)} show={live ? "both" : "absolute"} />
      </div>
      <div className={`orrery-evals__line orrery-evals__line--second ${textClass("caption")}`}>
        <ExperimentMark mark={mark}>
          {experiment.cancelling ? "being cancelled" : EVAL_EXPERIMENT_PRESENTATION[mark].word}
        </ExperimentMark>
        <span className="orrery-evals__counts">
          {[
            ...(experiment.state === "running" ? [progressWords(counts)] : []),
            passedWords(counts),
            ...otherCounts({ ...counts, unfinished: experiment.state === "running" ? 0 : counts.unfinished }),
          ].join(" · ")}
        </span>
      </div>
    </>
  );
}
