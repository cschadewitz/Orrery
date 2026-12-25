/**
 * The scripted coordinator agent (#1881): an in-process `AgentSession` with no tools of its own,
 * for the coordinator's host session in tests. Each prompt plays the next turn of a script: say
 * text, call one of the tools Orrery serves it (`localMcpServers`, the coordinator's in-process
 * transport), or hang until cancelled. Deterministic and LLM-free, like the scripted ACP agent.
 *
 * It reports `ownTools: "none"` because it has none: it can only say text and call what it was
 * given. `ownTools: "kept"` makes it a session that says nothing of the kind, to test the host's
 * refusal of a route that cannot take an agent's tools away.
 */
import type * as acp from "@agentclientprotocol/sdk";
import {
  summarizeUpdate,
  type AgentSession,
  type LocalMcpToolResult,
  type OpenSessionOptions,
  type SessionUpdateEvent,
} from "@orrery/agents";

/** One step of a scripted turn. */
export type ScriptedCoordinatorStep =
  | { say: string }
  | { call: string; arguments?: Record<string, unknown> }
  /**
   * Say what `answer` makes of this prompt and every earlier prompt of the same session: an
   * LLM-free stand-in for a model answering from what it was told (its context), and nothing else.
   */
  | { answer: (context: string) => string }
  /**
   * Play the steps `follow` makes of everything the session has seen so far: its prompts and the text
   * of every tool result it was answered, in order, joined (`context`) and one by one (`seen`) (#1896:
   * the obedient stand-in model of the prompt-injection suite reads its directives from there). The
   * steps it returns are played in place.
   */
  | { follow: (context: string, seen: readonly string[]) => ScriptedCoordinatorStep[] }
  /** Wait until the turn is cancelled or the session closes. */
  | { hang: true };

/** What one scripted session saw, for a test to read. */
export interface ScriptedCoordinatorRecord {
  /** The options it was opened with. */
  readonly options: OpenSessionOptions;
  /** Each prompt's text, in order. */
  readonly prompts: string[];
  /** Each tool call it made and what it was answered. */
  readonly calls: { tool: string; result: LocalMcpToolResult }[];
  closed: boolean;
}

export interface ScriptedCoordinatorOptions {
  /** The turns to play, in order; the last one repeats. */
  turns: ScriptedCoordinatorStep[][];
  /** `kept`: the session does not say it has no tools of its own. */
  ownTools?: "none" | "kept";
  /** Told about each session opened. */
  onOpen?: (record: ScriptedCoordinatorRecord) => void;
  /** Report a `session/load` as loaded when `resumeSessionId` names a session this factory opened. */
  loads?: boolean;
  /** The model each session says it runs, in its `model` option; absent: it names none. */
  model?: string;
}

/** A session factory that opens scripted coordinator sessions. */
export function scriptedCoordinatorFactory(
  script: ScriptedCoordinatorOptions,
): (options: OpenSessionOptions) => Promise<AgentSession> {
  let opened = 0;
  const known = new Set<string>();
  return async (options) => {
    const id = `scripted-coordinator-${++opened}`;
    const loaded = script.loads === true && options.resumeSessionId !== undefined && known.has(options.resumeSessionId);
    options.onSessionContinuity?.(
      loaded
        ? { mode: "loaded", reason: "load-supported" }
        : { mode: "fresh", reason: options.resumeSessionId ? "load-unsupported" : "new" },
    );
    const acpSessionId = loaded ? options.resumeSessionId! : id;
    known.add(acpSessionId);
    const record: ScriptedCoordinatorRecord = { options, prompts: [], calls: [], closed: false };
    script.onOpen?.(record);
    const listeners = new Set<(e: SessionUpdateEvent) => void>();
    const emit = (update: acp.SessionUpdate) => {
      const event: SessionUpdateEvent = {
        sessionId: acpSessionId,
        raw: update,
        summary: summarizeUpdate(update),
        at: Date.now(),
      };
      for (const listener of listeners) listener(event);
    };
    let resolveClosed!: () => void;
    const closed = new Promise<void>((r) => (resolveClosed = r));
    let turnIndex = 0;
    let cancelTurn: (() => void) | undefined;
    const session: AgentSession = {
      id,
      agentId: options.agent.id,
      hostId: options.host.id,
      cwd: options.cwd,
      acpSessionId,
      closed,
      terminated: closed,
      configOptions:
        script.model === undefined
          ? []
          : [
              {
                type: "select",
                id: "model",
                name: "Model",
                category: "model",
                currentValue: script.model,
                options: [{ value: script.model, name: script.model }],
              },
            ],
      ...(script.ownTools === "kept" ? {} : { ownTools: "none" as const }),
      onUpdate(listener) {
        listeners.add(listener);
        return () => listeners.delete(listener);
      },
      async prompt(input, promptOptions) {
        const started = Date.now();
        const text = typeof input === "string" ? input : JSON.stringify(input);
        record.prompts.push(text);
        const steps = script.turns[Math.min(turnIndex++, script.turns.length - 1)] ?? [];
        const stop = new AbortController();
        cancelTurn = () => stop.abort();
        promptOptions?.signal?.addEventListener("abort", () => stop.abort(), { once: true });
        void closed.then(() => stop.abort());
        const cancelled = (): acp.StopReason | undefined => (stop.signal.aborted ? "cancelled" : undefined);
        const queue = [...steps];
        let n = -1;
        while (queue.length > 0) {
          const step = queue.shift()!;
          n++;
          if (cancelled()) break;
          if ("follow" in step) {
            const seen = [...record.prompts, ...record.calls.flatMap((c) => c.result.content.map((p) => p.text))];
            queue.unshift(...step.follow(seen.join("\n"), seen).filter((s) => !("follow" in s)));
            continue;
          }
          if ("say" in step) emit({ sessionUpdate: "agent_message_chunk", content: { type: "text", text: step.say } });
          else if ("answer" in step) {
            const said = step.answer(record.prompts.join("\n"));
            if (said) emit({ sessionUpdate: "agent_message_chunk", content: { type: "text", text: said } });
          } else if ("call" in step) {
            const server = options.localMcpServers?.find((s) => s.tools.some((t) => t.name === step.call));
            const toolCallId = `${id}-call-${n}`;
            emit({ sessionUpdate: "tool_call", toolCallId, title: step.call, kind: "other", status: "in_progress" });
            const result: LocalMcpToolResult = server
              ? await server.call(step.call, step.arguments ?? {}, stop.signal)
              : { isError: true, content: [{ type: "text", text: `no tool ${step.call}` }] };
            record.calls.push({ tool: step.call, result });
            emit({
              sessionUpdate: "tool_call_update",
              toolCallId,
              status: result.isError ? "failed" : "completed",
            });
          } else
            await new Promise<void>((resolve) => {
              if (stop.signal.aborted) resolve();
              else stop.signal.addEventListener("abort", () => resolve(), { once: true });
            });
        }
        cancelTurn = undefined;
        return { stopReason: cancelled() ?? "end_turn", durationMs: Date.now() - started };
      },
      async setConfigOption() {
        return [];
      },
      async cancel() {
        cancelTurn?.();
      },
      async close() {
        if (record.closed) return;
        record.closed = true;
        resolveClosed();
      },
    };
    return session;
  };
}
