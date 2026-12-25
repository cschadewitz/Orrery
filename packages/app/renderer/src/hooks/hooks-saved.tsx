/**
 * The hooks a configuration change adds or changes (#1946), around Save and apply.
 *
 * - **Before the save** (`ReviewedHooks`): their ids, each new or changed, and that saving trusts
 *   none of them. The daemon has read no program yet, so there is no digest to show.
 * - **After it is applied** (`SavedHooks`): the same hooks as the daemon now lists them, each with
 *   the row Settings › Hooks draws, so Review trust shows the program's path and digest and
 *   **Trust exactly this** sends those back.
 *
 * **Saving never grants trust.** Applying a configuration trusts nothing (docs/hooks.md "Trust"),
 * and nothing here sends `hooks.trust` until a person presses a row's button.
 */
import { useEffect, useRef, type JSX } from "react";
import { useAnnounce } from "../a11y/announce-context.js";
import { useConnection, useWritability } from "../chrome/use-connection.js";
import { Button, Chip, Text, counted, textClass } from "../ui/index.js";
import { HookRow, useHookRowActs } from "./hook-row.js";
import { actsNote, waitsForTrust, type HookChanges } from "./hooks-model.js";
import { useHooks } from "./use-hooks.js";
import "./hooks.css";

/** The saves whose waiting hooks were said: once each, however often Settings is opened again. */
const announced = new WeakSet<HookChanges>();

export function ReviewedHooks({ changes }: { changes: HookChanges }): JSX.Element | null {
  if (changes.hooks.length === 0) return null;
  return (
    <div role="group" aria-label="Hooks this change adds or changes" className="orrery-hooks__review">
      <Text style="label-strong" as="h3" className="orrery-hooks__event">
        Hooks this change adds or changes
      </Text>
      <ul className="orrery-hooks__list">
        {changes.hooks.map((hook) => (
          <li key={hook.hookRef} className="orrery-hooks__head">
            <span className={`orrery-truncate ${textClass("mono-id")}`} title={hook.hookRef}>
              {hook.hookId}
            </span>
            <Chip>{hook.change}</Chip>
          </li>
        ))}
      </ul>
      <Text style="caption">
        Saving does not trust them, and nothing changes until this is applied. Then they are listed here with their
        program and digest for the owner to review and trust. From then on, an enabled hook does not run until it is
        trusted, and at a security gate the calls it covers are refused.
      </Text>
    </div>
  );
}

export function SavedHooks({
  changes,
  active,
  onDismiss,
}: {
  changes: HookChanges;
  /** The saved configuration is the one the daemon runs, so `hooks.list` answers about it. */
  active: boolean;
  onDismiss: () => void;
}): JSX.Element | null {
  if (active) return <AppliedHooks changes={changes} onDismiss={onDismiss} />;
  if (changes.hooks.length === 0) return null;
  return (
    <Text style="caption" as="p" data-hooks-saved="waiting">
      {`${counted(changes.hooks.length, "hook")} added or changed, and not trusted by saving. Review and trust them under Hooks once this configuration is active.`}
    </Text>
  );
}

function AppliedHooks({ changes, onDismiss }: { changes: HookChanges; onDismiss: () => void }): JSX.Element | null {
  const announce = useAnnounce();
  const feed = useHooks(announce);
  const writable = useWritability();
  const live = useConnection().state === "live";
  const acts = useHookRowActs(feed);
  const section = useRef<HTMLElement>(null);
  const hooks = feed.state.phase === "ready" ? feed.state.hooks : [];
  const changeOf = new Map(changes.hooks.map((hook) => [hook.hookRef, hook.change]));
  const shown = hooks.filter((hook) => changeOf.has(hook.hookRef));
  const waiting = shown.filter(waitsForTrust).length;
  const others = hooks.filter((hook) => !changeOf.has(hook.hookRef) && waitsForTrust(hook)).length;

  // The list arrives after the save's own sentence, with nothing else to say so.
  useEffect(() => {
    if (waiting === 0 || announced.has(changes)) return;
    announced.add(changes);
    announce(`${counted(waiting, "hook")} you saved not trusted yet. Review below.`);
  }, [waiting, changes, announce]);

  if (feed.state.phase === "off" || feed.state.phase === "loading") return null;
  if (feed.state.phase === "ready" && shown.length === 0 && others === 0) return null;
  const note = actsNote(feed.support, writable.can ? { can: true } : { can: false, reason: writable.reason });
  return (
    <section
      ref={section}
      tabIndex={-1}
      className="orrery-hooks__review"
      aria-label="Hooks you saved"
      data-hooks-saved="applied"
    >
      <div className="orrery-config__layer-head">
        <Text style="label-strong" as="h3" className="orrery-hooks__event">
          Hooks you saved
        </Text>
        <Button tone="ghost" size="sm" onClick={onDismiss}>
          Dismiss
        </Button>
      </div>
      {feed.state.phase === "error" ? (
        <Text style="caption">{`The hooks could not be read. ${feed.state.message}`}</Text>
      ) : (
        <Text style="caption">
          {waiting > 0
            ? `Saving did not trust ${waiting === 1 ? "it" : "them"}. Review what each hook runs, then trust it.`
            : shown.length > 0
              ? "None of them is waiting for trust."
              : "This change can bring in hooks that workflows declare."}
        </Text>
      )}
      {note && waiting > 0 && <Text style="caption">{note}</Text>}
      {shown.length > 0 && (
        <ul className="orrery-hooks__list" aria-label="New and changed hooks">
          {shown.map((hook) => (
            <HookRow
              key={hook.hookRef}
              rowKey={hook.hookRef}
              hook={hook}
              change={changeOf.get(hook.hookRef)!}
              feed={feed}
              live={live}
              blocked={writable.can ? undefined : writable.reason}
              {...acts(hook.hookRef)}
              onLeaveHoldingFocus={() => section.current?.focus()}
            />
          ))}
        </ul>
      )}
      {others > 0 && (
        <Text style="caption">
          {`${counted(others, "other hook")} not trusted yet. Review ${others === 1 ? "it" : "them"} under Hooks, below.`}
        </Text>
      )}
    </section>
  );
}
