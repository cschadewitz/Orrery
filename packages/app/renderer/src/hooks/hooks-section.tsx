/**
 * Settings › Hooks (#1946, experimental flag `hooks`, docs/hooks.md "Observability"): every hook the
 * daemon's active configuration declares, grouped by the event it runs at, each with its scope, a
 * trust chip and its last delivery; Trust, Revoke and Retry where this caller may use them.
 *
 * **Nothing here unless the daemon lists `hooks.list`.** The flag lives on the daemon, and with it
 * off the method is absent, so the section returns `null` and asks nothing. The acts follow the
 * same rule (`hookSupport`): a caller without the owner's `hooks.trust` permission is not told
 * about them by `hello.methods`, so they are not drawn, and a sentence says who can.
 *
 * **Only what the daemon returned.** A row shows a hook's reference and id, its scope, the events
 * and matcher it declares, its handler's kind, its trust state and its last delivery (state,
 * attempts, fixed reason code, run and step). Never a command, arguments, environment, address or
 * anything a hook wrote: a `HookView` carries none of them. The program's path and digests appear
 * only in the trust review, which is what the person is asked to confirm.
 *
 * **Trust is reviewed, then confirmed.** "Review trust" asks the daemon for the review (it trusts
 * nothing); the row shows it, and **Trust exactly this** sends those digests back. Cancel comes
 * first and takes focus. A hook that changed in between is refused `REVISION_STALE` and the row
 * says to review again.
 *
 * **Revoke confirms on the row** (RULES.md): **Keep** first and focused, **✕ Confirm revoke** in the
 * danger tone, the consequence on the row's second line. `Esc` and Keep put focus back on Revoke;
 * a row that leaves on a re-read hands focus to its neighbour (`focusAfterLeaving`).
 *
 * Rows are a `map`, not a `VirtualList`: a daemon has few hooks, as an agent has few rules.
 */
import { Fragment, useCallback, useLayoutEffect, useRef, type JSX } from "react";
import { useAnnounce } from "../a11y/announce-context.js";
import { useConnection, useWritability } from "../chrome/use-connection.js";
import { Button, Text, counted, focusAfterLeaving, textClass } from "../ui/index.js";
import { HookRow, useHookRowActs } from "./hook-row.js";
import { actsNote, groupByEvent, hookRowKey, testNote, waitsForTrust } from "./hooks-model.js";
import { useHooks } from "./use-hooks.js";
import "./hooks.css";

export function HooksSection(): JSX.Element | null {
  const announce = useAnnounce();
  const feed = useHooks(announce);
  const writable = useWritability();
  const live = useConnection().state === "live";
  const section = useRef<HTMLElement>(null);
  const list = useRef<HTMLDivElement>(null);
  /** The row a review or a revoke question belongs to: at most one at a time. */
  const acts = useHookRowActs(feed);

  const groups = feed.state.phase === "ready" ? groupByEvent(feed.state.hooks) : [];
  const keys = groups.flatMap((group) => group.hooks.map((hook) => hookRowKey(group.event, hook.hookRef)));
  const drawn = useRef<string[]>(keys);
  const leftHoldingFocus = useRef<string | undefined>(undefined);
  const onLeaveHoldingFocus = useCallback((key: string) => {
    leftHoldingFocus.current = key;
  }, []);
  const keysText = keys.join("\n");
  useLayoutEffect(() => {
    const now = keysText ? keysText.split("\n") : [];
    const before = drawn.current;
    drawn.current = now;
    const gone = leftHoldingFocus.current;
    leftHoldingFocus.current = undefined;
    if (gone === undefined || now.includes(gone)) return;
    if (document.activeElement !== null && document.activeElement !== document.body) return;
    const at = focusAfterLeaving(before, now, gone);
    const row =
      at === undefined
        ? null
        : (list.current
            ?.querySelectorAll<HTMLElement>("[data-hook-row]")
            [at]?.querySelector<HTMLElement>("[data-hook-action]") ?? null);
    (row ?? section.current)?.focus();
  }, [keysText]);

  if (feed.state.phase === "off") return null;
  const note = actsNote(feed.support, writable.can ? { can: true } : { can: false, reason: writable.reason });
  const waiting = feed.state.phase === "ready" ? feed.state.hooks.filter(waitsForTrust).length : 0;
  return (
    <section ref={section} className="orrery-config__section" aria-label="Hooks" tabIndex={-1} data-hooks="">
      <div className="orrery-config__layer-head">
        <Text style="heading" as="h2">
          Hooks
        </Text>
        <Button tone="ghost" size="sm" onClick={feed.reload}>
          Refresh
        </Button>
      </div>
      <Text style="caption">
        Programs the owner configured to run at Orrery&apos;s own lifecycle points, on the daemon&apos;s host and
        outside any agent sandbox. A hook runs only once the owner trusts exactly its definition and program.
      </Text>
      {waiting > 0 && (
        <Text style="caption" className="orrery-hooks__waiting" data-hooks-waiting="">
          {`${counted(waiting, "hook")} not trusted yet.`}
        </Text>
      )}
      {note && <Text style="caption">{note}</Text>}
      <Text style="caption">{testNote(feed.support)}</Text>
      {feed.state.phase === "loading" && (
        <Text style="caption" className="orrery-config__none">
          Reading the hooks…
        </Text>
      )}
      {feed.state.phase === "error" && (
        <Text style="caption" className="orrery-config__none">
          {`The hooks could not be read. ${feed.state.message}`}
        </Text>
      )}
      {feed.state.phase === "ready" && groups.length === 0 && (
        <Text style="caption" className="orrery-config__none">
          The active configuration declares no hooks.
        </Text>
      )}
      {groups.length > 0 && (
        <div ref={list} className="orrery-hooks__groups">
          {groups.map((group) => (
            <Fragment key={group.event}>
              <Text style="label-strong" as="h3" className="orrery-hooks__event">
                <span className={textClass("mono-id")}>{group.event}</span>
              </Text>
              <ul className="orrery-hooks__list" aria-label={`Hooks on ${group.event}`}>
                {group.hooks.map((hook) => {
                  const key = hookRowKey(group.event, hook.hookRef);
                  return (
                    <HookRow
                      key={key}
                      rowKey={key}
                      hook={hook}
                      feed={feed}
                      live={live}
                      blocked={writable.can ? undefined : writable.reason}
                      {...acts(key)}
                      onLeaveHoldingFocus={onLeaveHoldingFocus}
                    />
                  );
                })}
              </ul>
            </Fragment>
          ))}
        </div>
      )}
    </section>
  );
}
