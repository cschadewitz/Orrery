/**
 * `RunRecovery` — how a stopped run could be recovered, and the two writes that do it (#357).
 *
 * It sits in the run summary (no step selected), below the run's error, and draws exactly what
 * `runs.recovery` answers: the three options with why each is or is not available, the steps
 * whose effect outside Orrery nobody can confirm, and the checkpoints a new attempt could start
 * after. Nothing here guesses: a sentence about a blocker is the daemon's own, from
 * `RECOVERY_BLOCKER_TEXT`, and an option the daemon calls blocked has no button.
 *
 * The two writes:
 *
 * - **Review an uncertain step.** `Mark to run again` says the person checked what the step did
 *   and it may repeat; `Abandon the run` ends the run there. Abandoning cannot be taken back, so
 *   its button arms first and names the step in its confirmation.
 * - **Start a checkpoint attempt.** The intent (its retry key, a reserved receipt, and the attempt
 *   the daemon accepted) is kept by the main process in its encrypted journal, bound to the
 *   verified connection and principal, the source run and the checkpoint: this component only
 *   lists it. Leaving the run, selecting a step, reloading or restarting finds it again, shown
 *   above the checkpoints with the actions it allows. Unresolved: ask again with the same key,
 *   finish a reserved attempt by reconciling its receipt (never by starting another), or abandon
 *   it after confirmation. Started: open the attempt, or deliberately start a separate one. No
 *   other checkpoint of the run starts meanwhile. Main serializes these per run; a late answer
 *   is recorded there, and shown here only while this run's section is still on screen.
 *
 * Every control asks `hello.methods` for its own method, with no coarse fallback: a daemon
 * before protocol 2.5 has none of them, and a `--read-only` one has only the read.
 */
import { useCallback, useEffect, useMemo, useRef, useState, type JSX } from "react";
import {
  RECOVERY_BLOCKER_TEXT,
  RECOVERY_UNVERIFIED_TEXT,
  RUNS_RECOVER_METHOD,
  RUNS_RECOVERY_METHOD,
  RUNS_RESTORE_FILES_METHOD,
  RUNS_REVIEW_EFFECT_METHOD,
  type ProtocolError,
  type RecoveryAssessment,
  type RecoveryOption,
  type RecoveryStep,
  type RunsGetResult,
  type RunsRestoreFilesResult,
} from "@orrery/protocol";
import type { BridgeResult, RecoveryIntentOutcome, RecoveryIntentView } from "../../../src/bridge.js";
import { useAnnounce } from "../a11y/announce-context.js";
import { useConnection, useWritability } from "../chrome/use-connection.js";
import { Button, Text } from "../ui/index.js";
import { counted } from "../ui/count.js";

export interface RunRecoveryProps {
  detail: RunsGetResult;
  /** Select a run: the attempt a checkpoint start created. */
  onOpenRun?: ((runId: string) => void) | undefined;
}

/** A run that is moving, or that finished well, has nothing to recover. */
const QUIET = new Set(["running", "waiting", "succeeded"]);

const KIND_LABEL: Record<RecoveryOption["kind"], string> = {
  resume: "Resume",
  "new-run": "New run",
  "checkpoint-attempt": "Checkpoint attempt",
};

const READINESS_LABEL: Record<RecoveryOption["readiness"], string> = {
  available: "available",
  unverified: "available, not fully checked",
  blocked: "not available",
};

type Load =
  { phase: "loading" } | { phase: "error"; error: ProtocolError } | { phase: "ready"; assessment: RecoveryAssessment };

interface Report {
  message: string;
  failed: boolean;
}

export function RunRecovery({ detail, onOpenRun }: RunRecoveryProps): JSX.Element | null {
  const connection = useConnection();
  const writability = useWritability();
  const announce = useAnnounce();
  // Why a write control is disabled, in the words every control in the app uses.
  const why = writability.can ? {} : { disabledReason: writability.reason };
  const runId = detail.run.id;
  const status = detail.run.status;

  const bridge = window.orrery.runs;
  const readable = connection.methods.includes(RUNS_RECOVERY_METHOD) && bridge.recovery !== undefined;
  const reviewable = connection.methods.includes(RUNS_REVIEW_EFFECT_METHOD) && bridge.reviewEffect !== undefined;
  const restorable = connection.methods.includes(RUNS_RESTORE_FILES_METHOD) && bridge.restoreFiles !== undefined;
  const intentsBridge = window.orrery.recoveryIntents;
  const recoverable = connection.methods.includes(RUNS_RECOVER_METHOD) && intentsBridge !== undefined;
  const shown = readable && !QUIET.has(status);

  // What the assessment depends on that the run view can see: refetched when it moves.
  const reviews = detail.steps.filter((step) => step.effectReview !== undefined).length;
  const [version, setVersion] = useState(0);
  const refresh = useCallback(() => setVersion((v) => v + 1), []);
  const [load, setLoad] = useState<Load>({ phase: "loading" });

  useEffect(() => {
    if (!shown || !bridge.recovery) return;
    let live = true;
    setLoad({ phase: "loading" });
    void bridge.recovery({ runId }).then((result) => {
      if (!live) return;
      setLoad(
        result.ok ? { phase: "ready", assessment: result.result.assessment } : { phase: "error", error: result.error },
      );
    });
    return () => {
      live = false;
    };
  }, [shown, bridge, runId, status, reviews, detail.steps.length, version]);

  const [pending, setPending] = useState<string | undefined>(undefined);
  const [report, setReport] = useState<Report | undefined>(undefined);
  const [armed, setArmed] = useState<string | undefined>(undefined);
  const [intents, setIntents] = useState<readonly RecoveryIntentView[]>([]);
  // The run whose section is on screen: a late answer for another (or after unmount) is not shown.
  const current = useRef<string | undefined>(runId);
  useEffect(() => {
    current.current = runId;
    setReport(undefined);
    setArmed(undefined);
    setIntents([]);
    return () => {
      current.current = undefined;
    };
  }, [runId]);

  // The unresolved intents main holds for this run, read again whenever the assessment is.
  useEffect(() => {
    if (!shown || !recoverable || !intentsBridge) return;
    let live = true;
    void intentsBridge.list({ runId }).then((result) => {
      if (live && result.ok) setIntents(result.result);
    });
    return () => {
      live = false;
    };
  }, [shown, recoverable, intentsBridge, runId, version]);

  const say = useCallback(
    (next: Report) => {
      setReport(next);
      announce(next.message);
    },
    [announce],
  );

  const review = useCallback(
    (step: RecoveryStep, decision: "run-again" | "abandon") => {
      if (pending || !bridge.reviewEffect) return;
      const subject = `review:${step.stepRunId}`;
      const asked = runId;
      setPending(subject);
      setArmed(undefined);
      void bridge
        .reviewEffect({ runId: step.runId, stepRunId: step.stepRunId, decision })
        .then((result) => {
          if (current.current !== asked) return;
          if (!result.ok) {
            say({ message: `${result.error.code}: ${result.error.message}`, failed: true });
            return;
          }
          say({
            message:
              decision === "run-again"
                ? `${step.nodeId} is marked to run again.`
                : `${step.nodeId} is abandoned; the run ends there.`,
            failed: false,
          });
          refresh();
        })
        .finally(() => setPending(undefined));
    },
    [pending, bridge, runId, say, refresh],
  );

  /** Put back the files Claude edited in the step (#1139), only if they are still as it left them. */
  const restore = useCallback(
    (step: RecoveryStep) => {
      if (pending || !bridge.restoreFiles) return;
      const asked = runId;
      setPending(`restore:${step.stepRunId}`);
      setArmed(undefined);
      void bridge
        .restoreFiles({ runId: step.runId, stepRunId: step.stepRunId, exclusive: true })
        .then((result) => {
          if (current.current !== asked) return;
          if (!result.ok) {
            say({ message: `${result.error.code}: ${result.error.message}`, failed: true });
            return;
          }
          say({
            message: `${step.nodeId}: ${filesRestoredSentence(result.result.restore)}`,
            failed: result.result.restore.outcome !== "restored",
          });
          refresh();
        })
        .finally(() => setPending(undefined));
    },
    [pending, bridge, runId, say, refresh],
  );

  /** Run one intent call; its answer is shown only while this run's section is still on screen. */
  const act = useCallback(
    (subject: string, label: string, call: () => Promise<BridgeResult<RecoveryIntentOutcome>>) => {
      if (pending) return;
      const asked = runId;
      setPending(subject);
      void call()
        .then((result) => {
          if (current.current !== asked) return;
          if (!result.ok) {
            say({ message: `${result.error.code}: ${result.error.message}`, failed: true });
          } else if (result.result.state === "accepted") {
            say({ message: `Started a checkpoint attempt from ${label}.`, failed: false });
            onOpenRun?.(result.result.runId);
          } else if (result.result.state === "reserved") {
            say({ message: `${result.result.message} Finish it, or abandon it.`, failed: true });
          } else {
            say({
              message: `The daemon is still admitting the attempt from ${label}. Ask again to check; it cannot start a second one.`,
              failed: true,
            });
          }
          refresh();
        })
        .finally(() => setPending(undefined));
    },
    [pending, runId, say, onOpenRun, refresh],
  );

  const start = useCallback(
    (checkpoint: { stepRunId: string; nodeId: string }) =>
      intentsBridge &&
      act(`start:${checkpoint.stepRunId}`, checkpoint.nodeId, () =>
        intentsBridge.start({ runId, checkpoint: checkpoint.stepRunId }),
      ),
    [intentsBridge, act, runId],
  );
  const finish = useCallback(
    (intent: RecoveryIntentView, label: string) =>
      intentsBridge && act(`finish:${intent.id}`, label, () => intentsBridge.finish({ id: intent.id })),
    [intentsBridge, act],
  );
  const dismiss = useCallback(
    (intent: RecoveryIntentView) => {
      if (pending || !intentsBridge) return;
      const asked = runId;
      setPending(`dismiss:${intent.id}`);
      void intentsBridge
        .dismiss({ id: intent.id })
        .then((result) => {
          if (current.current !== asked) return;
          if (!result.ok) say({ message: `${result.error.code}: ${result.error.message}`, failed: true });
          else if (result.result.abandoned)
            say({
              message:
                intent.attemptRunId !== undefined
                  ? "A separate attempt can start now; the earlier one is unchanged."
                  : "The recovery was abandoned. A new start uses a new request.",
              failed: false,
            });
          refresh();
        })
        .finally(() => setPending(undefined));
    },
    [pending, intentsBridge, runId, say, refresh],
  );

  const options = load.phase === "ready" ? load.assessment.options : [];
  const checkpoints = useMemo(() => (load.phase === "ready" ? [...load.assessment.checkpoints].reverse() : []), [load]);

  if (!shown) return null;

  return (
    <section className="orrery-recovery" aria-label="Recovery">
      <Text style="eyebrow" as="div" className="orrery-inspector__group">
        Recovery
      </Text>

      {load.phase === "loading" && (
        <Text style="caption" className="orrery-faint" as="div">
          Reading how this run could be recovered…
        </Text>
      )}
      {load.phase === "error" && (
        <div className="orrery-recovery__row">
          <Text style="label" as="div" className="orrery-step__error">
            {`${load.error.code}: ${load.error.message}`}
          </Text>
          <Button size="sm" tone="ghost" onClick={refresh}>
            Try again
          </Button>
        </div>
      )}

      {load.phase === "ready" && (
        <>
          <ul className="orrery-recovery__list" aria-label="Recovery options">
            {options.map((option) => (
              <li key={option.kind} className="orrery-recovery__item">
                <Text style="label" as="div">
                  {`${KIND_LABEL[option.kind]}: ${READINESS_LABEL[option.readiness]}`}
                </Text>
                <Reasons blockers={option.blockers} unverified={option.unverified} />
              </li>
            ))}
          </ul>

          {load.assessment.drift && (
            <Text style="caption" className="orrery-faint" as="div">
              {driftSentence(load.assessment)}
            </Text>
          )}

          {load.assessment.uncertain.length > 0 && (
            <>
              <Text style="eyebrow" as="div" className="orrery-inspector__group">
                {`Needs review (${load.assessment.uncertain.length})`}
              </Text>
              <Text style="caption" className="orrery-faint" as="div">
                These steps may have changed the workspace or systems outside Orrery and did not finish. Check what each
                did before anything runs it again.
              </Text>
              <ul className="orrery-recovery__list" aria-label="Steps that need review">
                {load.assessment.uncertain.map((step) => {
                  const subject = `abandon:${step.stepRunId}`;
                  const restoreSubject = `restore:${step.stepRunId}`;
                  return (
                    <li key={step.stepRunId} className="orrery-recovery__item">
                      <Text style="mono-id" as="div">{`${step.nodeId} · attempt ${step.attempt}`}</Text>
                      {step.fileCheckpoint && (
                        <Text style="caption" className="orrery-faint" as="div">
                          {step.filesRestore
                            ? filesRestoreCaption(step.filesRestore)
                            : "Reviewing leaves the files as they are. Restoring puts back the files Claude edited in this step, in place, only if nobody changed them since. Restore only while nothing else is editing them: Orrery cannot keep other editors out. Changes made by shell commands or other tools stay."}
                        </Text>
                      )}
                      {step.fileCheckpoint && !step.filesRestore && restorable && (
                        <div className="orrery-recovery__actions">
                          <Button
                            size="sm"
                            disabled={!writability.can || pending !== undefined}
                            {...why}
                            onClick={() => (armed === restoreSubject ? restore(step) : setArmed(restoreSubject))}
                          >
                            {armed === restoreSubject
                              ? "Nobody else is editing these files — restore"
                              : "Restore Claude's edits"}
                          </Button>
                        </div>
                      )}
                      {step.review !== undefined ? (
                        <Text style="caption" className="orrery-faint" as="div">
                          {step.review === "run-again" ? "Marked to run again." : "Abandoned."}
                        </Text>
                      ) : reviewable ? (
                        <div className="orrery-recovery__actions">
                          <Button
                            size="sm"
                            disabled={!writability.can || pending !== undefined}
                            {...why}
                            onClick={() => review(step, "run-again")}
                          >
                            Mark to run again
                          </Button>
                          <Button
                            size="sm"
                            tone="danger"
                            disabled={!writability.can || pending !== undefined}
                            {...why}
                            onClick={() => (armed === subject ? review(step, "abandon") : setArmed(subject))}
                          >
                            {armed === subject ? `Abandon the run at ${step.nodeId} — confirm` : "Abandon the run"}
                          </Button>
                        </div>
                      ) : null}
                    </li>
                  );
                })}
              </ul>
            </>
          )}

          {intents.length > 0 && (
            <>
              <Text style="eyebrow" as="div" className="orrery-inspector__group">
                {intents.some((i) => i.attemptRunId === undefined) ? "Unresolved recovery" : "Started recovery"}
              </Text>
              <ul className="orrery-recovery__list" aria-label="Recovery in progress">
                {intents.map((intent) => {
                  const point = load.assessment.checkpoints.find((c) => c.stepRunId === intent.checkpoint);
                  const label = point?.nodeId ?? intent.checkpoint;
                  return (
                    <li key={intent.id} className="orrery-recovery__item">
                      <Text style="mono-id" as="div">
                        {point ? `${point.nodeId} · attempt ${point.attempt}` : label}
                      </Text>
                      <Text style="caption" className="orrery-faint" as="div">
                        {intent.attemptRunId !== undefined
                          ? "This recovery started an attempt. Open it to see how it is going."
                          : intent.reserved
                            ? "The daemon reserved this attempt and has not confirmed it was created. Finish it; nothing new starts."
                            : "This start has no definite answer yet. Asking again uses the same request, so it cannot start a second attempt."}
                      </Text>
                      <div className="orrery-recovery__actions">
                        {intent.attemptRunId !== undefined ? (
                          <>
                            <Button size="sm" tone="primary" onClick={() => onOpenRun?.(intent.attemptRunId!)}>
                              Open the attempt
                            </Button>
                            <Button
                              size="sm"
                              tone="ghost"
                              disabled={pending !== undefined}
                              onClick={() => dismiss(intent)}
                            >
                              Start a separate attempt
                            </Button>
                          </>
                        ) : (
                          <>
                            <Button
                              size="sm"
                              tone="primary"
                              disabled={!writability.can || pending !== undefined}
                              {...why}
                              onClick={() =>
                                intent.reserved
                                  ? finish(intent, label)
                                  : start({ stepRunId: intent.checkpoint, nodeId: label })
                              }
                            >
                              {intent.reserved ? "Finish the attempt" : "Ask again"}
                            </Button>
                            <Button
                              size="sm"
                              tone="ghost"
                              disabled={pending !== undefined}
                              onClick={() => dismiss(intent)}
                            >
                              Abandon this recovery
                            </Button>
                          </>
                        )}
                      </div>
                    </li>
                  );
                })}
              </ul>
            </>
          )}

          {checkpoints.length > 0 && (
            <>
              <Text style="eyebrow" as="div" className="orrery-inspector__group">
                {`Checkpoints (${checkpoints.length})`}
              </Text>
              <ul className="orrery-recovery__list" aria-label="Checkpoints">
                {checkpoints.map((checkpoint) => (
                  <li key={checkpoint.stepRunId} className="orrery-recovery__item">
                    <Text style="mono-id" as="div">{`${checkpoint.nodeId} · attempt ${checkpoint.attempt}`}</Text>
                    <Text style="caption" className="orrery-faint" as="div">
                      {`${READINESS_LABEL[checkpoint.readiness]} · reuses ${checkpoint.reused.length}, ${checkpoint.ranAfter.length} ran after it last time`}
                    </Text>
                    <Reasons blockers={checkpoint.blockers} unverified={checkpoint.unverified} />
                    {recoverable && checkpoint.readiness !== "blocked" && (
                      <div className="orrery-recovery__actions">
                        <Button
                          size="sm"
                          tone="primary"
                          disabled={!writability.can || pending !== undefined || intents.length > 0}
                          {...(intents.length > 0
                            ? {
                                disabledReason:
                                  "this run has a recovery above; finish it, or choose to start a separate attempt",
                              }
                            : why)}
                          onClick={() => start(checkpoint)}
                        >
                          Start an attempt from here
                        </Button>
                      </div>
                    )}
                  </li>
                ))}
              </ul>
            </>
          )}
        </>
      )}

      {report && (
        <Text
          style="caption"
          as="div"
          role="status"
          className={
            report.failed ? "orrery-recovery__report orrery-recovery__report--failed" : "orrery-recovery__report"
          }
        >
          {report.message}
        </Text>
      )}
    </section>
  );
}

function Reasons({
  blockers,
  unverified,
}: {
  blockers: readonly RecoveryOption["blockers"][number][];
  unverified: readonly RecoveryOption["unverified"][number][];
}): JSX.Element | null {
  if (blockers.length === 0 && unverified.length === 0) return null;
  return (
    <ul className="orrery-recovery__reasons">
      {blockers.map((blocker) => (
        <li key={blocker}>
          <Text style="caption">{RECOVERY_BLOCKER_TEXT[blocker]}</Text>
        </li>
      ))}
      {unverified.map((point) => (
        <li key={point}>
          <Text style="caption" className="orrery-faint">
            {RECOVERY_UNVERIFIED_TEXT[point]}
          </Text>
        </li>
      ))}
    </ul>
  );
}

function driftSentence(assessment: RecoveryAssessment): string {
  const drift = assessment.drift ?? {};
  const parts: string[] = [];
  if (drift.currentWorkflowVersion !== undefined && drift.currentWorkflowVersion !== assessment.workflowVersion)
    parts.push(
      `the workflow is now version ${drift.currentWorkflowVersion} (this run used ${assessment.workflowVersion})`,
    );
  if (drift.currentConfigGeneration !== undefined && drift.currentConfigGeneration !== drift.recordedConfigGeneration)
    parts.push("the configuration has changed since this run started");
  return parts.length
    ? `Since this run: ${parts.join("; ")}. Resume and checkpoint attempts keep what the run used; a new run uses what is current.`
    : "The current workflow or configuration differs from what this run used.";
}

/** What restoring a step's files did (#1139), as one sentence. */
export function filesRestoredSentence(restore: RunsRestoreFilesResult["restore"]): string {
  const reason = restore.reason ? `: ${restore.reason.replace(/\.$/, "")}` : "";
  const unconfirmed = restore.files.filter((f) => f.status === "unconfirmed").length;
  const others =
    restore.notRestored > 0
      ? ` ${counted(restore.notRestored, "other tool call")} (shell commands and the like) may have changed files that were not put back.`
      : "";
  switch (restore.outcome) {
    case "restored":
      return `${counted(restore.files.length, "file")} Claude edited ${restore.files.length === 1 ? "was" : "were"} put back as ${restore.files.length === 1 ? "it was" : "they were"} before the step.${others}`;
    case "partial":
      return `Some files were put back; ${counted(unconfirmed, "file")} could not be confirmed. Check ${unconfirmed === 1 ? "it" : "them"}.${others}`;
    case "uncertain":
      return `Claude Code's answer was lost${reason}. Check the files Claude edited; Orrery will not ask again.${others}`;
    case "failed":
      return `Claude Code did not put the files back${reason}. They are as Claude left them.${others}`;
    case "withdrawn":
      return `Nothing was restored: a file changed as the restore began, so Claude Code was not asked. You can restore again once the files are as Claude left them.`;
    case "refused":
      return `Nothing was restored${reason}.`;
  }
}

/** What a recorded restore of the step's files came to (#1139), from the recovery assessment. */
export function filesRestoreCaption(r: NonNullable<RecoveryStep["filesRestore"]>): string {
  if (r.state === "started") return "A restore of Claude's edits started and its outcome is unknown. Check the files.";
  const counts = `${counted(r.restored, "file")} restored${r.unconfirmed ? `, ${r.unconfirmed} not confirmed` : ""}`;
  const head: Record<typeof r.state, string> = {
    restored: "Claude's edits were restored",
    partial: "Claude's edits were partly restored",
    uncertain: "Claude's edits may or may not have been restored",
    failed: "Claude's edits were not restored",
    withdrawn: "Claude's edits were not restored: a file changed as the restore began",
  };
  return `${head[r.state]} (${counts}).${r.notRestored ? ` ${counted(r.notRestored, "other tool call")} not covered.` : ""}`;
}
