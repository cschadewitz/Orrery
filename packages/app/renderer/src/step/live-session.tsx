/**
 * `LiveSession` — the controls and diagnostics of a running step's agent session (#1144, #1181).
 *
 * It sits in a running step's detail, below what the step waits on, and only when the daemon
 * lists `runs.liveSession` and holds a live session for the step: a Claude Agent SDK or Codex
 * app-server session driven by that daemon. ACP sessions offer none, and the section is then absent rather than
 * empty.
 *
 * What it shows is what `runs.liveSession` answers, read again every `LIVE_SESSION_POLL_MS`
 * while the step runs and after every control: the model, effort and permission mode, the
 * context usage Claude Code reports (its own token counts, nothing estimated here), the status
 * of Orrery's MCP servers, the background tasks, and the models and commands Claude Code lists.
 * A part the agent did not answer is named as not reported.
 *
 * The controls, each offered only when `hello.methods` lists `runs.controlSession` and the
 * session takes that kind, and disabled with the usual reason when the app cannot write:
 *
 * - **Model** and **permission mode** are a select and an Apply button. Only `default` and
 *   `plan` are ever offered; the daemon refuses anything else.
 * - **Stop a background task** has no way back, so its button arms first: Keep, then
 *   ✕ Confirm.
 * - **MCP servers** reconnect, or turn off and on again (Claude; a Codex session offers neither).
 * - **Reasoning effort** (Codex, `effort`): a select of the efforts the current model takes.
 * - **Guidance** (Codex, `steer`, #1174): a text box whose words go into the running turn, or
 *   first in the step's next prompt when no turn can take them. The daemon's answer says which;
 *   the run's log keeps that line, not the words. The box empties once the daemon took them.
 *
 * A Codex session applies a model or effort switch from the step's next turn (`settingsApply`),
 * and the switch is the step's own: the daemon puts it back before another step is handed the
 * session (#1181). The section says both. It also lists the hooks Codex runs. No control here changes an approval
 * policy, reviewer or sandbox: the protocol has none.
 *
 * Each control that took effect is in the run's log (`agent.session.controlled`); the line the
 * daemon answers is shown here and announced. A refusal shows the daemon's code and message.
 */
import { useCallback, useEffect, useRef, useState, type JSX } from "react";
import {
  LIVE_STEER_MAX_BYTES,
  RUNS_CONTROL_SESSION_METHOD,
  RUNS_LIVE_SESSION_METHOD,
  type LiveSessionControlParam,
  type LiveSessionView,
  type ProtocolError,
} from "@orrery/protocol";
import { useAnnounce } from "../a11y/announce-context.js";
import { useConnection, useWritability } from "../chrome/use-connection.js";
import { Button, KeyValueList, Text, counted } from "../ui/index.js";

/** How often a running step's session is read again: each read asks the agent. */
export const LIVE_SESSION_POLL_MS = 10_000;

export interface LiveSessionProps {
  runId: string;
  stepRunId: string;
  /** Whether the step is running: a finished step has no live session to read. */
  running: boolean;
}

type Load =
  | { phase: "loading" }
  | { phase: "error"; error: ProtocolError }
  | { phase: "none" }
  | { phase: "ready"; session: LiveSessionView };

interface Report {
  message: string;
  failed: boolean;
}

const MODE_LABEL: Record<string, string> = { default: "Default (ask as policy says)", plan: "Plan (no changes)" };
const SERVER_LABEL: Record<string, string> = {
  connected: "connected",
  failed: "failed",
  "needs-auth": "needs sign-in",
  pending: "starting",
  disabled: "turned off",
};
const UNAVAILABLE_LABEL: Record<string, string> = {
  commands: "commands",
  context: "context usage",
  mcpServers: "MCP server status",
  models: "models",
  hooks: "hooks",
};

const tokens = new Intl.NumberFormat("en-US");

export function LiveSession({ runId, stepRunId, running }: LiveSessionProps): JSX.Element | null {
  const connection = useConnection();
  const writability = useWritability();
  const announce = useAnnounce();
  const why = writability.can ? {} : { disabledReason: writability.reason };
  const bridge = window.orrery.runs;
  const readable = connection.methods.includes(RUNS_LIVE_SESSION_METHOD) && bridge.liveSession !== undefined;
  const controllable = connection.methods.includes(RUNS_CONTROL_SESSION_METHOD) && bridge.controlSession !== undefined;
  const shown = readable && running;

  const [load, setLoad] = useState<Load>({ phase: "loading" });
  const [version, setVersion] = useState(0);
  const refresh = useCallback(() => setVersion((v) => v + 1), []);

  useEffect(() => {
    if (!shown || !bridge.liveSession) return;
    let live = true;
    const read = () =>
      void bridge.liveSession!({ runId, stepRunId }).then((result) => {
        if (!live) return;
        if (!result.ok) setLoad({ phase: "error", error: result.error });
        else setLoad(result.result.session ? { phase: "ready", session: result.result.session } : { phase: "none" });
      });
    read();
    const timer = setInterval(read, LIVE_SESSION_POLL_MS);
    return () => {
      live = false;
      clearInterval(timer);
    };
  }, [shown, bridge, runId, stepRunId, version]);

  const [pending, setPending] = useState<string | undefined>(undefined);
  const [report, setReport] = useState<Report | undefined>(undefined);
  const [armed, setArmed] = useState<string | undefined>(undefined);
  const [model, setModel] = useState<string | undefined>(undefined);
  const [mode, setMode] = useState<string | undefined>(undefined);
  const [effort, setEffort] = useState<string | undefined>(undefined);
  const [guidance, setGuidance] = useState("");
  const current = useRef(stepRunId);
  useEffect(() => {
    current.current = stepRunId;
    setReport(undefined);
    setArmed(undefined);
    setModel(undefined);
    setMode(undefined);
    setEffort(undefined);
    setGuidance("");
  }, [stepRunId]);

  const apply = useCallback(
    (session: LiveSessionView, control: LiveSessionControlParam, subject: string) => {
      if (pending || !bridge.controlSession) return;
      const asked = stepRunId;
      setPending(subject);
      setArmed(undefined);
      void bridge
        .controlSession({ runId, stepRunId, sessionId: session.sessionId, control })
        .then((result) => {
          if (current.current !== asked) return;
          const next: Report = result.ok
            ? { message: sentence(result.result.record), failed: false }
            : { message: `${result.error.code}: ${result.error.message}`, failed: true };
          setReport(next);
          if (result.ok && control.kind === "steer") setGuidance((now) => (now.trim() === control.text ? "" : now));
          announce(next.message);
          refresh();
        })
        .finally(() => setPending(undefined));
    },
    [pending, bridge, runId, stepRunId, announce, refresh],
  );

  if (!shown) return null;
  if (load.phase === "none") return null;

  return (
    <section className="orrery-live" aria-label="Live session">
      <Text style="eyebrow" as="div" className="orrery-inspector__group">
        Live session
      </Text>

      {load.phase === "loading" && (
        <Text style="caption" className="orrery-faint" as="div">
          Reading the agent session…
        </Text>
      )}
      {load.phase === "error" && (
        <div className="orrery-live__row">
          <Text style="label" as="div" className="orrery-step__error">
            {`${load.error.code}: ${load.error.message}`}
          </Text>
          <Button size="sm" tone="ghost" onClick={refresh}>
            Try again
          </Button>
        </div>
      )}

      {load.phase === "ready" && (
        <Ready
          session={load.session}
          can={(kind) => controllable && load.session.kinds.includes(kind)}
          writable={writability.can}
          why={why}
          pending={pending}
          armed={armed}
          setArmed={setArmed}
          model={model ?? load.session.diagnostics.model ?? ""}
          setModel={setModel}
          mode={mode ?? load.session.diagnostics.permissionMode ?? "default"}
          setMode={setMode}
          effort={effort ?? load.session.diagnostics.effort ?? ""}
          setEffort={setEffort}
          guidance={guidance}
          setGuidance={setGuidance}
          apply={apply}
        />
      )}

      {report !== undefined && (
        <Text
          style="caption"
          as="div"
          className={report.failed ? "orrery-live__report orrery-live__report--failed" : "orrery-live__report"}
        >
          {report.message}
        </Text>
      )}
    </section>
  );
}

function Ready({
  session,
  can,
  writable,
  why,
  pending,
  armed,
  setArmed,
  model,
  setModel,
  mode,
  setMode,
  effort,
  setEffort,
  guidance,
  setGuidance,
  apply,
}: {
  session: LiveSessionView;
  can: (kind: LiveSessionView["kinds"][number]) => boolean;
  writable: boolean;
  why: { disabledReason?: string };
  pending: string | undefined;
  armed: string | undefined;
  setArmed: (subject: string | undefined) => void;
  model: string;
  setModel: (value: string) => void;
  mode: string;
  setMode: (value: string) => void;
  effort: string;
  setEffort: (value: string) => void;
  guidance: string;
  setGuidance: (value: string) => void;
  apply: (session: LiveSessionView, control: LiveSessionControlParam, subject: string) => void;
}): JSX.Element {
  const d = session.diagnostics;
  const busy = !writable || pending !== undefined;
  const context = d.context;
  // A route without permission modes or a context report (Codex) leaves those rows out.
  const modes = d.permissionModes.length > 0 || d.permissionMode !== undefined;
  const efforts = d.efforts ?? [];
  const nextTurn = d.settingsApply === "next-turn";
  const words = guidance.trim();
  const tooLong = new TextEncoder().encode(words).length > LIVE_STEER_MAX_BYTES;
  return (
    <>
      <KeyValueList
        values={{
          agent: session.agentId,
          model: d.model ?? "not reported",
          effort: d.effort ?? "not reported",
          ...(modes ? { permissionMode: d.permissionMode ?? "not reported" } : {}),
          turn: d.turnRunning ? "running" : "between turns",
          ...(context !== undefined || d.unavailable.includes("context")
            ? {
                context: context
                  ? `${tokens.format(context.totalTokens)} of ${tokens.format(context.maxTokens)} tokens (${context.percentage.toFixed(1)}%)`
                  : "not reported",
              }
            : {}),
        }}
      />
      {nextTurn && (can("model") || can("effort")) && (
        <Text style="caption" className="orrery-faint" as="div">
          A model or effort switch applies from this step's next turn and ends with the step.
        </Text>
      )}

      {can("model") && d.models.length > 0 && (
        <div className="orrery-live__row">
          <label className="orrery-live__control">
            <Text style="label">Model</Text>
            <select
              className="orrery-input"
              aria-label="Model"
              value={model}
              disabled={busy}
              onChange={(e) => setModel(e.target.value)}
            >
              {d.models.map((m) => (
                <option key={m.value} value={m.value}>
                  {m.name === m.value ? m.value : `${m.name} (${m.value})`}
                </option>
              ))}
            </select>
          </label>
          <Button
            size="sm"
            disabled={busy || model === "" || model === d.model}
            {...why}
            onClick={() => apply(session, { kind: "model", model }, "model")}
          >
            Switch model
          </Button>
        </div>
      )}

      {can("effort") && efforts.length > 0 && (
        <div className="orrery-live__row">
          <label className="orrery-live__control">
            <Text style="label">Reasoning effort</Text>
            <select
              className="orrery-input"
              aria-label="Reasoning effort"
              value={effort}
              disabled={busy}
              onChange={(e) => setEffort(e.target.value)}
            >
              {efforts.map((e) => (
                <option key={e} value={e}>
                  {e}
                </option>
              ))}
            </select>
          </label>
          <Button
            size="sm"
            disabled={busy || effort === "" || effort === d.effort || !efforts.includes(effort)}
            {...why}
            onClick={() => apply(session, { kind: "effort", effort }, "effort")}
          >
            Switch effort
          </Button>
        </div>
      )}

      {can("steer") && (
        <form
          className="orrery-live__row"
          aria-label="Guide the agent"
          onSubmit={(event) => {
            event.preventDefault();
            if (!busy && words !== "" && !tooLong) apply(session, { kind: "steer", text: words }, "steer");
          }}
        >
          <label className="orrery-live__control">
            <Text style="label">Guidance</Text>
            <textarea
              className="orrery-input"
              aria-label="Guidance"
              value={guidance}
              disabled={busy}
              onChange={(e) => setGuidance(e.target.value)}
            />
            <Text style="caption" className={tooLong ? "orrery-step__error" : "orrery-faint"} as="div">
              {tooLong
                ? `Too long: guidance is at most ${tokens.format(LIVE_STEER_MAX_BYTES)} bytes.`
                : d.turnRunning
                  ? "Goes into the running turn."
                  : "Goes first in the step's next prompt."}
            </Text>
          </label>
          <Button size="sm" type="submit" disabled={busy || words === "" || tooLong} {...why}>
            Send guidance
          </Button>
        </form>
      )}

      {can("permission-mode") && (
        <div className="orrery-live__row">
          <label className="orrery-live__control">
            <Text style="label">Permission mode</Text>
            <select
              className="orrery-input"
              aria-label="Permission mode"
              value={mode}
              disabled={busy}
              onChange={(e) => setMode(e.target.value)}
            >
              {d.permissionModes.map((m) => (
                <option key={m} value={m}>
                  {MODE_LABEL[m] ?? m}
                </option>
              ))}
            </select>
          </label>
          <Button
            size="sm"
            disabled={busy || mode === d.permissionMode || !d.permissionModes.includes(mode as "default" | "plan")}
            {...why}
            onClick={() => apply(session, { kind: "permission-mode", mode: mode as "default" | "plan" }, "mode")}
          >
            Set mode
          </Button>
        </div>
      )}

      {(can("stop-task") || d.tasks.length > 0) && (
        <Text style="eyebrow" as="div" className="orrery-inspector__group">
          {d.tasksUnavailable ? "Background tasks" : `Background tasks (${d.tasks.length})`}
        </Text>
      )}
      {!(can("stop-task") || d.tasks.length > 0) ? null : d.tasks.length === 0 ? (
        <Text style="caption" className="orrery-faint" as="div">
          {d.tasksUnavailable
            ? "The agent did not say which background tasks are running."
            : "No background task is running."}
        </Text>
      ) : (
        <ul className="orrery-live__list" aria-label="Background tasks">
          {d.tasks.map((task) => {
            const subject = `stop:${task.taskId}`;
            return (
              <li key={task.taskId} className="orrery-live__item">
                <Text style="mono-id" as="div" className="orrery-truncate" title={task.taskId}>
                  {`${task.type} · ${task.taskId}`}
                </Text>
                {task.description !== undefined && (
                  <Text style="caption" className="orrery-faint" as="div">
                    {task.description}
                  </Text>
                )}
                {can("stop-task") && (
                  <div className="orrery-live__row">
                    {armed === subject ? (
                      <>
                        <Button size="sm" tone="ghost" onClick={() => setArmed(undefined)} autoFocus>
                          Keep
                        </Button>
                        <Button
                          size="sm"
                          tone="danger"
                          disabled={busy}
                          {...why}
                          onClick={() => apply(session, { kind: "stop-task", taskId: task.taskId }, subject)}
                        >
                          ✕ Confirm stop
                        </Button>
                      </>
                    ) : (
                      <Button size="sm" disabled={busy} {...why} onClick={() => setArmed(subject)}>
                        Stop task
                      </Button>
                    )}
                  </div>
                )}
              </li>
            );
          })}
        </ul>
      )}

      {d.mcpServers.length > 0 && (
        <>
          <Text style="eyebrow" as="div" className="orrery-inspector__group">
            MCP servers
          </Text>
          <ul className="orrery-live__list" aria-label="MCP servers">
            {d.mcpServers.map((server) => {
              const off = server.status === "disabled";
              return (
                <li key={server.name} className="orrery-live__item">
                  <Text style="label" as="div">
                    <Text style="mono-id">{server.name}</Text>
                    {`: ${SERVER_LABEL[server.status] ?? server.status}`}
                    {server.tools !== undefined ? `, ${counted(server.tools, "tool")}` : ""}
                  </Text>
                  <div className="orrery-live__row">
                    {can("mcp-reconnect") && !off && (
                      <Button
                        size="sm"
                        disabled={busy}
                        {...why}
                        onClick={() =>
                          apply(session, { kind: "mcp-reconnect", server: server.name }, `reconnect:${server.name}`)
                        }
                      >
                        Reconnect
                      </Button>
                    )}
                    {can("mcp-enabled") && (
                      <Button
                        size="sm"
                        disabled={busy}
                        {...why}
                        onClick={() =>
                          apply(
                            session,
                            { kind: "mcp-enabled", server: server.name, enabled: off },
                            `toggle:${server.name}`,
                          )
                        }
                      >
                        {off ? "Turn on" : "Turn off"}
                      </Button>
                    )}
                  </div>
                </li>
              );
            })}
          </ul>
        </>
      )}

      {d.hooks !== undefined && (
        <>
          <Text style="eyebrow" as="div" className="orrery-inspector__group">
            {`Hooks (${d.hooks.length})`}
          </Text>
          {d.hooks.length === 0 ? (
            <Text style="caption" className="orrery-faint" as="div">
              The agent runs no hooks.
            </Text>
          ) : (
            <ul className="orrery-live__list" aria-label="Hooks">
              {d.hooks.map((hook, i) => (
                <li key={`${hook.event}:${hook.source}:${i}`} className="orrery-live__item">
                  <Text style="label" as="div">
                    <Text style="mono-id">{hook.event}</Text>
                    {` from ${hook.source}${hook.enabled ? "" : ", turned off"}`}
                  </Text>
                </li>
              ))}
            </ul>
          )}
        </>
      )}

      {context !== undefined && context.categories.length > 0 && (
        <details className="orrery-live__details">
          <summary>
            <Text style="label">Context by category</Text>
          </summary>
          <KeyValueList
            values={Object.fromEntries(context.categories.map((c) => [c.name, `${tokens.format(c.tokens)} tokens`]))}
          />
        </details>
      )}

      {d.commands.length > 0 && (
        <details className="orrery-live__details">
          <summary>
            <Text style="label">{`Commands (${d.commands.length})`}</Text>
          </summary>
          <ul className="orrery-live__list" aria-label="Commands">
            {d.commands.map((c) => (
              <li key={c.name} className="orrery-live__item">
                <Text style="mono-id">{`/${c.name}${c.argumentHint ? ` ${c.argumentHint}` : ""}`}</Text>
                {c.description !== undefined && (
                  <Text style="caption" className="orrery-faint" as="div">
                    {c.description}
                  </Text>
                )}
              </li>
            ))}
          </ul>
        </details>
      )}

      {d.unavailable.length > 0 && (
        <Text style="caption" className="orrery-faint" as="div">
          {`Not reported in time: ${d.unavailable.map((u) => UNAVAILABLE_LABEL[u] ?? u).join(", ")}.`}
        </Text>
      )}
    </>
  );
}

/** The daemon's record as a sentence: capitalised and ended. */
function sentence(record: string): string {
  const text = record.trim();
  if (text.length === 0) return "Done.";
  return `${text[0]!.toUpperCase()}${text.slice(1)}${text.endsWith(".") ? "" : "."}`;
}
