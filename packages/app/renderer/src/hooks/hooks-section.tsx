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
import {
  Fragment,
  useCallback,
  useId,
  useLayoutEffect,
  useRef,
  useState,
  type FocusEvent as ReactFocusEvent,
  type JSX,
} from "react";
import { CHROME_GLYPHS } from "@orrery/design";
import type { HookView } from "@orrery/protocol";
import { useAnnounce } from "../a11y/announce-context.js";
import { useConnection, useWritability } from "../chrome/use-connection.js";
import { useTransientLayer } from "../layers-context.js";
import { Button, Chip, ObjectId, StatusChip, Text, Time, counted, focusAfterLeaving, textClass } from "../ui/index.js";
import {
  actsNote,
  deliveryStatus,
  groupByEvent,
  hookRowKey,
  outcomeLine,
  retryable,
  reviewLines,
  testNote,
  trustLine,
  trustWord,
  waitsForTrust,
} from "./hooks-model.js";
import { useHooks, type HooksFeed } from "./use-hooks.js";
import "./hooks.css";

const REVOKE_CONSEQUENCE =
  "Every run stops using it at its next hook call. At a security gate an untrusted hook fails closed, so calls it covers are refused until it is trusted again.";

/** A matcher as declared, `field=pattern`, one line. */
const matchText = (match: HookView["match"]): string | undefined =>
  match === undefined || Object.keys(match).length === 0
    ? undefined
    : Object.entries(match)
        .map(([field, value]) => `${field}=${Array.isArray(value) ? value.join("|") : value}`)
        .join(" ");

export function HooksSection(): JSX.Element | null {
  const announce = useAnnounce();
  const feed = useHooks(announce);
  const writable = useWritability();
  const live = useConnection().state === "live";
  const section = useRef<HTMLElement>(null);
  const list = useRef<HTMLDivElement>(null);
  /** The row a review or a revoke question belongs to: at most one at a time. */
  const [active, setActive] = useState<string>();
  const [armed, setArmed] = useState<string>();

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
                      active={active === key}
                      armed={armed === key}
                      onActivate={() => {
                        setArmed(undefined);
                        setActive(key);
                      }}
                      onArm={() => {
                        feed.cancelReview();
                        setActive(undefined);
                        setArmed(key);
                      }}
                      onDisarm={() => setArmed((was) => (was === key ? undefined : was))}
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

interface HookRowProps {
  rowKey: string;
  hook: HookView;
  feed: HooksFeed;
  live: boolean;
  /** Why nothing can be sent now, when nothing can. */
  blocked: string | undefined;
  /** The review, if one is open, belongs to this row. */
  active: boolean;
  /** This row asks "revoke this?". */
  armed: boolean;
  onActivate: () => void;
  onArm: () => void;
  onDisarm: () => void;
  onLeaveHoldingFocus: (key: string) => void;
}

function HookRow({
  rowKey,
  hook,
  feed,
  live,
  blocked,
  active,
  armed,
  onActivate,
  onArm,
  onDisarm,
  onLeaveHoldingFocus,
}: HookRowProps): JSX.Element {
  const row = useRef<HTMLLIElement>(null);
  const consequenceId = useId();
  const busy = feed.pending.has(hook.hookRef);
  const trusted = hook.trust.state === "trusted";
  const canTrust = feed.support.trust && !trusted;
  const canRevoke = feed.support.revoke && trusted;
  const asking = canRevoke && armed && blocked === undefined && !busy;
  const review = active && feed.review?.hookRef === hook.hookRef ? feed.review : undefined;
  const report = feed.report?.hookRef === hook.hookRef ? feed.report : undefined;
  const outcome = hook.lastOutcome;
  const status = outcome ? deliveryStatus(outcome.state) : undefined;
  const match = matchText(hook.match);
  const restore = useRef(false);
  const settled = useRef(false);

  const disarm = (refocus: boolean): void => {
    restore.current = refocus;
    onDisarm();
  };
  useTransientLayer(asking, { name: "hook-revoke-confirm", close: () => disarm(true) });
  useTransientLayer(review !== undefined, { name: "hook-trust-review", close: () => feed.cancelReview() });

  /* Focus follows the question: Keep (or Cancel) when it is asked, the row's action when it
     goes. Layout, so a fast second Enter lands on Keep, not on a button that has gone. */
  useLayoutEffect(() => {
    const element = row.current;
    if (asking) {
      element?.querySelector<HTMLElement>("[data-hook-keep]")?.focus();
      settled.current = true;
      return;
    }
    settled.current = false;
    if (restore.current) {
      restore.current = false;
      element?.querySelector<HTMLElement>("[data-hook-action]")?.focus();
    }
  }, [asking]);
  const reviewing = review !== undefined;
  useLayoutEffect(() => {
    if (reviewing) row.current?.querySelector<HTMLElement>("[data-hook-cancel]")?.focus();
  }, [reviewing]);
  /* Trust or revoke swaps the row's action: the person stays on the row, on its new action. */
  const was = useRef(trusted);
  useLayoutEffect(() => {
    if (was.current === trusted) return;
    was.current = trusted;
    const element = row.current;
    if (element && (element.contains(document.activeElement) || document.activeElement === document.body))
      element.querySelector<HTMLElement>("[data-hook-action]")?.focus();
  }, [trusted]);

  useLayoutEffect(() => {
    const element = row.current;
    return () => {
      if (element?.contains(document.activeElement)) onLeaveHoldingFocus(rowKey);
    };
  }, [rowKey, onLeaveHoldingFocus]);

  const onBlur = (event: ReactFocusEvent<HTMLLIElement>): void => {
    if (!asking || !settled.current) return;
    const next = event.relatedTarget;
    if (next !== null && event.currentTarget.contains(next)) return;
    if (next === null && !document.hasFocus()) return;
    disarm(false);
  };

  const name = hook.hookId;
  const className = ["orrery-hooks__row", asking ? "orrery-hooks__row--armed" : ""].filter(Boolean).join(" ");
  return (
    <li
      ref={row}
      className={className}
      onBlur={onBlur}
      data-hook-row=""
      data-hook-ref={hook.hookRef}
      data-trust={hook.trust.state}
    >
      <div className="orrery-hooks__head">
        <Text style="label-strong" className="orrery-truncate" title={hook.hookRef}>
          {name}
        </Text>
        <span className={`orrery-hooks__ref orrery-truncate ${textClass("mono-id")}`} title={hook.hookRef}>
          {hook.hookRef}
        </span>
        <span className="orrery-chips">
          <Chip>{hook.scope}</Chip>
          <Chip>{hook.handler}</Chip>
          {!hook.enabled && <Chip>disabled</Chip>}
          <Chip className="orrery-hooks__trust">{trustWord(hook.trust)}</Chip>
        </span>
      </div>
      <Text style="caption">{trustLine(hook)}</Text>
      {(hook.events.length > 1 || match) && (
        <span className={`orrery-hooks__machine orrery-truncate ${textClass("mono-id")}`}>
          {[
            hook.events.length > 1 ? `events ${hook.events.join(", ")}` : undefined,
            match ? `match ${match}` : undefined,
          ]
            .filter(Boolean)
            .join(" · ")}
        </span>
      )}
      {outcome ? (
        <div className="orrery-hooks__outcome" data-hook-outcome={outcome.state}>
          {status ? <StatusChip status={status} /> : <Chip>skipped</Chip>}
          <Text style="caption" className="orrery-truncate">
            {outcomeLine(outcome)}
          </Text>
          {outcome.runId !== undefined && <ObjectId id={outcome.runId} kind="run" />}
          {outcome.stepRunId !== undefined && <ObjectId id={outcome.stepRunId} kind="step" />}
          <ObjectId id={outcome.deliveryId} />
          <Time at={new Date(outcome.at)} show={live ? "both" : "absolute"} />
        </div>
      ) : (
        <Text style="caption">No delivery yet.</Text>
      )}
      {review !== undefined ? (
        <div role="group" aria-label={`Review trust for ${name}`} className="orrery-hooks__review">
          <Text style="caption">
            Trusting pins exactly this definition and program. A later change to either makes it untrusted again.
          </Text>
          <dl className="orrery-hooks__review-list">
            {reviewLines(review).map((line) => (
              <Fragment key={line.label}>
                <dt className={textClass("label")}>{line.label}</dt>
                <dd className={`orrery-hooks__review-value ${textClass("mono-id")}`}>{line.value}</dd>
              </Fragment>
            ))}
          </dl>
          <div className="orrery-config__remote-actions">
            <Button size="sm" data-hook-cancel="" onClick={() => feed.cancelReview()}>
              Cancel
            </Button>
            <Button
              size="sm"
              tone="primary"
              disabled={busy || blocked !== undefined}
              {...(blocked === undefined ? {} : { disabledReason: blocked })}
              aria-label={`Trust exactly this for ${name}`}
              onClick={() => feed.confirmTrust()}
            >
              Trust exactly this
            </Button>
          </div>
        </div>
      ) : asking ? (
        <span
          role="group"
          className="orrery-config__remote-actions"
          aria-label={`Revoke ${name}?`}
          aria-describedby={consequenceId}
        >
          <Button size="sm" data-hook-keep="" onClick={() => disarm(true)}>
            Keep
          </Button>
          <Button
            size="sm"
            tone="danger"
            aria-label={`Confirm revoke of ${name}`}
            aria-describedby={consequenceId}
            onClick={() => {
              disarm(true);
              feed.revoke(hook.hookRef);
            }}
          >
            <span aria-hidden="true">{CHROME_GLYPHS.danger}</span> Confirm revoke
          </Button>
        </span>
      ) : (
        (canTrust || canRevoke || (feed.support.retry && retryable(outcome))) && (
          <div className="orrery-config__remote-actions">
            {canTrust && (
              <Button
                size="sm"
                data-hook-action=""
                aria-label={`Review trust for ${name}`}
                disabled={busy || blocked !== undefined}
                {...(blocked === undefined ? {} : { disabledReason: blocked })}
                onClick={() => {
                  onActivate();
                  feed.startReview(hook.hookRef);
                }}
              >
                Review trust
              </Button>
            )}
            {canRevoke && (
              <Button
                size="sm"
                data-hook-action=""
                aria-label={`Revoke ${name}`}
                disabled={busy || blocked !== undefined}
                {...(blocked === undefined ? {} : { disabledReason: blocked })}
                onClick={onArm}
              >
                Revoke
              </Button>
            )}
            {feed.support.retry && outcome && retryable(outcome) && (
              <Button
                size="sm"
                tone="ghost"
                aria-label={`Retry the last delivery of ${name}`}
                disabled={busy || blocked !== undefined}
                {...(blocked === undefined ? {} : { disabledReason: blocked })}
                onClick={() => feed.retry(hook.hookRef, outcome.deliveryId)}
              >
                Retry delivery
              </Button>
            )}
          </div>
        )
      )}
      {asking && (
        <Text style="caption" id={consequenceId}>
          {REVOKE_CONSEQUENCE}
        </Text>
      )}
      {report && !asking && (
        <Text
          style="caption"
          className={report.failed ? "orrery-config__remote-error" : undefined}
          data-hook-report={report.failed ? "failed" : "done"}
        >
          {report.message}
        </Text>
      )}
    </li>
  );
}
