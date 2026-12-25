/**
 * One hook's row, in Settings › Hooks and in the list of hooks a save changed (#1946): what the daemon
 * returned about it, and Review trust, Revoke and Retry where this caller may use them. The rules
 * the row keeps (trust reviewed then confirmed, revoke confirmed on the row, where focus goes) are
 * in `hooks-section.tsx`. `useHookRowActs` holds which row a list's one open question belongs to.
 */
import {
  Fragment,
  useId,
  useLayoutEffect,
  useRef,
  useState,
  type FocusEvent as ReactFocusEvent,
  type JSX,
} from "react";
import { CHROME_GLYPHS } from "@orrery/design";
import type { HookView } from "@orrery/protocol";
import { useTransientLayer } from "../layers-context.js";
import { Button, Chip, ObjectId, StatusChip, Text, Time, textClass } from "../ui/index.js";
import {
  deliveryStatus,
  outcomeLine,
  retryable,
  reviewLines,
  trustLine,
  trustWord,
  type HookChange,
} from "./hooks-model.js";
import type { HooksFeed } from "./use-hooks.js";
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

/** What a list gives each of its rows: at most one row holds the open review or revoke question. */
export interface HookRowActs {
  active: boolean;
  armed: boolean;
  onActivate: () => void;
  onArm: () => void;
  onDisarm: () => void;
}

export function useHookRowActs(feed: HooksFeed): (key: string) => HookRowActs {
  const [active, setActive] = useState<string>();
  const [armed, setArmed] = useState<string>();
  return (key) => ({
    active: active === key,
    armed: armed === key,
    onActivate: () => {
      setArmed(undefined);
      setActive(key);
    },
    onArm: () => {
      feed.cancelReview();
      setActive(undefined);
      setArmed(key);
    },
    onDisarm: () => setArmed((was) => (was === key ? undefined : was)),
  });
}

interface HookRowProps {
  rowKey: string;
  hook: HookView;
  /** What the save this list is about did to it, when the list is about one. */
  change?: HookChange["change"];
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

export function HookRow({
  rowKey,
  hook,
  change,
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
          {change !== undefined && <Chip>{change}</Chip>}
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
